//! App shortcuts follow the AutoHotkey timing.
//! The chord starts on key-down. Releasing a required key finishes it: a tap pulls
//! the app, a hold opens the radial and finishes on release. Distinct shortcuts
//! track their holds independently. The hook's state, not GetAsyncKeyState,
//! determines whether a swallowed key is down.

use crate::{
    config::{Binding, Settings},
    gesture::{Action, Press},
};
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, Condvar, LazyLock, Mutex, Weak,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter};
use windows_sys::Win32::{
    Foundation::POINT,
    UI::{Input::KeyboardAndMouse::GetAsyncKeyState, WindowsAndMessaging::GetCursorPos},
};

struct Track {
    shortcut: String,
    released: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    hook_press: bool,
    registered_os_state: bool,
    sync_release: Option<Arc<Mutex<Option<SyncCycle>>>>,
}

/// One physical key press, captured by the shared hook before dispatch can be
/// delayed by the UI thread. Each press has its own release flag, even when a
/// later press uses the same key.
#[derive(Clone)]
pub(super) struct HookPress {
    started: Instant,
    released: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
    point: Option<POINT>,
    state: Arc<Mutex<PressState>>,
    actions: Arc<ActionSequencer>,
}

#[derive(Default)]
struct PressState {
    hold_committed: bool,
    release_action: Option<ActionTicket>,
}

impl HookPress {
    pub(super) fn new(actions: Arc<ActionSequencer>) -> Self {
        let started = Instant::now();
        let mut point = POINT::default();
        let point = (unsafe { GetCursorPos(&mut point) } != 0).then_some(point);
        Self {
            started,
            released: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            point,
            state: Arc::new(Mutex::new(PressState::default())),
            actions,
        }
    }

    pub(super) fn release(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if self.is_released() {
            return;
        }
        if !self.is_cancelled() {
            state.release_action = Some(self.actions.commit());
        }
        self.released.store(true, Ordering::SeqCst);
    }

    fn commit_hold(&self) -> Option<ActionTicket> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        if state.hold_committed || self.is_released() || self.is_cancelled() {
            return None;
        }
        state.hold_committed = true;
        Some(self.actions.commit())
    }

    fn take_release_action(&self) -> Option<ActionTicket> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .release_action
            .take()
    }

    #[cfg(test)]
    pub(super) fn release_has_predecessor(&self) -> Option<bool> {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .release_action
            .as_ref()
            .map(ActionTicket::has_previous)
    }

    pub(super) fn is_released(&self) -> bool {
        self.released.load(Ordering::SeqCst)
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub(super) fn cancellation(&self) -> Weak<AtomicBool> {
        Arc::downgrade(&self.cancelled)
    }
}

/// A later committed action waits for prior actions, never for a key that is
/// merely held. Waiting happens on workers, never on the hook or UI thread.
pub(super) struct Completion {
    done: Mutex<bool>,
    changed: Condvar,
    previous: Mutex<Option<Arc<Completion>>>,
}

impl Completion {
    fn new(previous: Option<Arc<Completion>>) -> Self {
        Self {
            done: Mutex::new(false),
            changed: Condvar::new(),
            previous: Mutex::new(previous),
        }
    }

    fn wait_one(&self) -> Option<Arc<Completion>> {
        let mut done = self.done.lock().unwrap_or_else(|error| error.into_inner());
        while !*done {
            done = self
                .changed
                .wait(done)
                .unwrap_or_else(|error| error.into_inner());
        }
        drop(done);
        self.previous
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    fn wait(&self) {
        // A cancelled middle dispatch can finish before its predecessor. Wait
        // for every earlier completion, so it cannot let a later press overtake.
        let mut current = self.wait_one();
        while let Some(completion) = current {
            current = completion.wait_one();
        }
    }

    fn settled(&self) -> bool {
        // Called by the hook: never wait for a worker that owns either lock.
        self.done.try_lock().is_ok_and(|done| *done)
            && self
                .previous
                .try_lock()
                .is_ok_and(|previous| previous.is_none())
    }
}

struct CompletionGuard(Arc<Completion>);

impl Drop for CompletionGuard {
    fn drop(&mut self) {
        let mut done = self
            .0
            .done
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        *done = true;
        self.0.changed.notify_all();
    }
}

struct ActionTicket {
    _completion: CompletionGuard,
}

#[derive(Default)]
pub(super) struct ActionSequencer {
    last: Mutex<Option<Arc<Completion>>>,
}

impl ActionSequencer {
    fn commit(&self) -> ActionTicket {
        let mut last = self.last.lock().unwrap_or_else(|error| error.into_inner());
        let previous = last.take();
        let previous = previous.filter(|previous| !previous.settled());
        let completion = Arc::new(Completion::new(previous));
        *last = Some(completion.clone());
        ActionTicket {
            _completion: CompletionGuard(completion),
        }
    }
}

impl ActionTicket {
    fn wait_previous(&self) {
        let previous = self
            ._completion
            .0
            .previous
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(previous) = previous {
            previous.wait();
            // The predecessor chain has completed; retaining it would grow a
            // long-lived app's state with every shortcut.
            *self
                ._completion
                .0
                .previous
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = None;
        }
    }

    #[cfg(test)]
    fn has_previous(&self) -> bool {
        self._completion
            .0
            .previous
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .is_some()
    }
}

struct Sessions {
    enabled: bool,
    sequence: u64,
    current: HashMap<u64, Track>,
}
impl Default for Sessions {
    fn default() -> Self {
        Self {
            enabled: false,
            sequence: 0,
            current: HashMap::new(),
        }
    }
}
static SESSIONS: LazyLock<Mutex<Sessions>> = LazyLock::new(|| Mutex::new(Sessions::default()));

// A sync gesture is resolved by a single worker in physical event order. The
// hook queues events immediately, before a busy UI thread can delay them.
const DOUBLE_PRESS_INTERVAL: Duration = Duration::from_millis(500);
static SYNC_SENDER: Mutex<Option<mpsc::Sender<SyncEvent<AppHandle>>>> = Mutex::new(None);
static SYNC_GATE: Mutex<SyncGate> = Mutex::new(SyncGate {
    epoch: 0,
    accepting: false,
});

struct SyncGate {
    epoch: u64,
    accepting: bool,
}

#[derive(Clone)]
pub(super) struct SyncCycle {
    shortcut: String,
    epoch: u64,
}

enum SyncEvent<T> {
    Down {
        app: T,
        cycle: SyncCycle,
        at: Instant,
    },
    Up {
        cycle: SyncCycle,
        at: Instant,
    },
    Cancel,
}

enum SyncPhase {
    FirstDown,
    AwaitSecond(Instant),
    SecondDown,
}

struct SyncPending<T> {
    app: T,
    epoch: u64,
    phase: SyncPhase,
}

fn send_sync(event: SyncEvent<AppHandle>) -> Result<(), String> {
    SYNC_SENDER
        .lock()
        .map_err(|e| e.to_string())?
        .as_ref()
        .ok_or("Sync shortcut is unavailable.")?
        .send(event)
        .map_err(|_| "Sync shortcut worker stopped.".to_string())
}

pub(super) fn sync_down(app: &AppHandle, shortcut: &str) -> Result<Option<SyncCycle>, String> {
    let gate = SYNC_GATE.lock().map_err(|e| e.to_string())?;
    if !gate.accepting {
        return Ok(None);
    }
    let cycle = SyncCycle {
        shortcut: shortcut.into(),
        epoch: gate.epoch,
    };
    send_sync(SyncEvent::Down {
        app: app.clone(),
        cycle: cycle.clone(),
        at: Instant::now(),
    })?;
    Ok(Some(cycle))
}

pub(super) fn sync_up(cycle: SyncCycle) {
    let _ = send_sync(SyncEvent::Up {
        cycle,
        at: Instant::now(),
    });
}

// The hook and the polling fallback can observe the same release. Send its
// sync event exactly once, before allowing a subsequent press to be accepted.
fn finish_registered_release(
    sync: &Option<Arc<Mutex<Option<SyncCycle>>>>,
    released: &AtomicBool,
    send: impl FnOnce(SyncCycle),
) {
    if let Some(sync) = sync {
        if let Ok(mut cycle) = sync.lock() {
            if let Some(cycle) = cycle.take() {
                send(cycle);
            }
        }
    }
    released.store(true, Ordering::SeqCst);
}

fn cancel_sync() {
    if let Ok(mut gate) = SYNC_GATE.lock() {
        gate.accepting = false;
        gate.epoch = gate.epoch.wrapping_add(1);
        let _ = send_sync(SyncEvent::Cancel);
    }
}

fn dispatch_sync(app: &AppHandle, epoch: u64, action: &str) {
    // Serializing dispatch with cancellation prevents a timer that was already
    // due from starting an action after recording or pause has begun.
    if let Ok(gate) = SYNC_GATE.lock() {
        if gate.accepting && gate.epoch == epoch {
            crate::app_actions::dispatch(app, action);
        }
    }
}

fn sync_event<T>(
    pending: &mut HashMap<String, SyncPending<T>>,
    event: SyncEvent<T>,
    dispatch: &mut impl FnMut(&T, u64, &str),
) {
    match event {
        SyncEvent::Cancel => pending.clear(),
        SyncEvent::Down { app, cycle, at } => {
            if let Some(old) = pending.get_mut(&cycle.shortcut) {
                if old.epoch == cycle.epoch {
                    match old.phase {
                        SyncPhase::AwaitSecond(deadline) if at <= deadline => {
                            old.phase = SyncPhase::SecondDown;
                            return;
                        }
                        SyncPhase::AwaitSecond(_) => {
                            dispatch(&old.app, old.epoch, "update-workspace");
                        }
                        SyncPhase::FirstDown | SyncPhase::SecondDown => return,
                    }
                }
            }
            pending.insert(
                cycle.shortcut,
                SyncPending {
                    app,
                    epoch: cycle.epoch,
                    phase: SyncPhase::FirstDown,
                },
            );
        }
        SyncEvent::Up { cycle, at } => {
            let Some(old) = pending
                .get_mut(&cycle.shortcut)
                .filter(|old| old.epoch == cycle.epoch)
            else {
                return;
            };
            match old.phase {
                SyncPhase::FirstDown => {
                    old.phase = SyncPhase::AwaitSecond(at + DOUBLE_PRESS_INTERVAL)
                }
                SyncPhase::SecondDown => {
                    let old = pending.remove(&cycle.shortcut).unwrap();
                    dispatch(&old.app, old.epoch, "sync-browser");
                }
                SyncPhase::AwaitSecond(_) => {}
            }
        }
    }
}

fn expire_sync<T>(
    pending: &mut HashMap<String, SyncPending<T>>,
    now: Instant,
    dispatch: &mut impl FnMut(&T, u64, &str),
) {
    pending.retain(|_, entry| {
        if matches!(entry.phase, SyncPhase::AwaitSecond(deadline) if deadline <= now) {
            dispatch(&entry.app, entry.epoch, "update-workspace");
            false
        } else {
            true
        }
    });
}

fn sync_worker(receiver: mpsc::Receiver<SyncEvent<AppHandle>>) {
    let mut pending: HashMap<String, SyncPending<AppHandle>> = HashMap::new();
    loop {
        let deadline = pending
            .values()
            .filter_map(|entry| match entry.phase {
                SyncPhase::AwaitSecond(deadline) => Some(deadline),
                _ => None,
            })
            .min();
        let event = match deadline {
            Some(deadline) => {
                receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
            None => receiver
                .recv()
                .map_err(|_| mpsc::RecvTimeoutError::Disconnected),
        };
        match event {
            Ok(event) => sync_event(&mut pending, event, &mut dispatch_sync),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        // Process already-queued physical presses before firing a due timer.
        for event in receiver.try_iter() {
            sync_event(&mut pending, event, &mut dispatch_sync);
        }
        expire_sync(&mut pending, Instant::now(), &mut dispatch_sync);
    }
}

fn start_sync_worker() -> Result<(), String> {
    let mut sender = SYNC_SENDER.lock().map_err(|e| e.to_string())?;
    if sender.is_none() {
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new()
            .name("sync-shortcut".into())
            .spawn(move || sync_worker(rx))
            .map_err(|e| format!("Cannot start sync shortcut worker: {e}"))?;
        *sender = Some(tx);
    }
    Ok(())
}

pub fn enable() -> Result<(), String> {
    start_sync_worker()?;
    let mut sessions = SESSIONS.lock().map_err(|e| e.to_string())?;
    sessions.enabled = true;
    SYNC_GATE.lock().map_err(|e| e.to_string())?.accepting = true;
    Ok(())
}

pub fn cancel() -> Result<(), String> {
    let mut sessions = SESSIONS.lock().map_err(|e| e.to_string())?;
    sessions.enabled = false;
    cancel_sync();
    for (_, track) in sessions.current.drain() {
        track.cancelled.store(true, Ordering::SeqCst);
        track.released.store(true, Ordering::SeqCst);
    }
    Ok(())
}

pub(super) fn cancel_for_recording() {
    if let Ok(mut sessions) = SESSIONS.lock() {
        cancel_sync();
        for (_, track) in sessions.current.drain() {
            track.cancelled.store(true, Ordering::SeqCst);
            track.released.store(true, Ordering::SeqCst);
        }
    }
}

pub(super) fn finish_recording() {
    if let Ok(sessions) = SESSIONS.lock() {
        if let Ok(mut gate) = SYNC_GATE.lock() {
            gate.accepting = sessions.enabled;
        }
    }
}

struct Chord {
    key: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
    super_key: bool,
}
impl Chord {
    fn parse(shortcut: &str) -> Result<Self, String> {
        let mut parts: Vec<_> = shortcut.split('+').collect();
        let key = parts.pop().ok_or("Missing shortcut key.")?;
        let vk = match key {
            "Left" => 0x25,
            "Up" => 0x26,
            "Right" => 0x27,
            "Down" => 0x28,
            "Space" => 0x20,
            "Tab" => 0x09,
            "Enter" => 0x0D,
            "Escape" => 0x1B,
            "Backspace" => 0x08,
            "Delete" => 0x2E,
            "Insert" => 0x2D,
            "Home" => 0x24,
            "End" => 0x23,
            "PageUp" => 0x21,
            "PageDown" => 0x22,
            "Semicolon" => 0xBA,
            "Quote" => 0xDE,
            "Backquote" => 0xC0,
            "Comma" => 0xBC,
            "Period" => 0xBE,
            "Slash" => 0xBF,
            "Backslash" => 0xDC,
            "Minus" => 0xBD,
            "Equal" => 0xBB,
            "BracketLeft" => 0xDB,
            "BracketRight" => 0xDD,
            _ if key.len() == 1 && key.as_bytes()[0].is_ascii_alphanumeric() => {
                key.as_bytes()[0] as i32
            }
            _ => key
                .strip_prefix('F')
                .and_then(|n| n.parse::<i32>().ok())
                .filter(|n| (1..=24).contains(n))
                .map(|n| 0x70 + n - 1)
                .ok_or_else(|| format!("Cannot observe shortcut key {key}."))?,
        };
        Ok(Self {
            key: vk as u32,
            ctrl: parts.contains(&"Ctrl"),
            alt: parts.contains(&"Alt"),
            shift: parts.contains(&"Shift"),
            super_key: parts.contains(&"Super"),
        })
    }

    /// Registered non-Super shortcuts must finish when any required key is
    /// released, just like presses tracked directly by the shared hook.
    fn down(&self) -> bool {
        self.down_with(super::reserved::vk_down, super::reserved::super_down)
    }

    fn down_with(&self, key_down: impl Fn(u32) -> bool, super_down: impl Fn() -> bool) -> bool {
        key_down(self.key)
            && (!self.ctrl || key_down(0x11))
            && (!self.alt || key_down(0x12))
            && (!self.shift || key_down(0x10))
            && (!self.super_key || super_down())
    }

    /// RegisterHotKey owns this non-Super chord without swallowing it. Some
    /// desktop hooks intercept its events before our hook, even though Windows
    /// still dispatches the registered hotkey. Only in that case may Windows'
    /// asynchronous state supplement the shared hook. Never use it for Win.
    fn registered_down(&self) -> bool {
        self.registered_down_with(|key| unsafe { GetAsyncKeyState(key as i32) < 0 })
    }

    fn registered_down_with(&self, key_down: impl Fn(u32) -> bool) -> bool {
        !self.super_key && self.down_with(key_down, || false)
    }

    // The low-level hook sees key-up before GetAsyncKeyState reflects that
    // transition. For the registered non-Super fallback, the base release is
    // definitive; a left/right modifier release ends the chord unless its
    // other side remains down. This never consults async state for Super.
    fn registered_event_releases_with(&self, vk: u32, key_down: impl Fn(u32) -> bool) -> bool {
        if self.super_key {
            return false;
        }
        if vk == self.key {
            return true;
        }
        let other = match vk {
            0xA2 if self.ctrl => Some(0xA3),
            0xA3 if self.ctrl => Some(0xA2),
            0xA4 if self.alt => Some(0xA5),
            0xA5 if self.alt => Some(0xA4),
            0xA0 if self.shift => Some(0xA1),
            0xA1 if self.shift => Some(0xA0),
            _ => None,
        };
        other.is_some_and(|other| !key_down(other)) || !self.registered_down_with(key_down)
    }
}

/// A second press of a chord that is still held is auto-repeat.
/// After its letter goes up, the next shortcut is a new tap.
fn blocks_repeat(same_chord: bool, letter_still_down: bool) -> bool {
    same_chord && letter_still_down
}

fn blocks_press(
    current: &Track,
    same_chord: bool,
    incoming: Option<&HookPress>,
    legacy_chord_down: impl FnOnce() -> bool,
) -> bool {
    let still = !current.released.load(Ordering::SeqCst);
    if let Some(incoming) = incoming {
        current.hook_press && Arc::ptr_eq(&current.released, &incoming.released) && still
    } else {
        blocks_repeat(same_chord, still && legacy_chord_down())
    }
}

fn finish_prior_registered_sync(
    sessions: &Sessions,
    binding: &Binding,
    incoming: Option<&HookPress>,
    mut send: impl FnMut(SyncCycle),
) {
    if incoming.is_some()
        || binding.action != "sync-gesture"
        || super::reserved::is_super(&binding.shortcut)
    {
        return;
    }
    // global-hotkey registers Windows chords with MOD_NOREPEAT. A second
    // callback is therefore a new base-key press even when another hook hid
    // the first key-up and our fallback poll still sees the new key as down.
    // Complete the old cycle before starting this one, under the session
    // lock; the shared release slot prevents the poller from emitting twice.
    for current in sessions.current.values().filter(|track| {
        !track.hook_press
            && track.shortcut == binding.shortcut
            && track.sync_release.is_some()
            && !track.released.load(Ordering::SeqCst)
    }) {
        finish_registered_release(&current.sync_release, &current.released, &mut send);
    }
}

fn released_before_dispatch(
    incoming: Option<&HookPress>,
    legacy_chord_down: impl FnOnce() -> bool,
) -> bool {
    incoming.map_or_else(|| !legacy_chord_down(), HookPress::is_released)
}

fn run_unless_cancelled<T>(cancelled: &AtomicBool, action: impl FnOnce() -> T) -> Option<T> {
    if cancelled.load(Ordering::SeqCst) {
        None
    } else {
        Some(action())
    }
}

fn can_begin_hold(cancelled: &AtomicBool, released: &AtomicBool) -> bool {
    !cancelled.load(Ordering::SeqCst) && !released.load(Ordering::SeqCst)
}

fn can_run_committed_hold(radial: bool, cancelled: &AtomicBool, released: &AtomicBool) -> bool {
    !cancelled.load(Ordering::SeqCst) && (!radial || !released.load(Ordering::SeqCst))
}

pub fn press(app: &AppHandle, binding: &Binding, settings: &Settings) -> Result<(), String> {
    press_with_hook(app, binding, settings, None)
}

pub(super) fn press_with_hook(
    app: &AppHandle,
    binding: &Binding,
    settings: &Settings,
    hook_dispatch: Option<HookPress>,
) -> Result<(), String> {
    if super::reserved::capturing() {
        return Ok(());
    }
    let hook_press = hook_dispatch.as_ref();
    if hook_press.is_some_and(HookPress::is_cancelled) {
        return Ok(());
    }
    let chord = Chord::parse(&binding.shortcut)?;
    let registered_os_state = hook_press.is_none()
        && !chord.super_key
        && !super::reserved::super_down()
        && !chord.down()
        && chord.registered_down();
    let legacy_down = || {
        if registered_os_state {
            chord.registered_down()
        } else {
            chord.down()
        }
    };
    let point = if let Some(point) = hook_press.and_then(|press| press.point) {
        point
    } else {
        let mut point = POINT::default();
        if unsafe { GetCursorPos(&mut point) } == 0 {
            return Err(super::error(
                "Cannot read the pointer position for the app shortcut",
            ));
        }
        point
    };
    let mut sessions = SESSIONS.lock().map_err(|e| e.to_string())?;
    if !sessions.enabled || hook_press.is_some_and(HookPress::is_cancelled) {
        return Ok(());
    }
    finish_prior_registered_sync(&sessions, binding, hook_press, sync_up);
    for current in sessions.current.values() {
        let same = current.shortcut == binding.shortcut;
        if blocks_press(current, same, hook_press, legacy_down) {
            return Ok(());
        }
    }
    // Super chords queue their physical events in the hook itself. Registered
    // non-Super chords share this existing release tracker.
    let sync = if binding.action == "sync-gesture" {
        let Some(sync) = sync_down(app, &binding.shortcut)? else {
            return Ok(());
        };
        Some(sync)
    } else {
        None
    };
    // A required key was already released before this reached the worker.
    // That is a tap. Do not arm a hold.
    if released_before_dispatch(hook_press, legacy_down) {
        drop(sessions);
        if let Some(sync) = sync {
            sync_up(sync);
            return Ok(());
        }
        if let Some(dispatch) = hook_dispatch {
            let (app, binding, settings) = (app.clone(), binding.clone(), settings.clone());
            return std::thread::Builder::new()
                .name("app-shortcut-tap".into())
                .spawn(move || {
                    let ticket = dispatch.take_release_action();
                    if let Some(ticket) = ticket.as_ref() {
                        ticket.wait_previous();
                    }
                    if let Some(Err(message)) = run_unless_cancelled(&dispatch.cancelled, || {
                        if binding.action == "open-workspaces" {
                            crate::workspace_launcher::show(&app)
                        } else {
                            unsafe { super::execute_hook_pull(&binding, &settings) }
                        }
                    }) {
                        let _ = app.emit("warp-error", message);
                        if binding.action == "open-workspaces" {
                            crate::show(&app);
                        }
                    }
                })
                .map(|_| ())
                .map_err(|error| format!("Cannot start app shortcut tap: {error}"));
        }
        return if binding.action == "open-workspaces" {
            crate::workspace_launcher::show(app)
        } else {
            unsafe { super::execute(binding, settings) }
        };
    }
    sessions.sequence = sessions.sequence.wrapping_add(1);
    let id = sessions.sequence;
    let started = hook_press.map_or_else(Instant::now, |press| press.started);
    let tracked_by_hook = hook_press.is_some();
    let released = hook_press.map_or_else(
        || Arc::new(AtomicBool::new(false)),
        |press| press.released.clone(),
    );
    let cancelled = hook_press.map_or_else(
        || Arc::new(AtomicBool::new(false)),
        |press| press.cancelled.clone(),
    );
    let sync_release = sync.map(|cycle| Arc::new(Mutex::new(Some(cycle))));
    sessions.current.insert(
        id,
        Track {
            shortcut: binding.shortcut.clone(),
            released: released.clone(),
            cancelled: cancelled.clone(),
            hook_press: tracked_by_hook,
            registered_os_state,
            sync_release: sync_release.clone(),
        },
    );
    let (app, binding, settings) = (app.clone(), binding.clone(), settings.clone());
    let result = std::thread::Builder::new()
        .name("app-shortcut-hold".into())
        .spawn(move || {
            let hook_press = hook_dispatch;
            let workspace = binding.action == "open-workspaces";
            let mut timing = Press::new(
                settings.hold_delay_ms,
                workspace || settings.hold_tile_enabled,
            );
            let mut held = false;
            let mut picker: Option<HeldPicker> = None;
            loop {
                if cancelled.load(Ordering::SeqCst) {
                    let _ = picker.take();
                    break;
                }
                let down = if registered_os_state {
                    chord.registered_down()
                } else {
                    chord.down()
                };
                if released.load(Ordering::SeqCst) || (!tracked_by_hook && !down) {
                    if sync_release.is_some() {
                        finish_registered_release(&sync_release, &released, sync_up);
                    } else if !released.load(Ordering::SeqCst) {
                        released.store(true, Ordering::SeqCst);
                    }
                    let ticket = hook_press.as_ref().and_then(HookPress::take_release_action);
                    if let Some(ticket) = ticket.as_ref() {
                        ticket.wait_previous();
                    }
                    if sync_release.is_some() {
                        if let Ok(mut sessions) = SESSIONS.lock() {
                            sessions.current.remove(&id);
                        }
                        break;
                    }
                    finish(
                        &app,
                        id,
                        &binding,
                        &settings,
                        held,
                        picker.take(),
                        tracked_by_hook,
                        &cancelled,
                    );
                    break;
                }
                if binding.action == "sync-gesture" {
                    std::thread::sleep(Duration::from_millis(25));
                    continue;
                }
                if !held {
                    if let Some(Action::Hold) = timing.advance(started.elapsed(), true) {
                        // A release or pause may have arrived after the loop's
                        // first check but before the hold threshold fired.
                        if !can_begin_hold(&cancelled, &released) {
                            continue;
                        }
                        let ticket = if let Some(press) = hook_press.as_ref() {
                            match press.commit_hold() {
                                Some(ticket) => Some(ticket),
                                None => continue,
                            }
                        } else {
                            None
                        };
                        // The hold has crossed its threshold while the chord
                        // was down. A release while waiting for an earlier
                        // action must not turn this gesture into a tap.
                        held = true;
                        if let Some(ticket) = ticket.as_ref() {
                            ticket.wait_previous();
                        }
                        // Tile holds remain valid after release. A radial that
                        // could not open until after release has no selection
                        // to apply, so do not display it late or run a tap.
                        if !can_run_committed_hold(
                            workspace || settings.hold_mode == "radial",
                            &cancelled,
                            &released,
                        ) {
                            continue;
                        }
                        if workspace {
                            match run_unless_cancelled(&cancelled, || {
                                crate::workspace_launcher::Radial::open(
                                    &app,
                                    crate::radial::Point {
                                        x: point.x,
                                        y: point.y,
                                    },
                                )
                            }) {
                                None => break,
                                Some(Ok(Some(opened))) => {
                                    // Loading favorites and mapping the window can
                                    // take longer than the remaining hold. Never
                                    // select from a radial that opened too late.
                                    if !cancelled.load(Ordering::SeqCst)
                                        && !released.load(Ordering::SeqCst)
                                    {
                                        picker = Some(HeldPicker::Workspace(opened));
                                    }
                                }
                                Some(Ok(None)) => picker = Some(HeldPicker::NoFavorites),
                                Some(Err(message)) => {
                                    let _ = app.emit("warp-error", message);
                                    crate::show(&app);
                                }
                            }
                        } else if settings.hold_mode == "radial" {
                            match run_unless_cancelled(&cancelled, || {
                                crate::radial::Picker::open(
                                    &app,
                                    &binding,
                                    crate::radial::Point {
                                        x: point.x,
                                        y: point.y,
                                    },
                                )
                            }) {
                                None => break,
                                Some(Ok(Some(opened))) => picker = Some(HeldPicker::App(opened)),
                                Some(Ok(None)) => {
                                    if let Some(Err(message)) =
                                        run_unless_cancelled(&cancelled, || unsafe {
                                            super::pull_app(&binding, &settings, Some(point))
                                        })
                                    {
                                        let _ = app.emit("warp-error", message);
                                    }
                                }
                                Some(Err(message)) => {
                                    let _ = app.emit("warp-error", message);
                                }
                            }
                        } else if let Some(Err(message)) =
                            run_unless_cancelled(&cancelled, || unsafe {
                                super::pull_app(&binding, &settings, Some(point))
                            })
                        {
                            let _ = app.emit("warp-error", message);
                        }
                    }
                } else if let Some(active) = picker.as_ref() {
                    let escape = super::reserved::vk_down(0x1B);
                    let update = match active {
                        HeldPicker::App(active) => active.update(),
                        HeldPicker::Workspace(active) => active.update(),
                        HeldPicker::NoFavorites => Ok(true),
                    };
                    match update {
                        Ok(true) if !escape => {}
                        Ok(_) => picker = None,
                        Err(message) => {
                            let _ = app.emit("warp-error", message);
                            if workspace {
                                crate::show(&app);
                            }
                            picker = None;
                        }
                    }
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        });
    if let Err(error) = result {
        sessions.current.remove(&id);
        return Err(format!("Cannot start app shortcut hold tracking: {error}"));
    }
    Ok(())
}

enum HeldPicker {
    App(crate::radial::Picker),
    Workspace(crate::workspace_launcher::Radial),
    NoFavorites,
}

fn finish(
    app: &AppHandle,
    id: u64,
    binding: &Binding,
    settings: &Settings,
    held: bool,
    picker: Option<HeldPicker>,
    tracked_by_hook: bool,
    cancelled: &AtomicBool,
) {
    if let Ok(mut sessions) = SESSIONS.lock() {
        sessions.current.remove(&id);
    }
    if held {
        if let Some(picker) = picker {
            let result = run_unless_cancelled(cancelled, || match picker {
                HeldPicker::App(picker) => picker.release(binding, settings),
                HeldPicker::Workspace(picker) => picker.release(),
                HeldPicker::NoFavorites => crate::workspace_launcher::show(app),
            });
            if let Some(Err(message)) = result {
                let _ = app.emit("warp-error", message);
                if binding.action == "open-workspaces" {
                    crate::show(app);
                }
            }
        }
        return;
    }
    let result = run_unless_cancelled(cancelled, || {
        if binding.action == "open-workspaces" {
            crate::workspace_launcher::show(app)
        } else if tracked_by_hook {
            unsafe { super::execute_hook_pull(binding, settings) }
        } else {
            unsafe { super::execute(binding, settings) }
        }
    });
    if let Some(Err(message)) = result {
        let _ = app.emit("warp-error", message);
        if binding.action == "open-workspaces" {
            crate::show(app);
        }
    }
}

/// The hook calls this on every key-up, after it has forgotten that key.
pub(super) fn note_release(vk: u32) {
    let Some(tracks) = SESSIONS.lock().ok().map(|sessions| {
        sessions
            .current
            .values()
            .filter(|track| !track.hook_press)
            .map(|track| {
                (
                    track.shortcut.clone(),
                    track.registered_os_state,
                    track.released.clone(),
                    track.sync_release.clone(),
                )
            })
            .collect::<Vec<_>>()
    }) else {
        return;
    };
    for (shortcut, registered_os_state, released, sync_release) in tracks {
        if Chord::parse(&shortcut).is_ok_and(|chord| {
            if registered_os_state {
                chord.registered_event_releases_with(vk, |key| unsafe {
                    GetAsyncKeyState(key as i32) < 0
                })
            } else {
                !chord.down()
            }
        }) {
            finish_registered_release(&sync_release, &released, sync_up);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sync_cycle(shortcut: &str, epoch: u64) -> SyncCycle {
        SyncCycle {
            shortcut: shortcut.into(),
            epoch,
        }
    }

    #[test]
    fn registered_sync_second_callback_finishes_unobserved_previous_release() {
        let start = Instant::now();
        let cycle = sync_cycle("Ctrl+Alt+Shift+F22", 1);
        let released = Arc::new(AtomicBool::new(false));
        let shared = Some(Arc::new(Mutex::new(Some(cycle.clone()))));
        let mut sessions = Sessions::default();
        sessions.current.insert(
            1,
            Track {
                shortcut: cycle.shortcut.clone(),
                released: released.clone(),
                cancelled: Arc::new(AtomicBool::new(false)),
                hook_press: false,
                registered_os_state: true,
                sync_release: shared.clone(),
            },
        );
        let first = &sessions.current[&1];
        assert!(
            blocks_press(first, true, None, || true),
            "without the fix the next callback is mistaken for a repeat"
        );
        let mut binding = crate::config::Config::default().bindings[0].clone();
        binding.action = "sync-gesture".into();
        binding.shortcut = cycle.shortcut.clone();
        let mut pending = HashMap::new();
        let actions = std::cell::RefCell::new(Vec::new());
        let mut dispatch =
            |_: &(), _: u64, action: &str| actions.borrow_mut().push(action.to_string());
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start,
            },
            &mut dispatch,
        );
        // No hook key-up and no polling tick occur before the next callback.
        finish_prior_registered_sync(&sessions, &binding, None, |cycle| {
            sync_event(
                &mut pending,
                SyncEvent::Up {
                    cycle,
                    at: start + Duration::from_millis(5),
                },
                &mut dispatch,
            );
        });
        assert!(released.load(Ordering::SeqCst));
        assert!(!blocks_press(first, true, None, || true));
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start + Duration::from_millis(10),
            },
            &mut dispatch,
        );
        // The delayed old poller cannot deliver an extra key-up for the new press.
        finish_registered_release(&shared, &released, |_| {
            panic!("the old release was already delivered")
        });
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle,
                at: start + Duration::from_millis(15),
            },
            &mut dispatch,
        );
        expire_sync(&mut pending, start + Duration::from_secs(1), &mut dispatch);
        assert_eq!(*actions.borrow(), ["sync-browser"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn registered_sync_callback_leaves_hook_and_unrelated_tracks_alone() {
        let mut binding = crate::config::Config::default().bindings[0].clone();
        binding.action = "sync-gesture".into();
        binding.shortcut = "Ctrl+Alt+Shift+F22".into();
        let make = |shortcut: &str, hook_press: bool, sync: bool| Track {
            shortcut: shortcut.into(),
            released: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            hook_press,
            registered_os_state: false,
            sync_release: sync.then(|| Arc::new(Mutex::new(Some(sync_cycle(shortcut, 1))))),
        };
        let mut sessions = Sessions::default();
        sessions
            .current
            .insert(1, make(&binding.shortcut, true, true));
        sessions
            .current
            .insert(2, make(&binding.shortcut, false, false));
        sessions
            .current
            .insert(3, make("Ctrl+Alt+Shift+F21", false, true));
        let sent = std::cell::Cell::new(0);
        finish_prior_registered_sync(&sessions, &binding, None, |_| sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 0);
        assert!(sessions
            .current
            .values()
            .all(|track| !track.released.load(Ordering::SeqCst)));

        sessions
            .current
            .insert(4, make(&binding.shortcut, false, true));
        let hook = HookPress::new(Arc::new(ActionSequencer::default()));
        finish_prior_registered_sync(&sessions, &binding, Some(&hook), |_| {
            sent.set(sent.get() + 1)
        });
        assert!(!sessions.current[&4].released.load(Ordering::SeqCst));
        binding.action = "pull-app".into();
        finish_prior_registered_sync(&sessions, &binding, None, |_| sent.set(sent.get() + 1));
        assert!(!sessions.current[&4].released.load(Ordering::SeqCst));
        binding.action = "sync-gesture".into();
        binding.shortcut = "Super+F22".into();
        sessions
            .current
            .insert(5, make(&binding.shortcut, false, true));
        finish_prior_registered_sync(&sessions, &binding, None, |_| sent.set(sent.get() + 1));
        assert!(!sessions.current[&5].released.load(Ordering::SeqCst));
        assert_eq!(sent.get(), 0);
    }

    #[test]
    fn registered_hook_release_precedes_a_second_press_under_25ms() {
        let start = Instant::now();
        let cycle = sync_cycle("Ctrl+Alt+Shift+F22", 1);
        let mut pending = HashMap::new();
        let actions = std::cell::RefCell::new(Vec::new());
        let mut dispatch =
            |_: &(), _: u64, action: &str| actions.borrow_mut().push(action.to_string());
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start,
            },
            &mut dispatch,
        );
        let sync = Some(Arc::new(Mutex::new(Some(cycle.clone()))));
        let released = AtomicBool::new(false);
        finish_registered_release(&sync, &released, |cycle| {
            sync_event(
                &mut pending,
                SyncEvent::Up {
                    cycle,
                    at: start + Duration::from_millis(5),
                },
                &mut dispatch,
            );
        });
        assert!(released.load(Ordering::SeqCst));
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start + Duration::from_millis(10),
            },
            &mut dispatch,
        );
        // A racing fallback must not send the first release a second time.
        finish_registered_release(&sync, &released, |_| {
            panic!("release was already delivered")
        });
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle,
                at: start + Duration::from_millis(15),
            },
            &mut dispatch,
        );
        expire_sync(&mut pending, start + Duration::from_secs(1), &mut dispatch);
        assert_eq!(*actions.borrow(), ["sync-browser"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn registered_hook_recognizes_key_up_before_async_state_changes() {
        let chord = Chord::parse("Ctrl+Alt+Shift+F22").unwrap();
        // At the hook callback the async state can still report the released
        // key as down. The base key-up nonetheless ends this physical press.
        assert!(chord.registered_event_releases_with(0x85, |_| true));
        assert!(!chord.registered_event_releases_with(0x41, |_| true));
        assert!(!chord.registered_event_releases_with(0xA2, |_| true));
        assert!(chord.registered_event_releases_with(0xA2, |key| key != 0xA3));
        let super_chord = Chord::parse("Super+F22").unwrap();
        assert!(!super_chord
            .registered_event_releases_with(0x85, |_| panic!("Super must not query async state")));
    }

    #[test]
    fn sync_single_waits_from_release_and_ignores_repeat() {
        let start = Instant::now();
        let cycle = sync_cycle("Super+Y", 1);
        let mut pending = HashMap::new();
        let actions = std::cell::RefCell::new(Vec::new());
        let mut dispatch =
            |_: &(), _: u64, action: &str| actions.borrow_mut().push(action.to_string());
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start,
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start + Duration::from_millis(100),
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle,
                at: start + Duration::from_millis(200),
            },
            &mut dispatch,
        );
        expire_sync(
            &mut pending,
            start + Duration::from_millis(200) + DOUBLE_PRESS_INTERVAL - Duration::from_millis(1),
            &mut dispatch,
        );
        assert!(actions.borrow().is_empty());
        expire_sync(
            &mut pending,
            start + Duration::from_millis(200) + DOUBLE_PRESS_INTERVAL,
            &mut dispatch,
        );
        assert_eq!(*actions.borrow(), ["update-workspace"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn sync_double_begun_at_deadline_waits_for_second_release() {
        let start = Instant::now();
        let cycle = sync_cycle("Super+Y", 1);
        let mut pending = HashMap::new();
        let actions = std::cell::RefCell::new(Vec::new());
        let mut dispatch =
            |_: &(), _: u64, action: &str| actions.borrow_mut().push(action.to_string());
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start,
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle: cycle.clone(),
                at: start + Duration::from_millis(50),
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start + Duration::from_millis(50) + DOUBLE_PRESS_INTERVAL,
            },
            &mut dispatch,
        );
        expire_sync(&mut pending, start + Duration::from_secs(2), &mut dispatch);
        assert!(actions.borrow().is_empty());
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle,
                at: start + Duration::from_secs(3),
            },
            &mut dispatch,
        );
        assert_eq!(*actions.borrow(), ["sync-browser"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn sync_late_second_press_starts_new_single_and_cancel_clears_it() {
        let start = Instant::now();
        let cycle = sync_cycle("Super+Y", 1);
        let mut pending = HashMap::new();
        let actions = std::cell::RefCell::new(Vec::new());
        let mut dispatch =
            |_: &(), _: u64, action: &str| actions.borrow_mut().push(action.to_string());
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start,
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle: cycle.clone(),
                at: start,
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Down {
                app: (),
                cycle: cycle.clone(),
                at: start + DOUBLE_PRESS_INTERVAL + Duration::from_millis(1),
            },
            &mut dispatch,
        );
        sync_event(
            &mut pending,
            SyncEvent::Up {
                cycle,
                at: start + DOUBLE_PRESS_INTERVAL + Duration::from_millis(50),
            },
            &mut dispatch,
        );
        sync_event(&mut pending, SyncEvent::Cancel, &mut dispatch);
        expire_sync(&mut pending, start + Duration::from_secs(2), &mut dispatch);
        assert_eq!(*actions.borrow(), ["update-workspace"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn chord_observes_required_modifiers_and_supported_key_codes() {
        let chord = Chord::parse("Ctrl+Alt+Shift+Super+Semicolon").unwrap();
        assert_eq!(chord.key, 0xBA);
        assert_eq!(Chord::parse("Ctrl+F24").unwrap().key, 0x87);
        assert_eq!(Chord::parse("Super+J").unwrap().key, 0x4A);
        assert!(Chord::parse("Ctrl+F25").is_err());
        let all = [0xBA, 0x11, 0x12, 0x10];
        assert!(chord.down_with(|key| all.contains(&key), || true));
        for released in all {
            assert!(!chord.down_with(|key| all.contains(&key) && key != released, || true));
        }
        assert!(!chord.down_with(|key| all.contains(&key), || false));
        let checked = std::cell::Cell::new(false);
        assert!(!chord.registered_down_with(|_| {
            checked.set(true);
            true
        }));
        assert!(
            !checked.get(),
            "Win chords must never consult asynchronous key state"
        );
    }

    #[test]
    fn queued_taps_keep_their_own_release_and_down_time() {
        let actions = Arc::new(ActionSequencer::default());
        let mut first = HookPress::new(actions.clone());
        first.started = Instant::now() - Duration::from_millis(500);
        first.release();
        let second = HookPress::new(actions);
        assert!(released_before_dispatch(Some(&first), || true));
        assert!(!released_before_dispatch(Some(&second), || false));
        assert!(first.started.elapsed() >= Duration::from_millis(500));
        let previous = Track {
            shortcut: "Super+D".into(),
            released: first.released.clone(),
            cancelled: first.cancelled.clone(),
            hook_press: true,
            registered_os_state: false,
            sync_release: None,
        };
        assert!(!blocks_press(&previous, true, Some(&second), || true));
        second.release();
        assert!(released_before_dispatch(Some(&second), || true));
    }

    #[test]
    fn only_the_same_live_hook_press_is_a_repeat() {
        let actions = Arc::new(ActionSequencer::default());
        let press = HookPress::new(actions.clone());
        let other = HookPress::new(actions);
        let current = Track {
            shortcut: "Super+D".into(),
            released: press.released.clone(),
            cancelled: press.cancelled.clone(),
            hook_press: true,
            registered_os_state: false,
            sync_release: None,
        };
        assert!(blocks_press(&current, true, Some(&press), || false));
        assert!(!blocks_press(&current, true, Some(&other), || true));
    }

    #[test]
    fn overlapping_tap_commits_before_unreleased_hold() {
        let actions = Arc::new(ActionSequencer::default());
        let held_a = HookPress::new(actions.clone());
        let tap_b = HookPress::new(actions);
        tap_b.release();
        let b_action = tap_b.take_release_action().unwrap();
        assert!(
            !b_action.has_previous(),
            "a merely held key must not queue an action"
        );
        b_action.wait_previous();
        assert!(!held_a.is_released());
        drop(b_action);
        let a_action = held_a
            .commit_hold()
            .expect("B's tap must not cancel A's hold");
        a_action.wait_previous();
        assert!(!held_a.is_cancelled());
    }

    #[test]
    fn rapid_releases_commit_actions_in_key_up_order() {
        let actions = Arc::new(ActionSequencer::default());
        let first = HookPress::new(actions.clone());
        let second = HookPress::new(actions);
        first.release();
        second.release();
        let first_action = first.take_release_action().unwrap();
        let second_action = second.take_release_action().unwrap();
        let (events, received) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            second_action.wait_previous();
            events.send("second").unwrap();
        });
        assert!(received.recv_timeout(Duration::from_millis(50)).is_err());
        drop(first_action);
        assert_eq!(
            received.recv_timeout(Duration::from_secs(2)).unwrap(),
            "second"
        );
        worker.join().unwrap();
    }

    #[test]
    fn dropped_middle_action_cannot_let_a_later_action_overtake() {
        let actions = ActionSequencer::default();
        let first = actions.commit();
        let middle = actions.commit();
        drop(middle);
        let last = actions.commit();
        let (started, received) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            last.wait_previous();
            started.send(()).unwrap();
        });
        assert!(received.recv_timeout(Duration::from_millis(50)).is_err());
        drop(first);
        received.recv_timeout(Duration::from_secs(2)).unwrap();
        worker.join().unwrap();
    }

    #[test]
    fn completed_chain_is_pruned_for_the_next_action() {
        let actions = ActionSequencer::default();
        drop(actions.commit());
        assert!(!actions.commit().has_previous());
    }

    #[test]
    fn modifier_first_release_cannot_fire_a_late_hold() {
        let press = HookPress::new(Arc::new(ActionSequencer::default()));
        let mut timing = Press::new(100, true);
        press.release();
        assert_eq!(
            timing.advance(Duration::from_millis(150), true),
            Some(Action::Hold)
        );
        assert!(!can_begin_hold(&press.cancelled, &press.released));
        assert!(press.commit_hold().is_none());
        assert!(released_before_dispatch(Some(&press), || true));
    }

    #[test]
    fn committed_hold_released_while_waiting_preserves_tile_and_cancels_late_radial() {
        for (radial, cancelled, should_run) in [
            (false, false, true),
            (true, false, false),
            (false, true, false),
            (true, true, false),
        ] {
            let actions = Arc::new(ActionSequencer::default());
            let earlier = actions.commit();
            let press = HookPress::new(actions);
            let hold = press
                .commit_hold()
                .expect("hold crosses threshold before release");
            let worker_press = press.clone();
            let (ready, seen_ready) = std::sync::mpsc::channel();
            let (result, observed) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                ready.send(()).unwrap();
                hold.wait_previous();
                result
                    .send(can_run_committed_hold(
                        radial,
                        &worker_press.cancelled,
                        &worker_press.released,
                    ))
                    .unwrap();
            });
            seen_ready.recv_timeout(Duration::from_secs(2)).unwrap();
            assert!(
                observed.recv_timeout(Duration::from_millis(50)).is_err(),
                "hold waits for earlier action"
            );
            press.release();
            if cancelled {
                press.cancelled.store(true, Ordering::SeqCst);
            }
            drop(earlier);
            assert_eq!(
                observed.recv_timeout(Duration::from_secs(2)).unwrap(),
                should_run,
                "radial={radial}, cancelled={cancelled}"
            );
            worker.join().unwrap();
        }
    }

    #[test]
    fn cancellation_after_a_release_check_still_blocks_the_action() {
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let (ready, seen_ready) = std::sync::mpsc::channel();
        let (resume, wait_resume) = std::sync::mpsc::channel();
        let (result, observed) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            assert!(!worker_cancelled.load(Ordering::SeqCst));
            ready.send(()).unwrap();
            wait_resume.recv().unwrap();
            result
                .send(run_unless_cancelled(&worker_cancelled, || "action ran"))
                .unwrap();
        });
        seen_ready.recv_timeout(Duration::from_secs(2)).unwrap();
        cancelled.store(true, Ordering::SeqCst);
        resume.send(()).unwrap();
        assert_eq!(observed.recv_timeout(Duration::from_secs(2)).unwrap(), None);
        worker.join().unwrap();
    }
}
