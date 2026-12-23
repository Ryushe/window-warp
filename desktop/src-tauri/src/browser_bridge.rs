//! Opt-in, loopback-only bridge for the companion browser extensions.
//! Live snapshots can update only browser windows explicitly associated with a
//! saved destination. Other snapshots stay in memory until requested.
use crate::{
    firefox::{Browser, BrowserKind, Tab},
    workspaces::{RestoreResult, WorkspaceItem},
};
use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes128Gcm, Nonce,
};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager};

const MAX_PLAINTEXT: usize = 4 * 1024 * 1024;
const MAX_REQUEST: usize = ((MAX_PLAINTEXT + 16 + 2) / 3) * 4 + 4096;
const MAX_HEADER: usize = 16 * 1024;
const REQUEST_READ_LIMIT: Duration = Duration::from_secs(15);
const REQUEST_IDLE_LIMIT: Duration = Duration::from_secs(3);
const BRIDGE_PORT: u16 = 43871;
const SECURE_PROTOCOL_VERSION: u32 = 1;
const CHALLENGE_LIFETIME: Duration = Duration::from_secs(30);
const MAX_CHALLENGES: usize = 128;
const PROOF_TEXT: &[u8] = b"window-warp-bridge-proof-v1";
const SNAPSHOT_LIFETIME: Duration = Duration::from_secs(120);
const IDLE_EXTENSION_WAIT: Duration = Duration::from_secs(70);
const MAX_EXTENSION_OPERATIONS: usize = 64;
const EXTENSION_OPERATION_LIFETIME: Duration = Duration::from_secs(180);

const DEFAULT_FIREFOX_ADDON_URL: &str =
    "https://addons.mozilla.org/en-US/firefox/addon/window-warp/";

fn firefox_addon_url(configured: Option<&str>) -> &str {
    configured
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(DEFAULT_FIREFOX_ADDON_URL)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtensionSetupOptions {
    developer: bool,
    firefox_store_available: bool,
}

#[tauri::command]
pub fn extension_setup_options() -> ExtensionSetupOptions {
    ExtensionSetupOptions {
        developer: std::env::args_os().any(|arg| arg == "--developer-extensions"),
        firefox_store_available: true,
    }
}

#[tauri::command]
pub fn open_firefox_addon() -> Result<(), String> {
    let url = firefox_addon_url(option_env!("WINDOW_WARP_FIREFOX_ADDON_URL"));
    open_addon_url(url).map_err(|error| {
        eprintln!("Could not open Firefox Add-ons: {error}");
        "Could not open Firefox Add-ons. Please try again.".to_string()
    })
}

#[cfg(windows)]
fn open_addon_url(url: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    let wide: Vec<u16> = std::ffi::OsStr::new(url)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            std::ptr::null(),
            wide.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        )
    } as isize;
    if result <= 32 {
        Err(format!("ShellExecuteW returned {result}"))
    } else {
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn open_addon_url(url: &str) -> Result<(), String> {
    gio::AppInfo::launch_default_for_uri(url, None::<&gio::AppLaunchContext>)
        .map_err(|error| error.to_string())
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Config {
    enabled: bool,
    live: bool,
    live_clients: HashMap<String, bool>,
    port: u16,
    token: String,
    protocol_version: u32,
    active: HashMap<String, Active>,
    opened: HashMap<String, Active>,
    browser_bindings: Vec<BrowserBinding>,
}
#[derive(Clone, Serialize, Deserialize)]
struct Active {
    id: String,
    targets: Vec<Option<(String, u32)>>,
    saved: Vec<(String, u32, String, String)>,
}
#[derive(Clone, Serialize, Deserialize)]
struct BrowserBinding {
    client_id: String,
    session_id: String,
    window_id: i64,
    destination_id: String,
    saved: (String, u32, String, String),
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExtensionWindow {
    #[serde(default)]
    id: i64,
    title: String,
    x: Option<i32>,
    y: Option<i32>,
    width: Option<i32>,
    height: Option<i32>,
    active_tab: usize,
    tabs: Vec<Tab>,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Request {
    action: String,
    browser: BrowserKind,
    #[serde(default)]
    client_id: String,
    #[serde(default)]
    session_id: String,
    #[serde(default)]
    installation_id: String,
    #[serde(default)]
    profile_path: String,
    #[serde(default)]
    profile_name: String,
    #[serde(default)]
    windows: Vec<ExtensionWindow>,
    #[serde(default)]
    request_id: String,
    #[serde(default)]
    live: bool,
    #[serde(default)]
    explicit: bool,
    #[serde(default)]
    workspace_id: String,
    #[serde(default)]
    item_index: Option<usize>,
    #[serde(default)]
    window_id: Option<i64>,
    #[serde(default)]
    name: String,
    #[serde(default)]
    saved_browser_id: String,
    #[serde(default)]
    expected_revision: String,
    #[serde(default)]
    operation_id: String,
    #[serde(default)]
    make_current: Option<bool>,
    #[serde(default)]
    supports_focus: bool,
    #[serde(default)]
    supports_targeted_snapshot: bool,
    #[serde(default)]
    open_guard: bool,
    #[serde(default)]
    expected_destination_id: Option<String>,
    #[serde(default)]
    native_window: Option<NativeWindowSelection>,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeWindowSelection {
    id: String,
    pid: u32,
    revision: String,
}
#[derive(Clone)]
struct Snapshot {
    client_id: String,
    session_id: String,
    browser: BrowserKind,
    profile_path: String,
    profile_name: String,
    windows: Vec<ExtensionWindow>,
    updated: Instant,
}
#[derive(Default)]
pub(crate) struct CapturedSnapshots(Vec<Snapshot>);
struct Connection {
    client_id: String,
    session_id: String,
    browser: BrowserKind,
    updated: Instant,
    supports_focus: bool,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FocusCommand {
    id: String,
    window_id: i64,
    tab_index: usize,
    expected_urls: Vec<String>,
}
#[derive(Clone, Debug)]
struct PreparedExtension {
    installation_id: String,
    version: String,
}
#[derive(Default)]
struct State {
    config: Config,
    ownership_generation: u64,
    running: Option<Arc<AtomicBool>>,
    worker: Option<std::thread::JoinHandle<()>>,
    snapshots: Vec<Snapshot>,
    connections: Vec<Connection>,
    request_id: String,
    request_target: Option<String>,
    request_window: Option<i64>,
    request_unsupported: bool,
    request_blocked: bool,
    awaiting: HashSet<String>,
    requested: HashSet<String>,
    prepared: HashMap<String, PreparedExtension>,
    extension_update_error: Option<String>,
    live_destinations: HashMap<String, HashMap<i64, (String, String)>>,
    extension_operations: ExtensionOperations,
    focus_pending: HashMap<String, Vec<FocusCommand>>,
    focus_results: HashMap<String, bool>,
}

#[derive(Default)]
struct ExtensionOperations {
    entries: HashMap<String, ExtensionOperation>,
}

struct ExtensionOperation {
    client: String,
    result: Option<serde_json::Value>,
    completed: Option<Instant>,
    observed: bool,
}

impl ExtensionOperations {
    fn start(&mut self, client: &str, id: String, now: Instant) -> Result<(), String> {
        self.entries.retain(|_, operation| {
            operation.completed.is_none_or(|completed| {
                now.saturating_duration_since(completed) < EXTENSION_OPERATION_LIFETIME
            })
        });
        if self
            .entries
            .values()
            .any(|operation| operation.client == client && operation.result.is_none())
        {
            return Err("A browser or workspace is already opening. Wait for it to finish.".into());
        }
        if self.entries.len() >= MAX_EXTENSION_OPERATIONS {
            let oldest = self
                .entries
                .iter()
                .filter(|(_, operation)| operation.observed)
                .min_by_key(|(_, operation)| operation.completed)
                .map(|(id, _)| id.clone());
            if let Some(id) = oldest {
                self.entries.remove(&id);
            } else {
                return Err("Too many browser operations are active. Try again shortly.".into());
            }
        }
        self.entries.insert(
            id,
            ExtensionOperation {
                client: client.to_string(),
                result: None,
                completed: None,
                observed: false,
            },
        );
        Ok(())
    }

    fn finish(&mut self, client: &str, id: &str, result: serde_json::Value, now: Instant) {
        if let Some(operation) = self.entries.get_mut(id) {
            if operation.client == client && operation.result.is_none() {
                operation.result = Some(result);
                operation.completed = Some(now);
            }
        }
    }

    fn status(&mut self, client: &str, id: &str) -> Result<serde_json::Value, String> {
        let operation = self
            .entries
            .get_mut(id)
            .filter(|operation| operation.client == client)
            .ok_or("That browser operation is no longer available.")?;
        if let Some(result) = &operation.result {
            operation.observed = true;
            Ok(result.clone())
        } else {
            Ok(serde_json::json!({"done":false}))
        }
    }

    fn remove_client(&mut self, client: &str) {
        self.entries
            .retain(|_, operation| operation.client != client);
    }
}
#[derive(Default)]
pub struct Bridge {
    state: Arc<Mutex<State>>,
    snapshot_request: Mutex<()>,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BridgeInfo {
    enabled: bool,
    live: bool,
    pairing_code: String,
    chromium_connected: bool,
    firefox_connected: bool,
    extension_update_error: Option<String>,
}

impl Bridge {
    pub fn invalidate_reused_browser_bindings(
        &self,
        app: &AppHandle,
        profile: &crate::workspaces::Workspace,
    ) -> Result<bool, String> {
        let runtime = app.state::<crate::Runtime>();
        let _guard = runtime
            .workspace_io
            .lock()
            .map_err(|error| error.to_string())?;
        let mut state = self.state.lock().map_err(|error| error.to_string())?;
        let mut config = state.config.clone();
        if !invalidate_bindings_for_restore(&mut config, &state.connections, profile) {
            return Ok(false);
        }
        write_config(app, &config)?;
        commit_opened_config(&mut state, config);
        Ok(true)
    }
    #[cfg(test)]
    pub fn supports_tab_focus(&self, browser: &Browser) -> bool {
        self.state.lock().ok().is_some_and(|state| {
            state
                .running
                .as_ref()
                .is_some_and(|running| running.load(Ordering::SeqCst))
                && state.snapshots.iter().any(|snapshot| {
                    snapshot.browser == browser.kind
                        && snapshot.updated.elapsed() < SNAPSHOT_LIFETIME
                        && !browser.profile_path.is_empty()
                        && !snapshot.profile_path.is_empty()
                        && same_path(&browser.profile_path, &snapshot.profile_path)
                        && state.connections.iter().any(|connection| {
                            connection.client_id == snapshot.client_id
                                && connection.browser == browser.kind
                                && connection.supports_focus
                                && connection.updated.elapsed() < Duration::from_secs(15)
                        })
                })
        })
    }

    #[cfg(test)]
    pub fn refresh_focus_profiles(&self, cancelled: &AtomicBool) -> bool {
        let connected = self.state.lock().ok().is_some_and(|state| {
            state
                .running
                .as_ref()
                .is_some_and(|running| running.load(Ordering::SeqCst))
                && state.connections.iter().any(|connection| {
                    connection.supports_focus
                        && connection.updated.elapsed() < Duration::from_secs(15)
                })
        });
        if !connected || cancelled.load(Ordering::Relaxed) {
            return false;
        }
        self.capture_focus_snapshots(cancelled);
        true
    }

    pub fn set_active(
        &self,
        app: &AppHandle,
        desktop: String,
        workspace: &crate::workspaces::Workspace,
        results: &[RestoreResult],
    ) -> Result<(), String> {
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        state
            .config
            .active
            .retain(|_, entry| entry.id != workspace.id);
        let active = Active {
            id: workspace.id.clone(),
            targets: results.iter().map(|r| r.target.clone()).collect(),
            saved: workspace
                .items
                .iter()
                .map(|i| {
                    (
                        i.window.id.clone(),
                        i.window.pid,
                        i.window.app_id.clone(),
                        i.window.desktop_id.clone(),
                    )
                })
                .collect(),
        };
        remember_opened_for_state(&mut state, active.clone());
        state.config.active.insert(desktop, active);
        write_config(app, &state.config)
    }

    pub fn set_saved_browser_opened(
        &self,
        app: &AppHandle,
        workspace: &crate::workspaces::Workspace,
        results: &[RestoreResult],
    ) -> Result<(), String> {
        let active = Active {
            id: workspace.id.clone(),
            targets: results.iter().map(|result| result.target.clone()).collect(),
            saved: workspace.items.iter().map(saved_window_key).collect(),
        };
        let mut state = self.state.lock().map_err(|error| error.to_string())?;
        remember_opened_for_state(&mut state, active);
        write_config(app, &state.config)
    }

    // A newly captured workspace can own its still-open browser immediately.
    // Do not take a browser already owned by another opened workspace.
    pub fn link_new_captures(
        &self,
        app: &AppHandle,
        profiles: &[crate::workspaces::Workspace],
    ) -> Result<(), String> {
        if profiles.is_empty() {
            return Ok(());
        }
        let windows = crate::platform::snapshot(app)?;
        let mut state = self.state.lock().map_err(|e| e.to_string())?;
        let mut changed = false;
        for profile in profiles {
            let targets: Vec<_> = profile
                .items
                .iter()
                .map(|item| {
                    let identity = (item.window.id.clone(), item.window.pid);
                    let owned = state.config.opened.values().any(|owner| {
                        owner
                            .targets
                            .iter()
                            .flatten()
                            .any(|target| target == &identity)
                    });
                    (has_browser(std::slice::from_ref(item))
                        && !owned
                        && item.window.pid != 0
                        && windows.iter().any(|window| {
                            window.id == identity.0
                                && window.pid == identity.1
                                && window.app_id.eq_ignore_ascii_case(&item.window.app_id)
                        }))
                    .then_some(identity)
                })
                .collect();
            if targets.iter().any(Option::is_some) {
                remember_opened_for_state(
                    &mut state,
                    Active {
                        id: profile.id.clone(),
                        targets,
                        saved: profile.items.iter().map(saved_window_key).collect(),
                    },
                );
                changed = true;
            }
        }
        if changed {
            write_config(app, &state.config)?;
        }
        Ok(())
    }
    fn request_snapshots(&self, timeout: Duration, discover: bool) {
        self.request_snapshots_cancellable(timeout, discover, None, None);
    }

    fn request_snapshots_cancellable(
        &self,
        timeout: Duration,
        discover: bool,
        cancelled: Option<&AtomicBool>,
        target: Option<(&str, i64)>,
    ) {
        if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return;
        }
        let (request_id, discovery_until) = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if !state
                .running
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::SeqCst))
            {
                return;
            }
            state.awaiting = state
                .connections
                .iter()
                .filter(|c| {
                    c.updated.elapsed() < Duration::from_secs(15)
                        && target.is_none_or(|(id, _)| c.client_id == id)
                })
                .map(|c| c.client_id.clone())
                .collect();
            state.snapshots.clear();
            state.request_target = target.map(|(id, _)| id.to_owned());
            state.request_window = target.map(|(_, window)| window);
            state.request_unsupported = false;
            state.request_blocked = false;
            if state.awaiting.is_empty() && !discover {
                state.request_target = None;
                state.request_window = None;
                return;
            }
            // A browser background process may wake after the request starts.
            // Give newly started clients the same explicit request, while
            // never requesting tabs merely because a client connects.
            // Keep the original short discovery window for additional browser
            // profiles; after that, return as soon as an idle client responds.
            let discovery_until = (target.is_none() && discover && state.awaiting.is_empty())
                .then(|| Instant::now() + timeout.min(Duration::from_secs(8)));
            state.requested = state.awaiting.clone();
            state.request_id = uuid::Uuid::new_v4().simple().to_string();
            (state.request_id.clone(), discovery_until)
        };
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if cancelled.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
            let Ok(state) = self.state.lock() else {
                return;
            };
            if state.request_id != request_id
                || !state
                    .running
                    .as_ref()
                    .is_some_and(|flag| flag.load(Ordering::SeqCst))
            {
                break;
            }
            if state.request_unsupported {
                break;
            }
            if target.is_some_and(|(id, _)| {
                state.requested.contains(id)
                    && !state.awaiting.contains(id)
                    && state
                        .snapshots
                        .iter()
                        .any(|snapshot| snapshot.client_id == id)
            }) {
                break;
            }
            if target.is_none()
                && state.awaiting.is_empty()
                && (!discover
                    || (!state.snapshots.is_empty()
                        && discovery_until.is_none_or(|until| Instant::now() >= until)))
            {
                break;
            }
        }
        if let Ok(mut state) = self.state.lock() {
            if state.request_id == request_id {
                state.request_id.clear();
                state.request_target = None;
                state.request_window = None;
                state.awaiting.clear();
                state.requested.clear();
            }
        }
    }
    #[cfg(test)]
    fn capture_focus_snapshots(&self, cancelled: &AtomicBool) -> CapturedSnapshots {
        self.capture_focus_snapshots_until(cancelled, Instant::now() + Duration::from_secs(8))
    }

    #[cfg(test)]
    fn capture_focus_snapshots_until(
        &self,
        cancelled: &AtomicBool,
        deadline: Instant,
    ) -> CapturedSnapshots {
        let _guard = loop {
            if cancelled.load(Ordering::Relaxed) || Instant::now() >= deadline {
                return CapturedSnapshots::default();
            }
            match self.snapshot_request.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(std::sync::TryLockError::Poisoned(_)) => {
                    return CapturedSnapshots::default();
                }
            }
        };
        let timeout = self
            .state
            .lock()
            .ok()
            .map(|state| snapshot_wait(&state, false))
            .unwrap_or(Duration::from_secs(8))
            .min(deadline.saturating_duration_since(Instant::now()));
        self.request_snapshots_cancellable(timeout, false, Some(cancelled), None);
        CapturedSnapshots(
            self.state
                .lock()
                .map(|state| state.snapshots.clone())
                .unwrap_or_default(),
        )
    }

    pub fn capture_snapshots(&self) -> CapturedSnapshots {
        self.capture_snapshots_with_discovery(false, false)
    }
    fn capture_snapshots_for_client(
        &self,
        client_id: &str,
        window_id: i64,
    ) -> Result<CapturedSnapshots, String> {
        let Ok(_guard) = self.snapshot_request.lock() else {
            return Err("Could not request browser tabs. Try again.".into());
        };
        let timeout = self
            .state
            .lock()
            .ok()
            .map(|state| snapshot_wait(&state, true))
            .unwrap_or(Duration::from_secs(8));
        self.request_snapshots_cancellable(timeout, true, None, Some((client_id, window_id)));
        let state = self.state.lock().map_err(|error| error.to_string())?;
        if state.request_unsupported {
            return Err(
                "Update or reload the Window Warp browser extension, then try again.".into(),
            );
        }
        if state.request_blocked {
            return Err("Review the opened tabs and choose their sync destination in the browser extension, then try again.".into());
        }
        Ok(CapturedSnapshots(state.snapshots.clone()))
    }
    pub(crate) fn with_current_destination<T>(
        &self,
        id: &str,
        expected: &str,
        generation: u64,
        saved: &WorkspaceItem,
        client_id: &str,
        window_id: i64,
        action: impl FnOnce() -> Result<T, String>,
    ) -> Result<T, String> {
        let state = self.state.lock().map_err(|e| e.to_string())?;
        if state.ownership_generation != generation
            || destination_revision(&state.config, id)?.as_deref() != Some(expected)
        {
            return Err(
                "Browser links changed while syncing. Choose the browser window and try again."
                    .into(),
            );
        }
        if has_other_live_item(
            &state,
            id,
            &saved_window_key(saved),
            client_id,
            window_id,
            saved.browser.as_ref().map(|browser| browser.kind),
        ) {
            return Err("Another browser has live updates for this destination. Turn those updates off, then try again.".into());
        }
        action()
    }
    fn capture_snapshots_with_discovery(
        &self,
        discover: bool,
        wait_for_idle: bool,
    ) -> CapturedSnapshots {
        let Ok(_guard) = self.snapshot_request.lock() else {
            return CapturedSnapshots::default();
        };
        // Older development add-ons can sleep for up to a minute. Keep an
        // explicit request alive for them, including immediately after Warp
        // restarts, and return as soon as a snapshot arrives. A normal
        // workspace capture never waits for a sleeping extension.
        let timeout = self
            .state
            .lock()
            .ok()
            .map(|state| snapshot_wait(&state, discover && wait_for_idle))
            .unwrap_or(Duration::from_secs(8));
        self.request_snapshots(timeout, discover);
        CapturedSnapshots(
            self.state
                .lock()
                .map(|state| state.snapshots.clone())
                .unwrap_or_default(),
        )
    }
    pub fn enrich(&self, items: &mut [WorkspaceItem]) {
        let snapshots = self
            .state
            .lock()
            .map(|state| state.snapshots.clone())
            .unwrap_or_default();
        CapturedSnapshots(snapshots).enrich(items);
    }
}

fn saved_window_key(item: &WorkspaceItem) -> (String, u32, String, String) {
    (
        item.window.id.clone(),
        item.window.pid,
        item.window.app_id.clone(),
        item.window.desktop_id.clone(),
    )
}

// One live native window belongs to the most recently opened or explicitly
// linked destination. Other windows in its old workspace keep their ownership.
fn remember_opened(config: &mut Config, active: Active) {
    let claimed: HashSet<_> = active.targets.iter().flatten().cloned().collect();
    for previous in config
        .opened
        .values_mut()
        .filter(|entry| entry.id != active.id)
    {
        for target in &mut previous.targets {
            if target
                .as_ref()
                .is_some_and(|identity| claimed.contains(identity))
            {
                *target = None;
            }
        }
    }
    config.opened.insert(active.id.clone(), active);
}

fn remember_browser_binding(config: &mut Config, binding: BrowserBinding) {
    config.browser_bindings.retain(|old| {
        !(old.client_id == binding.client_id
            && old.session_id == binding.session_id
            && old.window_id == binding.window_id)
    });
    config.browser_bindings.push(binding);
}

fn invalidate_bindings_for_restore(
    config: &mut Config,
    connections: &[Connection],
    profile: &crate::workspaces::Workspace,
) -> bool {
    let may_reuse = |kind| {
        profile
            .items
            .iter()
            .any(|item| !item.launch.new_window && is_browser_kind(item, kind))
    };
    if !may_reuse(BrowserKind::Firefox) && !may_reuse(BrowserKind::Chromium) {
        return false;
    }
    let before = config.browser_bindings.len();
    config.browser_bindings.retain(|binding| {
        connections
            .iter()
            .find(|connection| {
                connection.client_id == binding.client_id
                    && connection.session_id == binding.session_id
            })
            .is_some_and(|connection| !may_reuse(connection.browser))
    });
    before != config.browser_bindings.len()
}

// A browser window may have been reused by another destination. Cached
// extension window IDs do not carry enough native identity to update just one
// safely, so forget the labels until a fresh match is available.
fn remember_opened_for_state(state: &mut State, active: Active) {
    remember_opened(&mut state.config, active);
    state.ownership_generation = state.ownership_generation.wrapping_add(1);
    state.live_destinations.clear();
}

fn commit_opened_config(state: &mut State, config: Config) {
    state.config = config;
    state.ownership_generation = state.ownership_generation.wrapping_add(1);
    state.live_destinations.clear();
}

fn snapshot_wait(state: &State, discover: bool) -> Duration {
    if discover
        && (!state.prepared.is_empty()
            || state
                .connections
                .iter()
                .any(|client| client.updated.elapsed() < Duration::from_secs(90)))
    {
        IDLE_EXTENSION_WAIT
    } else {
        Duration::from_secs(8)
    }
}

// Keep a desktop's explicitly opened workspace while any of its windows are
// still there. If windows move, recognize a single previously opened workspace
// on the new desktop; competing workspace identities require a fresh choice.
fn active_on_desktop<'a>(
    active: &'a HashMap<String, Active>,
    desktop: &str,
    windows: &[crate::workspaces::WindowInfo],
) -> Option<&'a Active> {
    let count = |entry: &Active| {
        entry
            .targets
            .iter()
            .flatten()
            .filter(|(id, pid)| {
                windows
                    .iter()
                    .any(|window| window.id == *id && window.pid == *pid)
            })
            .count()
    };
    if let Some(entry) = active.get(desktop).filter(|entry| count(entry) > 0) {
        return Some(entry);
    }
    let mut selected: Option<(&Active, usize)> = None;
    for entry in active.values() {
        let matches = count(entry);
        if matches == 0 {
            continue;
        }
        if selected.is_some_and(|(other, _)| other.id != entry.id) {
            return None;
        }
        if selected.is_none_or(|(_, previous)| matches > previous) {
            selected = Some((entry, matches));
        }
    }
    selected.map(|(entry, _)| entry)
}

#[tauri::command]
pub fn current_desktop_workspace(app: AppHandle) -> Result<Option<String>, String> {
    let desktop = crate::platform::current_desktop_key(&app)?;
    let windows = crate::platform::snapshot_current(&app)?;
    let bridge = app.state::<Bridge>();
    let state = bridge.state.lock().map_err(|e| e.to_string())?;
    Ok(active_on_desktop(&state.config.active, &desktop, &windows).map(|active| active.id.clone()))
}

impl CapturedSnapshots {
    pub fn enrich(&self, items: &mut [WorkspaceItem]) -> Vec<usize> {
        let snapshots = &self.0;
        let mut proposals: Vec<Vec<(usize, usize)>> = vec![Vec::new(); items.len()];
        for (snapshot_index, snapshot) in snapshots
            .iter()
            .enumerate()
            .filter(|(_, s)| s.updated.elapsed() < SNAPSHOT_LIFETIME)
        {
            for (item_index, window_index) in match_snapshot(items, snapshot) {
                proposals[item_index].push((snapshot_index, window_index));
            }
        }
        let mut matched = Vec::new();
        for (index, choices) in proposals.into_iter().enumerate() {
            if let [(snapshot_index, window_index)] = choices.as_slice() {
                if assign_browser(
                    &mut items[index],
                    &snapshots[*snapshot_index],
                    &snapshots[*snapshot_index].windows[*window_index],
                    false,
                ) {
                    matched.push(index);
                }
            }
        }
        matched
    }
}

fn config_path(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("browser-bridge.json"))
}
fn read_config(app: &AppHandle) -> Config {
    let mut config: Config = config_path(app)
        .ok()
        .and_then(|path| fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    // Older versions remembered only the last workspace on each desktop.
    if config.opened.is_empty() {
        for active in config.active.values() {
            config.opened.insert(active.id.clone(), active.clone());
        }
    }
    config
}
fn write_config(app: &AppHandle, config: &Config) -> Result<(), String> {
    let path = config_path(app)?;
    fs::create_dir_all(
        path.parent()
            .ok_or("Missing application settings directory.")?,
    )
    .map_err(|e| e.to_string())?;
    let bytes = serde_json::to_vec(config).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .map_err(|e| e.to_string())?;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|e| e.to_string())?;
        file.write_all(&bytes).map_err(|e| e.to_string())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, bytes).map_err(|e| e.to_string())
    }
}
fn info(state: &State) -> BridgeInfo {
    let enabled = state
        .running
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst));
    let connected = |kind| {
        enabled
            && state.connections.iter().any(|client| {
                client.browser == kind && client.updated.elapsed() < Duration::from_secs(90)
            })
    };
    BridgeInfo {
        enabled,
        live: enabled && state.config.live,
        pairing_code: if enabled {
            format!("{}:{}", state.config.port, state.config.token)
        } else {
            String::new()
        },
        chromium_connected: connected(BrowserKind::Chromium),
        firefox_connected: connected(BrowserKind::Firefox),
        extension_update_error: state.extension_update_error.clone(),
    }
}
#[tauri::command]
pub fn bridge_status(app: AppHandle) -> Result<BridgeInfo, String> {
    let bridge = app.state::<Bridge>();
    let state = bridge.state.lock().map_err(|e| e.to_string())?;
    Ok(info(&state))
}
#[tauri::command]
pub fn browser_profiles(browser: BrowserKind) -> Vec<serde_json::Value> {
    profiles(browser)
}
// Explicit extension links survive native window recreation during a browser
// session. Use them ahead of title/geometry matching, but never choose between
// multiple windows linked to the same saved browser.
fn tabs_for_linked_saved_browser(
    snapshots: &[Snapshot],
    bindings: &[BrowserBinding],
    destination: &str,
    saved: &WorkspaceItem,
) -> Result<Option<(Browser, String, i64)>, String> {
    let Some(browser) = saved.browser.as_ref() else {
        return Ok(None);
    };
    let mut matched = Vec::new();
    for snapshot in snapshots {
        if snapshot.session_id.is_empty() || snapshot.browser != browser.kind {
            continue;
        }
        for window in &snapshot.windows {
            let mut owners = bindings.iter().filter(|binding| {
                binding.client_id == snapshot.client_id
                    && binding.session_id == snapshot.session_id
                    && binding.window_id == window.id
            });
            let (Some(owner), None) = (owners.next(), owners.next()) else {
                continue;
            };
            if owner.destination_id == destination && owner.saved == saved_window_key(saved) {
                matched.push((snapshot, window));
            }
        }
    }
    let (snapshot, window) = match matched.as_slice() {
        [] => return Ok(None),
        [window] => window,
        _ => return Err("More than one open browser window is linked to this saved browser. Use Sync tabs in the window you want to save.".into()),
    };
    let mut current = browser.clone();
    current.tabs = window.tabs.clone();
    current.active_tab = window.active_tab;
    if current.tabs.is_empty() || current.validate().is_err() {
        return Err("The linked browser has no shareable tabs to sync.".into());
    }
    Ok(Some((current, snapshot.client_id.clone(), window.id)))
}

pub async fn current_saved_browser_tabs(
    app: AppHandle,
    destination: String,
    saved: WorkspaceItem,
) -> Result<Option<(Browser, String, u64, String, i64)>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bridge = app.state::<Bridge>();
        let (bindings, version, generation) = {
            let state = bridge.state.lock().map_err(|e| e.to_string())?;
            if !state
                .config
                .browser_bindings
                .iter()
                .any(|binding| binding.destination_id == destination)
            {
                return Ok(None);
            }
            let Some(version) = destination_revision(&state.config, &destination)? else {
                return Ok(None);
            };
            (
                state.config.browser_bindings.clone(),
                version,
                state.ownership_generation,
            )
        };
        let snapshots = bridge.capture_snapshots_with_discovery(true, true);
        Ok(
            tabs_for_linked_saved_browser(&snapshots.0, &bindings, &destination, &saved)?.map(
                |(current, client_id, window_id)| {
                    (current, version, generation, client_id, window_id)
                },
            ),
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTabUpdate {
    index: usize,
    browser: Browser,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
enum TabUpdateFailure {
    ExtensionDidNotRespond,
    WindowNotMatched,
    OtherLiveWriter,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceTabUpdates {
    updates: Vec<WorkspaceTabUpdate>,
    failure: Option<TabUpdateFailure>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedTabUpdate {
    store: crate::workspaces::WorkspaceStore,
    updated: usize,
    unmatched: usize,
    failure: Option<TabUpdateFailure>,
}

fn tab_update_failure(
    workspace: &crate::workspaces::Workspace,
    snapshots: &CapturedSnapshots,
) -> TabUpdateFailure {
    if snapshots.0.iter().any(|snapshot| {
        workspace
            .items
            .iter()
            .any(|item| is_browser_kind(item, snapshot.browser))
    }) {
        TabUpdateFailure::WindowNotMatched
    } else {
        TabUpdateFailure::ExtensionDidNotRespond
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LocationSummary {
    id: String,
    name: String,
    current: bool,
    window_count: usize,
    browser_count: usize,
    browser_titles: Vec<String>,
    ambiguous: bool,
}
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceLocations {
    workspace_id: String,
    locations: Vec<LocationSummary>,
    failure: Option<TabUpdateFailure>,
}
struct Location {
    summary: LocationSummary,
    targets: HashMap<usize, Vec<(String, u32)>>,
}

// Resolve remembered HWND/PID or KWin window IDs against the compositor's
// current inventory. This is deliberately based on live windows, not on the
// desktop where the workspace was last opened or where Warp is displayed.
fn locations_for_workspace(
    workspace: &crate::workspaces::Workspace,
    active: &HashMap<String, Active>,
    snapshot: &crate::workspaces::DesktopSnapshot,
) -> Vec<Location> {
    locations_for_workspace_with_saved(workspace, active, snapshot, true)
}

fn locations_for_workspace_with_saved(
    workspace: &crate::workspaces::Workspace,
    active: &HashMap<String, Active>,
    snapshot: &crate::workspaces::DesktopSnapshot,
    include_saved: bool,
) -> Vec<Location> {
    locations_for_workspace_cached(
        workspace,
        active,
        snapshot,
        include_saved,
        &mut HashMap::new(),
    )
}

fn locations_for_workspace_cached(
    workspace: &crate::workspaces::Workspace,
    active: &HashMap<String, Active>,
    snapshot: &crate::workspaces::DesktopSnapshot,
    include_saved: bool,
    firefox_paths: &mut HashMap<u32, Option<PathBuf>>,
) -> Vec<Location> {
    let mut identities: Vec<HashSet<(String, u32)>> = workspace
        .items
        .iter()
        .map(|item| {
            let mut ids = HashSet::new();
            if include_saved && !item.window.id.is_empty() && item.window.pid != 0 {
                ids.insert((item.window.id.clone(), item.window.pid));
            }
            ids
        })
        .collect();
    for entry in active.values().filter(|entry| entry.id == workspace.id) {
        for (index, item) in workspace.items.iter().enumerate() {
            if !include_saved && item.launch.new_window {
                continue;
            }
            let key = (
                item.window.id.clone(),
                item.window.pid,
                item.window.app_id.clone(),
                item.window.desktop_id.clone(),
            );
            let mut matching = entry
                .saved
                .iter()
                .enumerate()
                .filter(|(_, saved)| **saved == key);
            if let (Some((old_index, _)), None) = (matching.next(), matching.next()) {
                if let Some(Some(target)) = entry.targets.get(old_index) {
                    identities[index].insert(target.clone());
                }
            }
        }
    }
    let mut grouped: HashMap<String, Location> = HashMap::new();
    for located in &snapshot.windows {
        let identity = (located.window.id.clone(), located.window.pid);
        for (index, item) in workspace.items.iter().enumerate() {
            if !identities[index].contains(&identity)
                || !item
                    .window
                    .app_id
                    .eq_ignore_ascii_case(&located.window.app_id)
            {
                continue;
            }
            // An association can outlive an edit to the saved Firefox profile.
            // Do not reuse or offer to move a window when the owning process
            // proves it belongs to a different profile. Unknown identity keeps
            // the existing review-compatible behavior.
            if let Some(browser) = item.browser.as_ref().filter(|browser| {
                browser.kind == BrowserKind::Firefox && !browser.profile_path.is_empty()
            }) {
                if crate::firefox::is_firefox(&located.window) {
                    let path = firefox_paths.entry(located.window.pid).or_insert_with(|| {
                        crate::firefox::tracked_profile_path(located.window.pid)
                    });
                    if path.as_ref().is_some_and(|path| {
                        crate::firefox::same_tracked_profile(path, &browser.profile_path)
                            == Some(false)
                    }) {
                        continue;
                    }
                }
            }
            for desktop in &located.desktops {
                if desktop.id.is_empty() {
                    continue;
                }
                let current = snapshot
                    .current
                    .as_ref()
                    .is_some_and(|value| value.id == desktop.id);
                let name = if desktop.name.is_empty() {
                    if current {
                        "This desktop"
                    } else {
                        "Another desktop"
                    }
                    .to_string()
                } else {
                    desktop.name.clone()
                };
                let entry = grouped
                    .entry(desktop.id.clone())
                    .or_insert_with(|| Location {
                        summary: LocationSummary {
                            id: desktop.id.clone(),
                            name,
                            current,
                            window_count: 0,
                            browser_count: 0,
                            browser_titles: vec![],
                            ambiguous: false,
                        },
                        targets: HashMap::new(),
                    });
                let targets = entry.targets.entry(index).or_default();
                if !targets.contains(&identity) {
                    targets.push(identity.clone());
                    if is_browser_kind(item, BrowserKind::Firefox)
                        || is_browser_kind(item, BrowserKind::Chromium)
                    {
                        entry
                            .summary
                            .browser_titles
                            .push(located.window.title.clone());
                    }
                }
            }
        }
    }
    let mut result: Vec<_> = grouped.into_values().collect();
    for entry in &mut result {
        entry.summary.window_count = entry.targets.len();
        entry.summary.browser_count = entry
            .targets
            .keys()
            .filter(|&&index| has_browser(std::slice::from_ref(&workspace.items[index])))
            .count();
        entry.summary.ambiguous = entry.targets.iter().any(|(&index, targets)| {
            has_browser(std::slice::from_ref(&workspace.items[index])) && targets.len() > 1
        });
    }
    result.sort_by(|left, right| {
        right
            .summary
            .current
            .cmp(&left.summary.current)
            .then_with(|| left.summary.name.cmp(&right.summary.name))
            .then_with(|| left.summary.id.cmp(&right.summary.id))
    });
    result
}

fn open_workspace_state(
    app: &AppHandle,
    workspace: &crate::workspaces::Workspace,
) -> Result<(crate::workspaces::DesktopSnapshot, Vec<Location>), String> {
    let snapshot = crate::platform::desktop_snapshot(app)?;
    if snapshot.current.is_none() {
        return Err("The current desktop could not be identified.".into());
    }
    let bridge = app.state::<Bridge>();
    let active = bridge
        .state
        .lock()
        .map_err(|e| e.to_string())?
        .config
        .active
        .clone();
    let locations = locations_for_workspace_with_saved(workspace, &active, &snapshot, false);
    Ok((snapshot, locations))
}

fn saved_workspace(app: &AppHandle, id: &str) -> Result<crate::workspaces::Workspace, String> {
    crate::workspaces::load(app)?
        .profiles
        .into_iter()
        .find(|profile| profile.id == id)
        .ok_or_else(|| "Workspace no longer exists.".into())
}

pub fn workspace_active_targets_here(
    app: &AppHandle,
    workspace: &crate::workspaces::Workspace,
) -> Result<Vec<Option<(String, u32)>>, String> {
    let (_, locations) = open_workspace_state(app, workspace)?;
    if locations.iter().any(|location| !location.summary.current) {
        return Err(
            "This workspace has windows on another desktop. Choose Move here or Go there.".into(),
        );
    }
    let mut result = vec![None; workspace.items.len()];
    if let Some(location) = locations.iter().find(|location| location.summary.current) {
        for (&index, targets) in &location.targets {
            if let [target] = targets.as_slice() {
                if location
                    .targets
                    .values()
                    .filter(|other| other.contains(target))
                    .count()
                    == 1
                {
                    result[index] = Some(target.clone());
                }
            }
        }
    }
    Ok(result)
}

#[tauri::command]
pub async fn workspace_open_locations(
    app: AppHandle,
    workspace_id: String,
) -> Result<Vec<LocationSummary>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let workspace = saved_workspace(&app, &workspace_id)?;
        let (_, locations) = open_workspace_state(&app, &workspace)?;
        Ok(locations
            .into_iter()
            .map(|location| location.summary)
            .collect())
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn workspace_go_to_desktop(
    app: AppHandle,
    workspace_id: String,
    desktop_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let workspace = saved_workspace(&app, &workspace_id)?;
        let (_, locations) = open_workspace_state(&app, &workspace)?;
        if !locations
            .iter()
            .any(|location| location.summary.id == desktop_id)
        {
            return Err("Those workspace windows are no longer on that desktop.".into());
        }
        crate::platform::switch_to_desktop(&app, &desktop_id)
    })
    .await
    .map_err(|error| error.to_string())?
}

fn move_windows_with_rollback(
    windows: &[crate::workspaces::WindowInfo],
    source: &str,
    destination: &str,
    mut check_desktop: impl FnMut() -> Result<(), String>,
    mut move_window: impl FnMut(&crate::workspaces::WindowInfo, &str) -> Result<(), String>,
) -> Result<(), String> {
    let mut attempted = Vec::new();
    for window in windows {
        attempted.push(window);
        if let Err(error) = check_desktop().and_then(|()| move_window(window, destination)) {
            let mut failed_rollback = false;
            for moved in attempted.iter().rev() {
                if move_window(moved, source).is_err() {
                    failed_rollback = true;
                }
            }
            return Err(if failed_rollback {
                format!("{error} Some windows could not be returned; check both desktops.")
            } else {
                format!("{error} The windows were returned to their original desktop.")
            });
        }
    }
    Ok(())
}

#[tauri::command]
pub async fn workspace_move_to_desktop(
    app: AppHandle,
    workspace_id: String,
    desktop_id: String,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let workspace = saved_workspace(&app, &workspace_id)?;
        let (snapshot, locations) = open_workspace_state(&app, &workspace)?;
        let current = snapshot
            .current
            .as_ref()
            .ok_or("The current desktop could not be identified.")?
            .id
            .clone();
        let source = locations
            .iter()
            .find(|location| location.summary.id == desktop_id && !location.summary.current)
            .ok_or("Those workspace windows are no longer on that desktop.")?;
        let identities: HashSet<_> = source.targets.values().flatten().cloned().collect();
        let windows: Vec<_> = snapshot
            .windows
            .iter()
            .filter(|entry| {
                identities.contains(&(entry.window.id.clone(), entry.window.pid))
                    && entry
                        .desktops
                        .iter()
                        .any(|desktop| desktop.id == desktop_id)
            })
            .map(|entry| entry.window.clone())
            .collect();
        if windows.len() != identities.len() || windows.is_empty() {
            return Err("The workspace windows changed. Try again.".into());
        }
        move_windows_with_rollback(
            &windows,
            &desktop_id,
            &current,
            || {
                crate::platform::current_desktop_key(&app).and_then(|id| {
                    if id != current {
                        return Err(
                            "The current desktop changed while moving the workspace.".into()
                        );
                    }
                    Ok(())
                })
            },
            |window, destination| crate::platform::move_to_desktop(&app, window, destination),
        )
    })
    .await
    .map_err(|error| error.to_string())?
}

#[cfg(test)]
fn location_tab_updates(
    workspace: &crate::workspaces::Workspace,
    location: &Location,
    desktop: &crate::workspaces::DesktopSnapshot,
    snapshots: &CapturedSnapshots,
) -> Vec<WorkspaceTabUpdate> {
    // Match browser-extension windows against every native window first. A
    // same-title window on a different desktop must remain a competitor.
    let mut observed: Vec<_> = desktop
        .windows
        .iter()
        .map(|entry| WorkspaceItem {
            label: entry.window.title.clone(),
            window: entry.window.clone(),
            launch: Default::default(),
            browser: None,
            terminal: None,
            capture_note: String::new(),
        })
        .collect();
    // Preserve the saved tabs as matching evidence for the exact native
    // target. Other desktops remain competitors, and a missing snapshot must
    // never be mistaken for a successful update of the saved tabs.
    for (&index, targets) in &location.targets {
        let [target] = targets.as_slice() else {
            continue;
        };
        if location
            .targets
            .values()
            .filter(|other| other.contains(target))
            .count()
            != 1
        {
            continue;
        }
        if let Some(candidate) = observed.iter_mut().find(|candidate| {
            (candidate.window.id.as_str(), candidate.window.pid) == (target.0.as_str(), target.1)
        }) {
            candidate.browser = workspace
                .items
                .get(index)
                .and_then(|item| item.browser.clone());
        }
    }
    let matched: HashSet<_> = snapshots.enrich(&mut observed).into_iter().collect();
    location
        .targets
        .iter()
        .filter_map(|(&index, targets)| {
            let [target] = targets.as_slice() else {
                return None;
            };
            let item = workspace.items.get(index)?;
            let (candidate_index, candidate) =
                observed.iter().enumerate().find(|(_, candidate)| {
                    (candidate.window.id.as_str(), candidate.window.pid)
                        == (target.0.as_str(), target.1)
                })?;
            if !matched.contains(&candidate_index) {
                return None;
            }
            let mut browser = candidate.browser.clone()?;
            if !is_browser_kind(item, browser.kind) || browser.tabs.is_empty() {
                return None;
            }
            if browser.kind == BrowserKind::Chromium
                && !item
                    .window
                    .app_id
                    .eq_ignore_ascii_case(&candidate.window.app_id)
            {
                return None;
            }
            if let Some(previous) = item.browser.as_ref() {
                if previous.kind != browser.kind
                    || (!previous.profile_path.is_empty()
                        && !browser.profile_path.is_empty()
                        && !same_path(&previous.profile_path, &browser.profile_path))
                {
                    return None;
                }
                if browser.profile_path.is_empty() {
                    browser.profile_path = previous.profile_path.clone();
                }
                if browser.profile_name.is_empty() {
                    browser.profile_name = previous.profile_name.clone();
                }
            }
            Some(WorkspaceTabUpdate { index, browser })
        })
        .collect()
}

#[cfg(test)]
fn selected_location<'a>(
    locations: &'a [Location],
    desktop_id: Option<&str>,
) -> Result<Option<&'a Location>, String> {
    if let Some(id) = desktop_id.filter(|id| !id.is_empty()) {
        return locations
            .iter()
            .find(|location| location.summary.id == id && location.summary.browser_count > 0)
            .map(Some)
            .ok_or("The browser is no longer open on that desktop. Choose a source again.".into());
    }
    let mut candidates = locations
        .iter()
        .filter(|location| location.summary.browser_count > 0);
    let first = candidates.next();
    if candidates.next().is_some() {
        return Err("Choose which desktop to update URLs from.".into());
    }
    Ok(first)
}

#[tauri::command]
pub async fn workspace_locations(
    app: AppHandle,
    profile: Option<crate::workspaces::Workspace>,
    resolve_browsers: Option<bool>,
    wait_for_idle: Option<bool>,
) -> Result<Vec<WorkspaceLocations>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let snapshot = crate::platform::desktop_snapshot(&app)?;
        let bridge = app.state::<Bridge>();
        let active = bridge
            .state
            .lock()
            .map_err(|e| e.to_string())?
            .config
            .active
            .clone();
        let profiles = if let Some(profile) = profile {
            vec![profile]
        } else {
            crate::workspaces::load(&app)?.profiles
        };
        let mut result = Vec::new();
        let mut firefox_paths = HashMap::new();
        for workspace in &profiles {
            let mut locations = locations_for_workspace_cached(
                workspace,
                &active,
                &snapshot,
                true,
                &mut firefox_paths,
            );
            let mut failure = None;
            // Listing workspaces only reads native window metadata. Tab data is
            // requested on demand when an explicit update needs a fallback.
            if resolve_browsers.unwrap_or(false)
                && !locations
                    .iter()
                    .any(|location| location.summary.browser_count > 0)
            {
                let snapshots =
                    bridge.capture_snapshots_with_discovery(true, wait_for_idle.unwrap_or(false));
                locations = browser_locations(workspace, &active, &snapshot, &snapshots);
                if !locations
                    .iter()
                    .any(|location| location.summary.browser_count > 0)
                {
                    failure = Some(tab_update_failure(workspace, &snapshots));
                }
            }
            result.push(WorkspaceLocations {
                workspace_id: workspace.id.clone(),
                locations: locations
                    .into_iter()
                    .map(|location| location.summary)
                    .collect(),
                failure,
            });
        }
        Ok(result)
    })
    .await
    .map_err(|error| error.to_string())?
}

// Prefer the restored native window, then compare profiles, tabs and titles.
// A browser window must be the unique best match in both directions.
#[cfg(test)]
fn matching_workspace_tabs(
    workspace: &crate::workspaces::Workspace,
    current: &[crate::workspaces::WindowInfo],
    snapshots: &CapturedSnapshots,
    active: Option<&Active>,
) -> Vec<WorkspaceTabUpdate> {
    matching_workspace_tabs_with_evidence(workspace, current, snapshots, active)
        .into_iter()
        .map(|(update, _, _)| update)
        .collect()
}

fn matching_workspace_tabs_with_evidence(
    workspace: &crate::workspaces::Workspace,
    current: &[crate::workspaces::WindowInfo],
    snapshots: &CapturedSnapshots,
    active: Option<&Active>,
) -> Vec<(WorkspaceTabUpdate, bool, (String, u32))> {
    let mut observed: Vec<_> = current
        .iter()
        .cloned()
        .map(|window| WorkspaceItem {
            label: window.title.clone(),
            window,
            launch: Default::default(),
            browser: None,
            terminal: None,
            capture_note: String::new(),
        })
        .collect();
    snapshots.enrich(&mut observed);
    let mut pairs = Vec::new();
    for (index, item) in workspace.items.iter().enumerate() {
        let key = (
            item.window.id.clone(),
            item.window.pid,
            item.window.app_id.clone(),
            item.window.desktop_id.clone(),
        );
        let target = active
            .filter(|active| active.id == workspace.id)
            .and_then(|active| {
                (active.saved.get(index) == Some(&key))
                    .then(|| active.targets.get(index))
                    .flatten()
            })
            .and_then(|target| target.as_ref())
            .cloned()
            .unwrap_or_else(|| (item.window.id.clone(), item.window.pid));
        for (observed_index, candidate) in observed.iter().enumerate() {
            let Some(browser) = candidate.browser.as_ref() else {
                continue;
            };
            if !is_browser_kind(item, browser.kind) || browser.tabs.is_empty() {
                continue;
            }
            if browser.kind == BrowserKind::Chromium
                && !item
                    .window
                    .app_id
                    .eq_ignore_ascii_case(&candidate.window.app_id)
            {
                continue;
            }
            let previous = item.browser.as_ref();
            if previous.is_some_and(|old| {
                old.kind != browser.kind
                    || (!old.profile_path.is_empty()
                        && !browser.profile_path.is_empty()
                        && !same_path(&old.profile_path, &browser.profile_path))
            }) {
                continue;
            }
            let exact = !target.0.is_empty()
                && (target.0.as_str(), target.1)
                    == (candidate.window.id.as_str(), candidate.window.pid);
            let overlap = previous
                .map(|old| {
                    browser
                        .tabs
                        .iter()
                        .filter(|tab| old.tabs.iter().any(|saved| saved.url == tab.url))
                        .count()
                })
                .unwrap_or(0);
            if !exact
                && overlap == 0
                && previous.is_some_and(|old| {
                    !old.profile_path.is_empty() && browser.profile_path.is_empty()
                })
            {
                continue;
            }
            let title = item
                .window
                .title
                .eq_ignore_ascii_case(&candidate.window.title);
            pairs.push((index, observed_index, (exact, overlap, title)));
        }
    }
    pairs
        .iter()
        .filter_map(|&(index, observed_index, score)| {
            let item_best = pairs
                .iter()
                .filter(|&&(other, _, candidate)| other == index && candidate >= score)
                .count()
                == 1;
            let window_best = pairs
                .iter()
                .filter(|&&(_, other, candidate)| other == observed_index && candidate >= score)
                .count()
                == 1;
            if !item_best || !window_best {
                return None;
            }
            let mut browser = observed[observed_index].browser.clone()?;
            if let Some(previous) = workspace.items[index].browser.as_ref() {
                if browser.profile_path.is_empty() {
                    browser.profile_path = previous.profile_path.clone();
                }
                if browser.profile_name.is_empty() {
                    browser.profile_name = previous.profile_name.clone();
                }
            }
            Some((
                WorkspaceTabUpdate { index, browser },
                score.0,
                (
                    observed[observed_index].window.id.clone(),
                    observed[observed_index].window.pid,
                ),
            ))
        })
        .collect()
}

// A newly saved workspace has no restored-desktop association yet. Only infer
// it when there is one clear match: the original native window, or at least two
// distinct saved web URLs. Leave competing workspaces and weak matches for the
// user to choose, and never update other, weakly matched windows as a side effect.
#[cfg(test)]
fn infer_workspace_tabs(
    workspaces: &[crate::workspaces::Workspace],
    current: &[crate::workspaces::WindowInfo],
    snapshots: &CapturedSnapshots,
    platform: &str,
) -> Option<(usize, Vec<WorkspaceTabUpdate>)> {
    let mut matches = Vec::new();
    for (workspace_index, workspace) in workspaces
        .iter()
        .enumerate()
        .filter(|(_, workspace)| workspace.platform == platform)
    {
        let mut exact = false;
        let updates: Vec<_> =
            matching_workspace_tabs_with_evidence(workspace, current, snapshots, None)
                .into_iter()
                .filter_map(|(update, same_window, _)| {
                    let saved = workspace.items[update.index].browser.as_ref();
                    let overlap: HashSet<_> = update
                        .browser
                        .tabs
                        .iter()
                        .map(|tab| tab.url.as_str())
                        .filter(|url| {
                            (url.starts_with("https://") || url.starts_with("http://"))
                                && saved.is_some_and(|browser| {
                                    browser.tabs.iter().any(|tab| tab.url == *url)
                                })
                        })
                        .collect();
                    if !same_window && overlap.len() < 2 {
                        return None;
                    }
                    exact |= same_window;
                    Some(update)
                })
                .collect();
        if !updates.is_empty() {
            matches.push((workspace_index, exact, updates));
        }
    }
    let exact_count = matches.iter().filter(|(_, exact, _)| *exact).count();
    if exact_count == 1 {
        let (index, _, updates) = matches.into_iter().find(|(_, exact, _)| *exact)?;
        return Some((index, updates));
    }
    if exact_count > 1 || matches.len() != 1 {
        return None;
    }
    let (index, _, updates) = matches.pop()?;
    Some((index, updates))
}

fn browser_locations(
    workspace: &crate::workspaces::Workspace,
    active: &HashMap<String, Active>,
    desktop: &crate::workspaces::DesktopSnapshot,
    snapshots: &CapturedSnapshots,
) -> Vec<Location> {
    let locations = locations_for_workspace(workspace, active, desktop);
    if locations
        .iter()
        .any(|location| location.summary.browser_count > 0)
    {
        return locations;
    }
    let all: Vec<_> = desktop
        .windows
        .iter()
        .map(|entry| entry.window.clone())
        .collect();
    let mut targets = vec![None; workspace.items.len()];
    for (update, exact, target) in
        matching_workspace_tabs_with_evidence(workspace, &all, snapshots, None)
    {
        let saved = workspace.items[update.index].browser.as_ref();
        let overlap: HashSet<_> = update
            .browser
            .tabs
            .iter()
            .map(|tab| tab.url.as_str())
            .filter(|url| {
                (url.starts_with("https://") || url.starts_with("http://"))
                    && saved.is_some_and(|browser| browser.tabs.iter().any(|tab| tab.url == *url))
            })
            .collect();
        if exact || overlap.len() >= 2 {
            targets[update.index] = Some(target);
        }
    }
    if targets.iter().all(Option::is_none) {
        return locations;
    }
    let saved = workspace
        .items
        .iter()
        .map(|item| {
            (
                item.window.id.clone(),
                item.window.pid,
                item.window.app_id.clone(),
                item.window.desktop_id.clone(),
            )
        })
        .collect();
    let inferred = Active {
        id: workspace.id.clone(),
        targets,
        saved,
    };
    let inferred_active = HashMap::from([("inferred".to_string(), inferred)]);
    locations_for_workspace(workspace, &inferred_active, desktop)
}

// A native title or desktop is not proof that a browser-extension window owns
// a saved item. Only copy tabs from a uniquely linked extension window.
fn linked_workspace_tab_updates(
    workspace: &crate::workspaces::Workspace,
    state: &State,
    snapshots: &[Snapshot],
) -> (Vec<WorkspaceTabUpdate>, bool) {
    let mut conflict = false;
    let updates = workspace
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let browser_kind = item.browser.as_ref()?.kind;
            let saved = saved_window_key(item);
            if workspace
                .items
                .iter()
                .filter(|other| saved_window_key(other) == saved)
                .count()
                != 1
            {
                return None;
            }
            // Check live ownership before collecting a unique snapshot. If
            // two linked windows both respond, the snapshot lookup itself is
            // ambiguous and would otherwise hide the live-writer conflict.
            let competing_live = state.config.browser_bindings.iter().any(|binding| {
                binding.destination_id == workspace.id
                    && binding.saved == saved
                    && snapshots.iter().any(|snapshot| {
                        snapshot.browser == browser_kind
                            && snapshot.client_id == binding.client_id
                            && snapshot.session_id == binding.session_id
                            && snapshot
                                .windows
                                .iter()
                                .any(|window| window.id == binding.window_id)
                    })
                    && has_other_live_item(
                        state,
                        &workspace.id,
                        &saved,
                        &binding.client_id,
                        binding.window_id,
                        Some(browser_kind),
                    )
            });
            if competing_live {
                conflict = true;
                return None;
            }
            let (browser, client_id, window_id) = tabs_for_linked_saved_browser(
                snapshots,
                &state.config.browser_bindings,
                &workspace.id,
                item,
            )
            .ok()
            .flatten()?;
            if has_other_live_item(
                state,
                &workspace.id,
                &saved,
                &client_id,
                window_id,
                Some(browser_kind),
            ) {
                conflict = true;
                return None;
            }
            Some(WorkspaceTabUpdate { index, browser })
        })
        .collect();
    (updates, conflict)
}

#[tauri::command]
pub async fn current_workspace_tabs(
    app: AppHandle,
    profile: crate::workspaces::Workspace,
    desktop_id: Option<String>,
) -> Result<WorkspaceTabUpdates, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if desktop_id.as_deref().is_some_and(|id| !id.is_empty()) {
            return Err(
                "Browser tabs are synced from linked browser windows. Try the update again.".into(),
            );
        }
        let bridge = app.state::<Bridge>();
        let (version, generation) = {
            let state = bridge.state.lock().map_err(|e| e.to_string())?;
            (
                destination_revision(&state.config, &profile.id)?,
                state.ownership_generation,
            )
        };
        let snapshots = bridge.capture_snapshots_with_discovery(true, false);
        let state = bridge.state.lock().map_err(|e| e.to_string())?;
        if state.ownership_generation != generation
            || destination_revision(&state.config, &profile.id)? != version
        {
            return Err("Browser links changed while syncing. Try again.".into());
        }
        let (updates, conflict) = linked_workspace_tab_updates(&profile, &state, &snapshots.0);
        let failure = if conflict {
            Some(TabUpdateFailure::OtherLiveWriter)
        } else {
            updates
                .is_empty()
                .then(|| tab_update_failure(&profile, &snapshots))
        };
        Ok(WorkspaceTabUpdates { updates, failure })
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn update_saved_workspace_tabs(
    app: AppHandle,
    workspace_id: String,
    desktop_id: Option<String>,
) -> Result<SavedTabUpdate, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if desktop_id.as_deref().is_some_and(|id| !id.is_empty()) {
            return Err(
                "Browser tabs are synced from linked browser windows. Try the update again.".into(),
            );
        }
        let bridge = app.state::<Bridge>();
        let (version, generation) = {
            let state = bridge.state.lock().map_err(|e| e.to_string())?;
            (
                destination_revision(&state.config, &workspace_id)?,
                state.ownership_generation,
            )
        };
        let runtime = app.state::<crate::Runtime>();
        let expected = {
            let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
            let store = crate::workspaces::load(&app)?;
            store
                .profiles
                .into_iter()
                .find(|profile| profile.id == workspace_id)
                .ok_or("This workspace no longer exists.")?
        };
        let snapshots = bridge.capture_snapshots_with_discovery(true, true);
        let _guard = runtime
            .workspace_io
            .lock()
            .map_err(|error| error.to_string())?;
        if runtime.restoring.load(Ordering::SeqCst) {
            return Err("Wait for the workspace to finish opening, then sync again.".into());
        }
        let mut store = crate::workspaces::load(&app)?;
        let workspace = store
            .profiles
            .iter_mut()
            .find(|profile| profile.id == workspace_id)
            .ok_or("This workspace no longer exists.")?;
        if revision(workspace)? != revision(&expected)? {
            return Err("The workspace changed while syncing. Review it and try again.".into());
        }
        let state = bridge.state.lock().map_err(|e| e.to_string())?;
        if state.ownership_generation != generation
            || destination_revision(&state.config, &workspace_id)? != version
        {
            return Err("Browser links changed while syncing. Try again.".into());
        }
        let total = workspace
            .items
            .iter()
            .filter(|item| has_browser(std::slice::from_ref(item)))
            .count();
        let (updates, conflict) = linked_workspace_tab_updates(workspace, &state, &snapshots.0);
        let updated = updates.len();
        let failure = if conflict {
            Some(TabUpdateFailure::OtherLiveWriter)
        } else {
            (updated == 0).then(|| tab_update_failure(workspace, &snapshots))
        };
        for update in updates {
            let item = &mut workspace.items[update.index];
            item.browser = Some(update.browser);
            crate::workspaces::clear_browser_capture_note(item);
        }
        if updated > 0 {
            crate::workspaces::save(&app, &store)?;
        }
        Ok(SavedTabUpdate {
            store,
            updated,
            unmatched: total.saturating_sub(updated),
            failure,
        })
    })
    .await
    .map_err(|error| error.to_string())?
}
#[tauri::command]
pub fn set_bridge_enabled(app: AppHandle, enabled: bool) -> Result<BridgeInfo, String> {
    if enabled {
        start(&app)?;
    } else {
        let bridge = app.state::<Bridge>();
        let worker = {
            let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
            if let Some(stop) = state.running.take() {
                stop.store(false, Ordering::SeqCst);
            }
            state.snapshots.clear();
            state.connections.clear();
            state.live_destinations.clear();
            state.request_id.clear();
            state.request_target = None;
            state.request_window = None;
            state.request_unsupported = false;
            state.request_blocked = false;
            state.awaiting.clear();
            state.requested.clear();
            state.config.enabled = false;
            state.ownership_generation = state.ownership_generation.wrapping_add(1);
            state.config.live = false;
            state.config.live_clients.clear();
            write_config(&app, &state.config)?;
            state.worker.take()
        };
        if let Some(worker) = worker {
            let _ = worker.join();
        }
    }
    bridge_status(app)
}
#[tauri::command]
pub fn set_bridge_live(app: AppHandle, live: bool) -> Result<BridgeInfo, String> {
    if live {
        start(&app)?;
    }
    let bridge = app.state::<Bridge>();
    {
        let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
        state.config.live = live;
        state.config.live_clients.clear();
        if !live {
            state.snapshots.clear();
            state.live_destinations.clear();
        }
        write_config(&app, &state.config)?;
    }
    bridge_status(app)
}
pub fn restore_enabled(app: &AppHandle) -> Result<(), String> {
    let config = read_config(app);
    {
        let bridge = app.state::<Bridge>();
        let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
        commit_opened_config(&mut state, config.clone());
    }
    if config.enabled {
        start(app)?;
    }
    Ok(())
}
fn prepare_bridge_config(config: &mut Config) {
    if config.port != BRIDGE_PORT
        || config.protocol_version != SECURE_PROTOCOL_VERSION
        || config.token.len() != 32
        || !config.token.bytes().all(|b| b.is_ascii_hexdigit())
    {
        // An existing pairing points at a different listener; require a new
        // code so it cannot authorize a different process on the old port.
        config.token = uuid::Uuid::new_v4().simple().to_string();
    }
    config.port = BRIDGE_PORT;
    config.protocol_version = SECURE_PROTOCOL_VERSION;
}
fn bind_bridge(port: u16) -> Result<TcpListener, String> {
    TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, port)).map_err(|_| {
        format!("Browser connection port {port} is unavailable. Close any app using it or check your system's port reservations, then try again.")
    })
}
fn start(app: &AppHandle) -> Result<(), String> {
    let bridge = app.state::<Bridge>();
    let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
    if state
        .running
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::SeqCst))
    {
        return Ok(());
    }
    let mut config = read_config(app);
    prepare_bridge_config(&mut config);
    let listener = bind_bridge(BRIDGE_PORT)?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    config.enabled = true;
    write_config(app, &config)?;
    let running = Arc::new(AtomicBool::new(true));
    state.config = config.clone();
    state.ownership_generation = state.ownership_generation.wrapping_add(1);
    state.running = Some(running.clone());
    let app = app.clone();
    state.worker = Some(std::thread::spawn(move || {
        let mut secure = match SecureBridge::new(&config.token) {
            Ok(secure) => secure,
            Err(_) => {
                running.store(false, Ordering::SeqCst);
                return;
            }
        };
        while running.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => serve(stream, &app, &mut secure, &running),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(_) => break,
            }
        }
        running.store(false, Ordering::SeqCst);
    }));
    Ok(())
}

fn extension_manifest(browser: &str) -> Result<&'static str, String> {
    Ok(match browser {
        "firefox" => include_str!("../../browser-extension/firefox-manifest.json"),
        "chromium" => include_str!("../../browser-extension/chromium-manifest.json"),
        _ => return Err("Choose Firefox or Chromium.".into()),
    })
}
fn version_parts(version: &str) -> Option<[u16; 4]> {
    let mut result = [0; 4];
    let parts: Vec<_> = version.split('.').collect();
    if parts.is_empty() || parts.len() > result.len() {
        return None;
    }
    for (index, part) in parts.iter().enumerate() {
        if part.is_empty() || !part.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        result[index] = part.parse().ok()?;
    }
    Some(result)
}
fn sync_extension(
    path: &Path,
    browser: &str,
    force: bool,
) -> Result<Option<PreparedExtension>, String> {
    let manifest = extension_manifest(browser)?;
    let current: serde_json::Value = serde_json::from_str(manifest).map_err(|e| e.to_string())?;
    let version = current["version"]
        .as_str()
        .ok_or("Extension version is missing.")?;
    let current_parts = version_parts(version).ok_or("Extension version is invalid.")?;
    let mut write_assets = force;
    if !force {
        let existing = match fs::read(path.join("manifest.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let existing: serde_json::Value =
            serde_json::from_slice(&existing).map_err(|e| e.to_string())?;
        if existing["name"].as_str() != Some("Window Warp") {
            return Ok(None);
        }
        let old = existing["version"]
            .as_str()
            .and_then(version_parts)
            .ok_or("Prepared extension version is invalid.")?;
        if old > current_parts {
            return Ok(None);
        }
        write_assets = old < current_parts
            || [
                "background.js",
                "popup.html",
                "popup.css",
                "popup.js",
                "icon.png",
            ]
            .iter()
            .any(|name| !path.join(name).is_file());
    }
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    let marker_path = path.join("warp-managed.json");
    let installation_id = fs::read(&marker_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        .and_then(|value| value["id"].as_str().map(str::to_owned))
        .filter(|id| uuid::Uuid::parse_str(id).is_ok())
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let marker = serde_json::to_vec(&serde_json::json!({"id":installation_id}))
        .map_err(|e| e.to_string())?;
    if fs::read(&marker_path).ok().as_deref() != Some(marker.as_slice()) {
        fs::write(&marker_path, marker).map_err(|e| e.to_string())?;
    }
    if write_assets {
        for (name, contents) in [
            (
                "background.js",
                include_str!("../../browser-extension/common/background.js"),
            ),
            (
                "popup.html",
                include_str!("../../browser-extension/common/popup.html"),
            ),
            (
                "popup.css",
                include_str!("../../browser-extension/common/popup.css"),
            ),
            (
                "popup.js",
                include_str!("../../browser-extension/common/popup.js"),
            ),
        ] {
            fs::write(path.join(name), contents).map_err(|e| e.to_string())?;
        }
        fs::write(
            path.join("icon.png"),
            include_bytes!("../../browser-extension/common/icon.png"),
        )
        .map_err(|e| e.to_string())?;
        // Publish the new version only after its files are ready.
        fs::write(path.join("manifest.json"), manifest).map_err(|e| e.to_string())?;
    }
    Ok(Some(PreparedExtension {
        installation_id,
        version: version.to_string(),
    }))
}
fn extension_root(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("browser-extensions"))
}
pub fn refresh_prepared_extensions(app: &AppHandle) -> Result<(), String> {
    let root = extension_root(app)?;
    let mut prepared = HashMap::new();
    let mut errors = Vec::new();
    for browser in ["chromium", "firefox"] {
        match sync_extension(&root.join(browser), browser, false) {
            Ok(Some(value)) => {
                prepared.insert(browser.to_string(), value);
            }
            Ok(None) => {}
            Err(error) => errors.push(format!("{browser}: {error}")),
        }
    }
    let bridge = app.state::<Bridge>();
    let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
    state.prepared = prepared;
    state.extension_update_error = (!errors.is_empty()).then(|| {
        "Could not update an extension automatically. Prepare it again in Settings.".to_string()
    });
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}
#[tauri::command]
pub fn prepare_extension(app: AppHandle, browser: String) -> Result<String, String> {
    let path = extension_root(&app)?.join(&browser);
    let result = sync_extension(&path, &browser, true);
    let bridge = app.state::<Bridge>();
    let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
    match result {
        Ok(Some(prepared)) => {
            state.prepared.insert(browser, prepared);
            state.extension_update_error = None;
        }
        Ok(None) => return Err("Could not prepare the extension.".into()),
        Err(error) => {
            state.prepared.remove(&browser);
            return Err(error);
        }
    }
    Ok(path.to_string_lossy().into_owned())
}

struct Challenge {
    client_nonce: String,
    expires: Instant,
}

/// One-use challenges are scoped to one running listener. A restart discards
/// them, so an old encrypted request cannot be replayed after a restart.
struct SecureBridge {
    cipher: Aes128Gcm,
    challenges: HashMap<String, Challenge>,
}

fn random_hex<const N: usize>() -> Result<String, String> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| "Cannot secure the browser connection.")?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn decode_hex(value: &str, length: usize) -> Result<Vec<u8>, String> {
    if value.len() != length * 2 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("Invalid secure browser request.".into());
    }
    value
        .as_bytes()
        .chunks_exact(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).map_err(|_| "Invalid secure browser request.")?;
            u8::from_str_radix(text, 16).map_err(|_| "Invalid secure browser request.".into())
        })
        .collect()
}

fn lower_hex(value: &str, length: usize) -> Result<(), String> {
    if value.len() != length * 2
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err("Invalid secure browser request.".into());
    }
    Ok(())
}

fn bridge_aad(direction: &str, client: &str, challenge: &str, request_iv: Option<&str>) -> String {
    let mut value = format!("window-warp/bridge/v1/{direction}/{client}/{challenge}");
    if let Some(iv) = request_iv {
        value.push('/');
        value.push_str(iv);
    }
    value
}

impl SecureBridge {
    fn new(token: &str) -> Result<Self, String> {
        let key = decode_hex(token, 16)?;
        let cipher =
            Aes128Gcm::new_from_slice(&key).map_err(|_| "Cannot secure the browser connection.")?;
        Ok(Self {
            cipher,
            challenges: HashMap::new(),
        })
    }
    fn seal(&self, plaintext: &[u8], aad: &str) -> Result<(String, String), String> {
        let iv = random_hex::<12>()?;
        let nonce = decode_hex(&iv, 12)?;
        let ciphertext = self
            .cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "Cannot secure the browser connection.")?;
        Ok((iv, BASE64.encode(ciphertext)))
    }
    fn challenge(&mut self, client: &str, now: Instant) -> Result<serde_json::Value, String> {
        lower_hex(client, 32)?;
        self.challenges.retain(|_, entry| entry.expires > now);
        if self.challenges.len() >= MAX_CHALLENGES {
            return Err("Browser connection is busy. Try again.".into());
        }
        let mut id = random_hex::<16>()?;
        for _ in 0..3 {
            if !self.challenges.contains_key(&id) {
                break;
            }
            id = random_hex::<16>()?;
        }
        if self.challenges.contains_key(&id) {
            return Err("Cannot secure the browser connection.".into());
        }
        let aad = bridge_aad("proof", client, &id, None);
        let (iv, proof) = self.seal(PROOF_TEXT, &aad)?;
        self.challenges.insert(
            id.clone(),
            Challenge {
                client_nonce: client.to_string(),
                expires: now + CHALLENGE_LIFETIME,
            },
        );
        Ok(serde_json::json!({"challenge":id,"iv":iv,"proof":proof}))
    }
    fn open(
        &mut self,
        id: &str,
        iv: &str,
        ciphertext: &str,
        now: Instant,
    ) -> Result<(Vec<u8>, String), String> {
        lower_hex(id, 16)?;
        lower_hex(iv, 12)?;
        if ciphertext.len() > ((MAX_PLAINTEXT + 16 + 2) / 3) * 4 {
            return Err("Browser request is too large.".into());
        }
        let entry = self
            .challenges
            .get(id)
            .ok_or("The browser challenge expired. Try again.")?;
        if entry.expires <= now {
            self.challenges.remove(id);
            return Err("The browser challenge expired. Try again.".into());
        }
        let aad = bridge_aad("request", &entry.client_nonce, id, None);
        let response_aad = bridge_aad("response", &entry.client_nonce, id, Some(iv));
        let nonce = decode_hex(iv, 12)?;
        let bytes = BASE64
            .decode(ciphertext)
            .map_err(|_| "Invalid secure browser request.")?;
        let plaintext = self
            .cipher
            .decrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: &bytes,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                "Cannot verify the browser connection. Reconnect using the current pairing code."
            })?;
        self.challenges.remove(id);
        if plaintext.len() > MAX_PLAINTEXT {
            return Err("Browser request is too large.".into());
        }
        Ok((plaintext, response_aad))
    }
    fn process(
        &mut self,
        body: &[u8],
        now: Instant,
        handle: impl FnOnce(&[u8]) -> serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let wire: serde_json::Value =
            serde_json::from_slice(body).map_err(|_| "Invalid browser request.")?;
        let field = |name: &str| {
            wire.get(name)
                .and_then(serde_json::Value::as_str)
                .ok_or("Invalid secure browser request.")
        };
        match field("action")? {
            "challenge" => self.challenge(field("nonce")?, now),
            "secure" => {
                let (plaintext, aad) =
                    self.open(field("challenge")?, field("iv")?, field("ciphertext")?, now)?;
                let result = handle(&plaintext);
                let mut output = serde_json::to_vec(&result)
                    .map_err(|_| "Cannot encode the browser response.")?;
                if output.len() > MAX_PLAINTEXT {
                    output = br#"{"error":"The browser response is too large. Reduce the saved tabs and try again."}"#.to_vec();
                }
                let (iv, ciphertext) = self.seal(&output, &aad)?;
                Ok(serde_json::json!({"iv":iv,"ciphertext":ciphertext}))
            }
            _ => Err("Update the browser extension and Window Warp, then reconnect.".into()),
        }
    }
}

fn serve(mut stream: TcpStream, app: &AppHandle, secure: &mut SecureBridge, running: &AtomicBool) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let (origin, response) = match read_request(&mut stream) {
        Ok((origin, body)) => {
            let result = if running.load(Ordering::SeqCst) {
                secure.process(&body, Instant::now(), |plaintext| {
                    serde_json::from_slice::<Request>(plaintext)
                        .map_err(|_| "Invalid browser request.".to_string())
                        .and_then(|request| {
                            if !running.load(Ordering::SeqCst) {
                                return Err("The browser connection is off.".into());
                            }
                            handle(app, request, running)
                        })
                        .unwrap_or_else(|error| serde_json::json!({"error":error}))
                })
            } else {
                Err("The browser connection is off.".into())
            };
            (
                origin,
                result.unwrap_or_else(|error| serde_json::json!({"error":error})),
            )
        }
        Err(error) => (None, serde_json::json!({"error":error})),
    };
    let body = serde_json::to_vec(&response).unwrap_or_default();
    let cors = origin
        .map(|value| format!("Access-Control-Allow-Origin: {value}\r\n"))
        .unwrap_or_default();
    let header = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{cors}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&body);
}
fn read_request(stream: &mut TcpStream) -> Result<(Option<String>, Vec<u8>), String> {
    read_request_until(stream, Instant::now() + REQUEST_READ_LIMIT)
}

fn read_request_until(
    stream: &mut TcpStream,
    deadline: Instant,
) -> Result<(Option<String>, Vec<u8>), String> {
    fn read_part(
        stream: &mut TcpStream,
        buffer: &mut [u8],
        deadline: Instant,
    ) -> Result<usize, String> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("Browser request timed out.".into());
        }
        // The idle timeout alone resets with every byte; also bound the entire
        // request so a slow sender cannot hold the sole bridge worker forever.
        stream
            .set_read_timeout(Some(
                remaining
                    .min(REQUEST_IDLE_LIMIT)
                    .max(Duration::from_millis(1)),
            ))
            .map_err(|_| "Cannot configure the browser request timeout.")?;
        stream.read(buffer).map_err(|error| match error.kind() {
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => {
                "Browser request timed out.".into()
            }
            _ => "Cannot read browser request.".into(),
        })
    }
    let mut data = Vec::new();
    let mut buffer = [0u8; 4096];
    let end = loop {
        let count = read_part(stream, &mut buffer, deadline)?;
        if count == 0 {
            return Err("Incomplete browser request.".into());
        }
        data.extend_from_slice(&buffer[..count]);
        if let Some(index) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            break index + 4;
        }
        if data.len() > MAX_HEADER {
            return Err("Browser request headers are too large.".into());
        }
    };
    let header = std::str::from_utf8(&data[..end]).map_err(|_| "Invalid browser request.")?;
    if end > MAX_HEADER {
        return Err("Browser request headers are too large.".into());
    }
    if !header.starts_with("POST /bridge HTTP/1.") {
        return Err("Unsupported browser request.".into());
    }
    let mut length = None;
    let mut origin = None;
    for line in header.lines().skip(1) {
        if let Some((key, value)) = line.split_once(':') {
            let value = value.trim();
            if key.eq_ignore_ascii_case("content-length") {
                if length.is_some() {
                    return Err("Invalid browser request length.".into());
                }
                length = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| "Invalid browser request length.")?,
                );
            }
            if key.eq_ignore_ascii_case("origin") {
                let allowed = value
                    .strip_prefix("chrome-extension://")
                    .or_else(|| value.strip_prefix("moz-extension://"));
                if !allowed.is_some_and(|id| {
                    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                }) {
                    return Err("Browser connection origin is not an extension.".into());
                }
                origin = Some(value.to_string());
            }
        }
    }
    if origin.is_none() {
        return Err("Browser connection origin is missing.".into());
    }
    let length = length.ok_or("Browser request length is missing.")?;
    if length > MAX_REQUEST {
        return Err("Browser request is too large.".into());
    }
    while data.len() - end < length {
        let count = read_part(stream, &mut buffer, deadline)?;
        if count == 0 {
            return Err("Incomplete browser request.".into());
        }
        data.extend_from_slice(&buffer[..count]);
    }
    Ok((origin, data[end..end + length].to_vec()))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CaptureCandidate {
    id: String,
    pid: u32,
    revision: String,
    app_id: String,
    path: String,
    rect: crate::geometry::Rect,
    monitor: usize,
    monitor_name: String,
}

fn capture_window_revision(
    window: &crate::workspaces::WindowInfo,
    extension_window: i64,
    session: &str,
) -> Result<String, String> {
    revision(&(
        &window.id,
        window.pid,
        &window.app_id,
        &window.class_name,
        &window.path,
        &window.desktop_id,
        &window.rect,
        window.monitor,
        &window.monitor_name,
        extension_window,
        session,
    ))
}

// Choices with identical visible descriptions cannot be reviewed reliably.
// Ask the user to move one of them before capturing rather than guessing.
fn same_capture_appearance(
    a: &crate::workspaces::WindowInfo,
    b: &crate::workspaces::WindowInfo,
) -> bool {
    a.pid == b.pid
        && a.app_id == b.app_id
        && a.path == b.path
        && a.rect == b.rect
        && a.monitor == b.monitor
        && a.monitor_name == b.monitor_name
}

fn capture_candidates(
    windows: &[crate::workspaces::WindowInfo],
    request: &Request,
) -> Result<Vec<CaptureCandidate>, String> {
    let extension_window = request.window_id.ok_or("Choose a browser window first.")?;
    if request.session_id.is_empty()
        || !request
            .windows
            .iter()
            .any(|window| window.id == extension_window)
    {
        return Err("Choose an open browser window and try again.".into());
    }
    windows
        .iter()
        .filter(|window| {
            !window.minimized
                && window.pid != 0
                && !window.id.is_empty()
                && is_browser_window(window, request.browser)
                && windows
                    .iter()
                    .filter(|other| {
                        !other.minimized
                            && is_browser_window(other, request.browser)
                            && same_capture_appearance(window, other)
                    })
                    .count()
                    == 1
        })
        .map(|window| {
            Ok(CaptureCandidate {
                id: window.id.clone(),
                pid: window.pid,
                revision: capture_window_revision(window, extension_window, &request.session_id)?,
                app_id: window.app_id.clone(),
                path: window.path.clone(),
                rect: window.rect,
                monitor: window.monitor,
                monitor_name: window.monitor_name.clone(),
            })
        })
        .collect()
}

fn reviewed_capture_window<'a>(
    windows: &'a [crate::workspaces::WindowInfo],
    request: &Request,
    extension: &ExtensionWindow,
) -> Result<&'a crate::workspaces::WindowInfo, String> {
    let selection = request
        .native_window
        .as_ref()
        .ok_or("Update or reload the Window Warp browser extension, then choose the desktop browser window before saving these tabs.")?;
    if selection.id.is_empty() || selection.pid == 0 || selection.revision.is_empty() {
        return Err("Choose the desktop browser window before saving these tabs.".into());
    }
    let matches: Vec<_> = windows
        .iter()
        .filter(|window| window.id == selection.id && window.pid == selection.pid)
        .collect();
    let [window] = matches.as_slice() else {
        return Err("That desktop browser window changed. Choose it again.".into());
    };
    if window.minimized
        || !is_browser_window(window, request.browser)
        || windows
            .iter()
            .filter(|other| {
                !other.minimized
                    && is_browser_window(other, request.browser)
                    && same_capture_appearance(window, other)
            })
            .count()
            != 1
        || capture_window_revision(window, extension.id, &request.session_id)? != selection.revision
        || !title_matches(&window.title, &extension.title)
    {
        return Err("That desktop browser window changed. Choose it again.".into());
    }
    Ok(window)
}

pub(crate) fn configure_captured_browser_launch(item: &mut WorkspaceItem) -> Result<(), String> {
    let path = std::path::Path::new(&item.window.path);
    let resolved = path.canonicalize().map_err(|_| "Window Warp cannot find this browser's executable. Use Open here in the extension, or configure the browser in Window Warp.")?;
    if !path.is_absolute() || !resolved.is_file() {
        return Err("Window Warp cannot find this browser's executable. Use Open here in the extension, or configure the browser in Window Warp.".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let executable = std::fs::metadata(&resolved)
            .map_err(|e| e.to_string())?
            .permissions()
            .mode()
            & 0o111
            != 0;
        let launcher = resolved
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        #[cfg(target_os = "linux")]
        let sandboxed_process = {
            let proc_root = std::path::PathBuf::from(format!("/proc/{}", item.window.pid));
            proc_root.join("root/.flatpak-info").exists()
                || std::fs::read_to_string(proc_root.join("cgroup"))
                    .is_ok_and(|groups| groups.lines().any(|line| line.contains("/snap.")))
        };
        #[cfg(not(target_os = "linux"))]
        let sandboxed_process = false;
        if !executable
            || resolved.starts_with("/app")
            || resolved.starts_with("/snap")
            || resolved.starts_with("/var/lib/snapd/snap")
            || resolved.starts_with("/var/lib/flatpak")
            || resolved
                .components()
                .any(|component| component.as_os_str() == "flatpak")
            || sandboxed_process
            || matches!(launcher, "flatpak" | "snap")
        {
            return Err("This browser uses a sandboxed launcher that Window Warp cannot restore with its tabs yet. Use Open here in the extension.".into());
        }
    }
    item.launch.kind = crate::workspaces::LaunchKind::Executable;
    item.launch.program = item.window.path.clone();
    item.launch.args.clear();
    Ok(())
}

fn capture_extension_window(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
) -> Result<(crate::workspaces::Workspace, (String, u32), Option<String>), String> {
    let name = request.name.trim();
    if name.is_empty() || name.len() > 240 {
        return Err("Give the saved browser a name (up to 240 characters).".into());
    }
    let extension = selected_extension_window(request)?;
    let snapshot = Snapshot {
        client_id: client_id.to_string(),
        session_id: request.session_id.clone(),
        browser: request.browser,
        profile_path: request.profile_path.clone(),
        profile_name: request.profile_name.clone(),
        windows: request.windows.clone(),
        updated: Instant::now(),
    };
    let windows = crate::platform::snapshot(app)?;
    let native = reviewed_capture_window(&windows, request, extension)?;
    let mut profile = crate::workspaces::capture(vec![native.clone()], name.to_string());
    let mut item = profile
        .items
        .pop()
        .ok_or("That browser window is no longer available.")?;
    let original_note = item.capture_note.clone();
    let launch_warning = configure_captured_browser_launch(&mut item).err().map(|_| {
        // Save the tabs for extension open-here, but never try to execute an
        // unverified sandbox or missing binary from a native workspace.
        item.launch.kind = crate::workspaces::LaunchKind::DesktopEntry;
        "Tabs were saved. Open them here in the extension; desktop restore needs a supported browser executable configured in Window Warp.".to_string()
    });
    if !capture_firefox_profile_is_safe(&snapshot, item.window.pid, |pid, selected| {
        crate::firefox::tracked_profile_path(pid)
            .is_some_and(|path| crate::firefox::same_tracked_profile(&path, selected) == Some(true))
    }) {
        return Err("Choose this Firefox profile in extension Settings. If it is already selected, Window Warp could not verify the profile for this window.".into());
    }
    if snapshot.browser == BrowserKind::Firefox {
        let browser = browser_from(request, extension, None);
        browser.validate()?;
        item.browser = Some(browser);
        item.capture_note.clear();
    } else if !assign_browser(&mut item, &snapshot, extension, false) {
        return Err(
            "Could not save these browser tabs. Check the selected browser profile and try again."
                .into(),
        );
    }
    if item.capture_note.is_empty() {
        item.capture_note = original_note;
    }
    if let Some(warning) = &launch_warning {
        if !item.capture_note.is_empty() {
            item.capture_note.push(' ');
        }
        item.capture_note.push_str(warning);
    }
    // Profile/process inspection can take time. Confirm the exact window the
    // user reviewed still exists with the same identity before saving it.
    reviewed_capture_window(&crate::platform::snapshot(app)?, request, extension)?;
    let target = (item.window.id.clone(), item.window.pid);
    profile.items = vec![item];
    Ok((profile, target, launch_warning))
}

fn capture_firefox_profile_is_safe<F>(snapshot: &Snapshot, pid: u32, verified: F) -> bool
where
    F: FnOnce(u32, &str) -> bool,
{
    if snapshot.browser != BrowserKind::Firefox {
        return true;
    }
    !snapshot.profile_path.is_empty() && verified(pid, &snapshot.profile_path)
}

fn save_browser_from_extension(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
) -> Result<serde_json::Value, String> {
    if app
        .state::<crate::Runtime>()
        .restoring
        .load(Ordering::SeqCst)
    {
        return Err("Wait for the workspace to finish opening, then save again.".into());
    }
    let (mut profile, target, launch_warning) = capture_extension_window(app, request, client_id)?;
    let window_id = request
        .window_id
        .ok_or("Choose a browser window to save.")?;
    // A standalone restore should open its own window rather than take over a
    // browser that already belongs to another workspace.
    profile.items[0].launch.new_window = true;
    let runtime = app.state::<crate::Runtime>();
    let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then save again.".into());
    }
    let mut saved_browsers = crate::workspaces::load_saved_browsers(app)?;
    let replace_index = if request.saved_browser_id.is_empty() {
        None
    } else {
        Some(
            saved_browsers
                .profiles
                .iter()
                .position(|p| p.id == request.saved_browser_id)
                .ok_or("That saved browser no longer exists. Choose another one.")?,
        )
    };
    if let Some(index) = replace_index {
        check_revision(&saved_browsers.profiles[index], &request.expected_revision)?;
        profile.id = saved_browsers.profiles[index].id.clone();
    }
    let workspaces = crate::workspaces::load(app)?;
    let bridge = app.state::<Bridge>();
    let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
    let existing = state
        .config
        .browser_bindings
        .iter()
        .find(|binding| {
            binding.client_id == client_id
                && binding.session_id == request.session_id
                && binding.window_id == window_id
        })
        .and_then(|binding| {
            workspaces
                .profiles
                .iter()
                .chain(saved_browsers.profiles.iter())
                .find(|p| p.id == binding.destination_id)
                .map(|p| (p.id.clone(), p.name.clone()))
        });
    let mut destination = existing.clone();
    let link_config = if request.make_current != Some(false)
        && !(request.make_current != Some(true)
            && existing.as_ref().is_some_and(|owner| owner.0 != profile.id))
    {
        let mut config = state.config.clone();
        remember_opened(
            &mut config,
            Active {
                id: profile.id.clone(),
                targets: vec![Some(target)],
                saved: vec![saved_window_key(&profile.items[0])],
            },
        );
        if request.session_id.is_empty() {
            return Err("Reload the browser extension before linking this window.".into());
        }
        remember_browser_binding(
            &mut config,
            BrowserBinding {
                client_id: client_id.into(),
                session_id: request.session_id.clone(),
                window_id,
                destination_id: profile.id.clone(),
                saved: saved_window_key(&profile.items[0]),
            },
        );
        Some(config)
    } else {
        None
    };
    let profile_id = profile.id.clone();
    let profile_name = profile.name.clone();
    if let Some(index) = replace_index {
        saved_browsers.profiles[index] = profile;
    } else {
        saved_browsers.profiles.push(profile);
    }
    crate::workspaces::save_saved_browsers(app, &saved_browsers)?;
    if replace_index.is_some() {
        for destinations in state.live_destinations.values_mut() {
            destinations.retain(|_, (id, _)| id != &profile_id);
        }
        if destination
            .as_ref()
            .is_some_and(|owner| owner.0 == profile_id)
        {
            destination = Some((profile_id.clone(), profile_name.clone()));
        }
    }
    let mut warning = launch_warning;
    if let Some(config) = link_config {
        if write_config(app, &config).is_ok() {
            commit_opened_config(&mut state, config);
            destination = Some((profile_id, profile_name));
        } else {
            let link_warning = "Saved the browser, but could not link it as the current sync destination. Choose it again from the destination menu.";
            warning = Some(warning.map_or_else(
                || link_warning.to_string(),
                |previous| format!("{previous} {link_warning}"),
            ));
        }
    }
    if let Some(destination) = &destination {
        state
            .live_destinations
            .entry(client_id.to_string())
            .or_default()
            .insert(window_id, destination.clone());
    } else if let Some(destinations) = state.live_destinations.get_mut(client_id) {
        destinations.remove(&window_id);
    }
    drop(state);
    let _ = app.emit("warp-saved-browsers-updated", ());
    Ok(
        serde_json::json!({"saved":true,"destination":destination.map(|value| value.1),"warning":warning}),
    )
}

fn revision<T: Serialize>(value: &T) -> Result<String, String> {
    use std::hash::{Hash, Hasher};
    let bytes = serde_json::to_vec(value).map_err(|error| error.to_string())?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hash);
    Ok(format!("{:016x}", hash.finish()))
}

fn destination_revision(config: &Config, id: &str) -> Result<Option<String>, String> {
    let opened = config.opened.get(id);
    let bindings: Vec<_> = config
        .browser_bindings
        .iter()
        .filter(|binding| binding.destination_id == id)
        .collect();
    if opened.is_none() && bindings.is_empty() {
        return Ok(None);
    }
    revision(&(opened, bindings)).map(Some)
}

fn check_revision<T: Serialize>(value: &T, expected: &str) -> Result<(), String> {
    if !expected.is_empty() && revision(value)? != expected {
        return Err("The saved tabs changed. Reopen the chooser and review them again.".into());
    }
    Ok(())
}

fn require_revision<T: Serialize>(value: &T, expected: &str) -> Result<(), String> {
    if expected.is_empty() {
        return Err("Reopen the chooser to review the latest saved tabs.".into());
    }
    check_revision(value, expected)
}

fn extension_profile_index(
    store: &crate::workspaces::WorkspaceStore,
    id: &str,
    browser: Option<BrowserKind>,
) -> Result<usize, String> {
    let index = store
        .profiles
        .iter()
        .position(|profile| profile.id == id)
        .ok_or("That item no longer exists. Refresh the list and try again.")?;
    if let Some(kind) = browser {
        let profile = &store.profiles[index];
        if !matches!(profile.items.as_slice(), [item] if item.browser.as_ref().is_some_and(|saved| saved.kind == kind))
        {
            return Err("Choose a saved browser for this extension.".into());
        }
    }
    Ok(index)
}

fn delete_reviewed_extension_profile(
    store: &mut crate::workspaces::WorkspaceStore,
    id: &str,
    expected: &str,
    browser: Option<BrowserKind>,
) -> Result<(), String> {
    let index = extension_profile_index(store, id, browser)?;
    if expected.is_empty() || revision(&store.profiles[index])? != expected {
        return Err("This item changed. Cancel and review it again before deleting.".into());
    }
    store.profiles.remove(index);
    Ok(())
}

fn forget_deleted_destination(config: &mut Config, id: &str) -> bool {
    let before = (
        config.active.len(),
        config.opened.len(),
        config.browser_bindings.len(),
    );
    config.active.retain(|_, active| active.id != id);
    config.opened.remove(id);
    config
        .browser_bindings
        .retain(|binding| binding.destination_id != id);
    before
        != (
            config.active.len(),
            config.opened.len(),
            config.browser_bindings.len(),
        )
}

fn save_workspace_from_extension(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
) -> Result<serde_json::Value, String> {
    if app
        .state::<crate::Runtime>()
        .restoring
        .load(Ordering::SeqCst)
    {
        return Err("Wait for the workspace to finish opening, then save again.".into());
    }
    let (profile, target, launch_warning) = capture_extension_window(app, request, client_id)?;
    if launch_warning.is_some() {
        return Err("This browser cannot yet be restored as a workspace. Choose New saved browser instead; you can open those tabs in the extension.".into());
    }
    let runtime = app.state::<crate::Runtime>();
    let _guard = runtime
        .workspace_io
        .lock()
        .map_err(|error| error.to_string())?;
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then save again.".into());
    }
    let mut store = crate::workspaces::load(app)?;
    store.profiles.push(profile.clone());
    crate::workspaces::save(app, &store)?;
    let bridge = app.state::<Bridge>();
    let linked = if request.make_current == Some(true) {
        (|| -> Result<(), String> {
            let mut state = bridge.state.lock().map_err(|error| error.to_string())?;
            let mut config = state.config.clone();
            remember_opened(
                &mut config,
                Active {
                    id: profile.id.clone(),
                    targets: vec![Some(target)],
                    saved: vec![saved_window_key(&profile.items[0])],
                },
            );
            let window_id = request.window_id.ok_or("Choose a browser window first.")?;
            if request.session_id.is_empty() {
                return Err("Reload the browser extension before linking this window.".into());
            }
            remember_browser_binding(
                &mut config,
                BrowserBinding {
                    client_id: client_id.into(),
                    session_id: request.session_id.clone(),
                    window_id,
                    destination_id: profile.id.clone(),
                    saved: saved_window_key(&profile.items[0]),
                },
            );
            write_config(app, &config)?;
            commit_opened_config(&mut state, config);
            if let Some(window_id) = request.window_id {
                state
                    .live_destinations
                    .entry(client_id.to_string())
                    .or_default()
                    .insert(window_id, (profile.id.clone(), profile.name.clone()));
            }
            Ok(())
        })()
    } else if request.make_current.is_none() {
        bridge.link_new_captures(app, std::slice::from_ref(&profile))
    } else {
        Ok(())
    };
    let _ = app.emit("warp-browser-updated", profile.id.clone());
    let link_warning = linked.err().map(|_| "Workspace saved, but its browser could not be linked. Choose its current sync destination in the extension.");
    let warning = match (launch_warning, link_warning) {
        (Some(a), Some(b)) => Some(format!("{a} {b}")),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b.to_string()),
        (None, None) => None,
    };
    Ok(serde_json::json!({"saved":true,"name":profile.name,"warning":warning}))
}

fn selected_extension_window(request: &Request) -> Result<&ExtensionWindow, String> {
    let id = request.window_id.ok_or("Choose a browser window first.")?;
    request
        .windows
        .iter()
        .find(|window| window.id == id && !window.tabs.is_empty())
        .ok_or_else(|| "That browser window is no longer available. Choose it again.".into())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SyncSuggestion {
    target: String,
    item_index: Option<usize>,
    label: String,
    overlap: usize,
}

// Suggestions are shown for review, never written automatically. Require at
// least two distinct web URLs so common new-tab pages do not imply ownership.
fn sync_suggestions(
    workspaces: &[crate::workspaces::Workspace],
    saved_browsers: &[crate::workspaces::Workspace],
    kind: BrowserKind,
    profile_path: &str,
    window: &ExtensionWindow,
) -> Vec<SyncSuggestion> {
    let current: HashSet<_> = window
        .tabs
        .iter()
        .map(|tab| tab.url.as_str())
        .filter(|url| url.starts_with("https://") || url.starts_with("http://"))
        .collect();
    let mut suggestions = Vec::new();
    for (profiles, saved) in [(workspaces, false), (saved_browsers, true)] {
        for profile in profiles {
            for (index, item) in profile.items.iter().enumerate() {
                let Some(browser) = item.browser.as_ref().filter(|browser| browser.kind == kind)
                else {
                    continue;
                };
                if !profile_path.is_empty()
                    && !browser.profile_path.is_empty()
                    && !same_path(profile_path, &browser.profile_path)
                {
                    continue;
                }
                let overlap = browser
                    .tabs
                    .iter()
                    .map(|tab| tab.url.as_str())
                    .filter(|url| current.contains(url))
                    .collect::<HashSet<_>>()
                    .len();
                if overlap < 2 {
                    continue;
                }
                suggestions.push(SyncSuggestion {
                    target: format!(
                        "{}:{}",
                        if saved { "saved" } else { "workspace" },
                        profile.id
                    ),
                    item_index: (!saved).then_some(index),
                    label: if saved {
                        profile.name.clone()
                    } else {
                        format!("{} / {}", profile.name, browser_item_label(profile, index))
                    },
                    overlap,
                });
            }
        }
    }
    suggestions.sort_by(|a, b| {
        b.overlap
            .cmp(&a.overlap)
            .then_with(|| a.label.cmp(&b.label))
    });
    suggestions
}

const UNCONFIGURED_TARGET_BROWSER: &str = "Open this workspace in Window Warp, enable browser tab restore and choose its profile (or browser default), then save it before syncing.";

fn target_browser_kind_matches(item: &WorkspaceItem, kind: BrowserKind) -> bool {
    is_browser_kind(item, kind)
        && item
            .browser
            .as_ref()
            .is_none_or(|browser| browser.kind == kind)
}

fn replace_target_tabs(
    item: &mut WorkspaceItem,
    request: &Request,
    window: &ExtensionWindow,
) -> Result<(), String> {
    if !target_browser_kind_matches(item, request.browser) {
        return Err("Choose a matching browser window.".into());
    }
    require_revision(&*item, &request.expected_revision)?;
    let mut browser = item.browser.clone().ok_or(UNCONFIGURED_TARGET_BROWSER)?;
    browser.tabs = window.tabs.clone();
    browser.active_tab = window.active_tab;
    browser.validate()?;
    item.browser = Some(browser);
    crate::workspaces::clear_browser_capture_note(item);
    Ok(())
}

fn replace_tabs_elsewhere(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
) -> Result<serde_json::Value, String> {
    let window = selected_extension_window(request)?;
    let runtime = app.state::<crate::Runtime>();
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then sync again.".into());
    }
    let _guard = runtime
        .workspace_io
        .lock()
        .map_err(|error| error.to_string())?;
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then sync again.".into());
    }
    let standalone = !request.saved_browser_id.is_empty();
    let mut store = if standalone {
        crate::workspaces::load_saved_browsers(app)?
    } else {
        crate::workspaces::load(app)?
    };
    let id = if standalone {
        &request.saved_browser_id
    } else {
        &request.workspace_id
    };
    let profile = store
        .profiles
        .iter_mut()
        .find(|profile| &profile.id == id)
        .ok_or("That saved destination no longer exists. Choose it again.")?;
    let name = profile.name.clone();
    let index = if standalone {
        0
    } else {
        request
            .item_index
            .ok_or("Choose a browser window in the workspace.")?
    };
    let item = profile
        .items
        .get_mut(index)
        .ok_or("The workspace changed. Choose its browser window again.")?;
    replace_target_tabs(item, request, window)?;
    let item_revision = revision(item)?;
    if standalone {
        crate::workspaces::save_saved_browsers(app, &store)?;
        let _ = app.emit("warp-saved-browsers-updated", ());
    } else {
        crate::workspaces::save(app, &store)?;
        let _ = app.emit("warp-browser-updated", id.to_string());
    }
    let bridge = app.state::<Bridge>();
    let state = bridge.state.lock().map_err(|error| error.to_string())?;
    let live_elsewhere = has_other_live_destination(&state, id, client_id, request.window_id);
    let warning = live_elsewhere.then_some(
        "Another browser has live updates for this destination and may change its tabs again.",
    );
    Ok(
        serde_json::json!({"updated":1,"destination":name,"itemRevision":item_revision,"warning":warning}),
    )
}

fn has_other_live_destination(
    state: &State,
    id: &str,
    client_id: &str,
    window_id: Option<i64>,
) -> bool {
    state
        .config
        .browser_bindings
        .iter()
        .any(|binding| is_other_live_binding(state, binding, id, client_id, window_id))
}

fn has_other_live_item(
    state: &State,
    id: &str,
    saved: &(String, u32, String, String),
    client_id: &str,
    window_id: i64,
    kind: Option<BrowserKind>,
) -> bool {
    state.config.browser_bindings.iter().any(|binding| {
        &binding.saved == saved
            && !kind.is_some_and(|kind| {
                state.connections.iter().any(|connection| {
                    connection.client_id == binding.client_id
                        && connection.session_id == binding.session_id
                        && connection.updated.elapsed() < SNAPSHOT_LIFETIME
                        && connection.browser != kind
                })
            })
            && is_other_live_binding(state, binding, id, client_id, Some(window_id))
    })
}

fn is_other_live_binding(
    state: &State,
    binding: &BrowserBinding,
    id: &str,
    client_id: &str,
    window_id: Option<i64>,
) -> bool {
    binding.destination_id == id
        && !(binding.client_id == client_id && Some(binding.window_id) == window_id)
        && client_live(state, &binding.client_id)
        && (binding.client_id == client_id
            || state.connections.iter().any(|connection| {
                connection.client_id == binding.client_id
                    && connection.session_id == binding.session_id
                    && connection.updated.elapsed() < SNAPSHOT_LIFETIME
            }))
}

fn link_current_from_extension(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
) -> Result<serde_json::Value, String> {
    let window_id = request.window_id.ok_or("Choose a browser window first.")?;
    if request.session_id.is_empty() || !request.windows.iter().any(|window| window.id == window_id)
    {
        return Err("Reload the extension and choose the browser window again.".into());
    }
    let runtime = app.state::<crate::Runtime>();
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then choose a destination.".into());
    }
    let _guard = runtime
        .workspace_io
        .lock()
        .map_err(|error| error.to_string())?;
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then choose a destination.".into());
    }
    let standalone = !request.saved_browser_id.is_empty();
    let store = if standalone {
        crate::workspaces::load_saved_browsers(app)?
    } else {
        crate::workspaces::load(app)?
    };
    let id = if standalone {
        &request.saved_browser_id
    } else {
        &request.workspace_id
    };
    let profile = store
        .profiles
        .iter()
        .find(|profile| &profile.id == id)
        .ok_or("That saved destination no longer exists. Choose it again.")?;
    let index = if standalone {
        0
    } else {
        request
            .item_index
            .ok_or("Choose a browser window in the workspace.")?
    };
    let item = profile
        .items
        .get(index)
        .ok_or("The workspace changed. Choose its browser window again.")?;
    let display_name = browser_destination_name(profile, index, standalone);
    require_revision(item, &request.expected_revision)?;
    if !target_browser_kind_matches(item, request.browser) {
        return Err("Choose a matching browser window.".into());
    }
    if item.browser.is_none() {
        return Err(UNCONFIGURED_TARGET_BROWSER.into());
    }
    let saved = saved_window_key(item);
    if profile
        .items
        .iter()
        .filter(|other| saved_window_key(other) == saved)
        .count()
        != 1
    {
        return Err("This workspace contains indistinguishable browser copies. Use a one-time sync for the chosen window.".into());
    }
    let bridge = app.state::<Bridge>();
    let mut state = bridge.state.lock().map_err(|error| error.to_string())?;
    let mut config = state.config.clone();
    remember_browser_binding(
        &mut config,
        BrowserBinding {
            client_id: client_id.to_string(),
            session_id: request.session_id.clone(),
            window_id,
            destination_id: profile.id.clone(),
            saved,
        },
    );
    write_config(app, &config)?;
    commit_opened_config(&mut state, config);
    state
        .live_destinations
        .entry(client_id.to_string())
        .or_default()
        .insert(window_id, (profile.id.clone(), display_name.clone()));
    let destination_id = destination_revision(&state.config, &profile.id)?;
    Ok(serde_json::json!({"linked":true,"destination":display_name,"destinationId":destination_id}))
}

fn restore_warnings(results: &[RestoreResult]) -> Option<String> {
    let mut seen = HashSet::new();
    let warnings: Vec<_> = results
        .iter()
        .filter_map(|result| result.warning.as_deref())
        .filter(|warning| seen.insert(*warning))
        .collect();
    (!warnings.is_empty()).then(|| warnings.join(" "))
}

fn open_from_extension(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
) -> Result<serde_json::Value, String> {
    let saved_browser = request.action == "open-saved-browser";
    let id = if saved_browser {
        &request.saved_browser_id
    } else {
        &request.workspace_id
    };
    let store = if saved_browser {
        crate::workspaces::load_saved_browsers(app)?
    } else {
        crate::workspaces::load(app)?
    };
    let profile = store
        .profiles
        .iter()
        .find(|profile| &profile.id == id)
        .ok_or("That saved destination no longer exists.")?;
    if saved_browser && profile.items.len() != 1 {
        return Err("That saved browser cannot be opened.".into());
    }
    let operation = uuid::Uuid::new_v4().simple().to_string();
    {
        let bridge = app.state::<Bridge>();
        let mut state = bridge.state.lock().map_err(|error| error.to_string())?;
        state
            .extension_operations
            .start(client_id, operation.clone(), Instant::now())?;
    }
    let app = app.clone();
    let id = id.clone();
    let client = client_id.to_string();
    let operation_for_thread = operation.clone();
    std::thread::spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            tauri::async_runtime::block_on(crate::restore_destination(
                app.clone(),
                id,
                saved_browser,
                saved_browser,
            ))
        }));
        let result = match result {
            Ok(Ok(results)) => {
                let opened = results.iter().filter(|result| result.restored).count();
                let failed = results.iter().filter(|result| !result.restored).count();
                if opened == 0 {
                    let error = results
                        .iter()
                        .find_map(|result| result.error.clone())
                        .unwrap_or_else(|| {
                            "Nothing was opened. Check the saved destination in Window Warp.".into()
                        });
                    let warning = restore_warnings(&results);
                    serde_json::json!({"done":true,"error":if let Some(warning) = warning { format!("{error} {warning}") } else { error }})
                } else {
                    let warning = restore_warnings(&results);
                    serde_json::json!({"done":true,"opened":opened,"failed":failed,"warning":warning})
                }
            }
            Ok(Err(error)) => serde_json::json!({"done":true,"error":error}),
            Err(_) => {
                serde_json::json!({"done":true,"error":"Opening stopped unexpectedly. Check Window Warp and try again."})
            }
        };
        if let Ok(mut state) = app.state::<Bridge>().state.lock() {
            state.extension_operations.finish(
                &client,
                &operation_for_thread,
                result,
                Instant::now(),
            );
        }
    });
    Ok(serde_json::json!({"operationId":operation}))
}

fn handle(
    app: &AppHandle,
    request: Request,
    running: &AtomicBool,
) -> Result<serde_json::Value, String> {
    if ![
        "poll",
        "status",
        "snapshot",
        "update",
        "disconnect",
        "set-live",
        "capture-candidates",
        "save-browser",
        "save-workspace",
        "sync-current",
        "suggest-sync",
        "update-elsewhere",
        "link-current",
        "forget-window",
        "get-saved-tabs",
        "get-workspace-items",
        "rename-saved-browser",
        "edit-saved-browser",
        "edit-workspace",
        "delete-saved-browser",
        "delete-workspace",
        "open-saved-browser",
        "open-workspace",
        "operation-status",
        "create-workspace",
        "open-workspaces",
        "focus-result",
    ]
    .contains(&request.action.as_str())
    {
        return Err("Unsupported browser action.".into());
    }
    if request.profile_path.len() > 32768
        || request.profile_name.len() > 1000
        || request.session_id.len() > 128
        || request.windows.len() > 100
        || request.expected_revision.len() > 100
        || request.operation_id.len() > 100
        || request
            .native_window
            .as_ref()
            .is_some_and(|window| window.id.len() > 100 || window.revision.len() > 100)
        || request
            .expected_destination_id
            .as_ref()
            .is_some_and(|id| id.len() > 200)
    {
        return Err("Browser snapshot is too large.".into());
    }
    let bridge = app.state::<Bridge>();
    let base_client_id = if request.client_id.is_empty() {
        format!("{:?}:{}", request.browser, request.profile_path)
    } else {
        request.client_id.clone()
    };
    let client_id = scoped_client_id(&base_client_id, &request.session_id);
    if client_id.len() > 200 {
        return Err("Invalid browser connection identity.".into());
    }
    {
        let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
        if !running.load(Ordering::SeqCst) {
            return Err("The browser connection is off.".into());
        }
        state
            .connections
            .retain(|old| old.client_id != client_id && old.updated.elapsed() < SNAPSHOT_LIFETIME);
        if request.action == "disconnect" {
            state.snapshots.retain(|old| old.client_id != client_id);
            state.awaiting.remove(&client_id);
            if let Some(commands) = state.focus_pending.remove(&client_id) {
                for command in commands {
                    state.focus_results.insert(command.id, false);
                }
            }
            state.config.live_clients.insert(client_id.clone(), false);
            state
                .config
                .browser_bindings
                .retain(|binding| binding.client_id != client_id);
            state.ownership_generation = state.ownership_generation.wrapping_add(1);
            state.live_destinations.remove(&client_id);
            state.extension_operations.remove_client(&client_id);
            write_config(app, &state.config)?;
            return Ok(serde_json::json!({"disconnected":true}));
        }
        state.connections.push(Connection {
            client_id: client_id.clone(),
            session_id: request.session_id.clone(),
            browser: request.browser,
            updated: Instant::now(),
            supports_focus: request.supports_focus,
        });
        if request.action == "forget-window" {
            let window_id = request.window_id.ok_or("Choose a browser window first.")?;
            if request.session_id.is_empty() {
                return Err("Reload the browser extension and try again.".into());
            }
            let mut config = state.config.clone();
            config.browser_bindings.retain(|binding| {
                !(binding.client_id == client_id
                    && binding.session_id == request.session_id
                    && binding.window_id == window_id)
            });
            write_config(app, &config)?;
            state.config = config;
            state.ownership_generation = state.ownership_generation.wrapping_add(1);
            if let Some(destinations) = state.live_destinations.get_mut(&client_id) {
                destinations.remove(&window_id);
            }
            return Ok(serde_json::json!({"forgotten":true}));
        }
        if request.action == "focus-result" {
            record_focus_result(
                &mut state,
                &client_id,
                &request.request_id,
                request.name == "ok",
            )?;
            return Ok(serde_json::json!({"received":true}));
        }
        if request.action == "set-live" {
            state
                .config
                .live_clients
                .insert(client_id.clone(), request.live);
            if !request.session_id.is_empty() {
                state
                    .config
                    .live_clients
                    .insert(base_client_id.clone(), request.live);
            }
            if !request.live {
                state.snapshots.retain(|old| old.client_id != client_id);
            }
            write_config(app, &state.config)?;
            return Ok(serde_json::json!({"live":request.live}));
        }
        if request.action == "poll" {
            let request_id = pending_snapshot_for_poll(
                &mut state,
                &client_id,
                request.supports_targeted_snapshot,
            );
            let request_window = if request_id.is_empty() {
                None
            } else {
                state.request_window
            };
            let focus = state
                .focus_pending
                .get(&client_id)
                .cloned()
                .unwrap_or_default();
            return Ok(
                serde_json::json!({"live":client_live(&state, &client_id),"sessionKnown":state.config.live_clients.contains_key(&client_id),"previousClientKnown":state.config.live_clients.contains_key(&base_client_id),"requestId":request_id,"requestWindowId":request_window,"extensionVersion":update_version(&state, &request),"focusCommands":focus}),
            );
        }
        if request.action == "operation-status" {
            return state
                .extension_operations
                .status(&client_id, &request.operation_id);
        }
    }
    if request.action == "capture-candidates" {
        let candidates = capture_candidates(&crate::platform::snapshot(app)?, &request)?;
        return Ok(serde_json::json!({"candidates":candidates}));
    }
    if request.action == "create-workspace" {
        crate::app_actions::dispatch(app, "update-workspace");
        return Ok(serde_json::json!({"opened":true}));
    }
    if request.action == "open-workspaces" {
        crate::app_actions::show_workspaces(app)?;
        return Ok(serde_json::json!({"opened":true}));
    }
    if request.action == "open-workspace" || request.action == "open-saved-browser" {
        return open_from_extension(app, &request, &client_id);
    }
    if [
        "edit-saved-browser",
        "edit-workspace",
        "delete-saved-browser",
        "delete-workspace",
    ]
    .contains(&request.action.as_str())
    {
        let saved_browser = request.action.ends_with("saved-browser");
        let deleting = request.action.starts_with("delete-");
        let id = if saved_browser {
            &request.saved_browser_id
        } else {
            &request.workspace_id
        };
        let runtime = app.state::<crate::Runtime>();
        let guard = runtime
            .workspace_io
            .lock()
            .map_err(|error| error.to_string())?;
        if deleting && runtime.restoring.load(Ordering::SeqCst) {
            return Err("Wait for the workspace to finish opening, then try again.".into());
        }
        let mut store = if saved_browser {
            crate::workspaces::load_saved_browsers(app)?
        } else {
            crate::workspaces::load(app)?
        };
        let kind = saved_browser.then_some(request.browser);
        if !deleting {
            extension_profile_index(&store, id, kind)?;
            drop(guard);
            crate::app_actions::edit_workspace_item(app, id, saved_browser)?;
            return Ok(serde_json::json!({"opened":true}));
        }
        delete_reviewed_extension_profile(&mut store, id, &request.expected_revision, kind)?;
        if saved_browser {
            crate::workspaces::save_saved_browsers(app, &store)?;
        } else {
            crate::workspaces::save(app, &store)?;
        }
        let mut warning = None;
        if let Ok(mut state) = bridge.state.lock() {
            let mut config = state.config.clone();
            if forget_deleted_destination(&mut config, id) {
                if write_config(app, &config).is_err() {
                    warning = Some("The item was deleted, but its sync links could not be cleared permanently. Reconnect the browser before syncing.");
                }
                state.config = config;
                state.ownership_generation = state.ownership_generation.wrapping_add(1);
            }
            for destinations in state.live_destinations.values_mut() {
                destinations.retain(|_, (destination_id, _)| destination_id != id);
            }
        } else {
            warning = Some("The item was deleted, but its sync links could not be cleared. Reconnect the browser before syncing.");
        }
        drop(guard);
        if saved_browser {
            let _ = app.emit("warp-saved-browsers-updated", ());
        } else {
            let _ = app.emit("warp-workspaces-updated", id.clone());
        }
        return Ok(serde_json::json!({"deleted":true,"warning":warning}));
    }
    if request.action == "get-workspace-items" {
        let runtime = app.state::<crate::Runtime>();
        let _guard = runtime
            .workspace_io
            .lock()
            .map_err(|error| error.to_string())?;
        let store = crate::workspaces::load(app)?;
        let workspace = store
            .profiles
            .iter()
            .find(|item| item.id == request.workspace_id)
            .ok_or("That workspace no longer exists. Refresh the list and try again.")?;
        let items: Vec<_> = workspace
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                serde_json::json!({
                    "label": if has_browser(std::slice::from_ref(item)) { browser_item_label(workspace, index) } else if item.label.is_empty() { item.window.app_id.clone() } else { item.label.clone() },
                    "browser": item.browser.as_ref().map(|browser| serde_json::json!({
                        "kind": browser.kind,
                        "tabs": browser.tabs,
                    })),
                })
            })
            .collect();
        return Ok(serde_json::json!({"items":items}));
    }
    if request.action == "get-saved-tabs" || request.action == "rename-saved-browser" {
        let runtime = app.state::<crate::Runtime>();
        let _guard = runtime
            .workspace_io
            .lock()
            .map_err(|error| error.to_string())?;
        let mut store = crate::workspaces::load_saved_browsers(app)?;
        let profile = store
            .profiles
            .iter_mut()
            .find(|profile| profile.id == request.saved_browser_id)
            .ok_or("That saved browser no longer exists.")?;
        let [item] = profile.items.as_slice() else {
            return Err("That saved browser cannot be opened.".into());
        };
        let browser = item
            .browser
            .as_ref()
            .filter(|browser| browser.kind == request.browser)
            .ok_or("Choose a saved browser for this extension.")?;
        if request.action == "get-saved-tabs" {
            return Ok(
                serde_json::json!({"tabs":browser.tabs,"activeTab":browser.active_tab,"name":profile.name,"itemRevision":revision(item)?}),
            );
        }
        require_revision(&*profile, &request.expected_revision)?;
        let name = request.name.trim();
        if name.is_empty() || name.len() > 240 {
            return Err("Give the saved browser a name (up to 240 characters).".into());
        }
        profile.name = name.to_string();
        crate::workspaces::save_saved_browsers(app, &store)?;
        let _ = app.emit("warp-saved-browsers-updated", ());
        return Ok(serde_json::json!({"renamed":true}));
    }
    if request.action != "status" && request.action != "link-current" {
        for window in &request.windows {
            if window.title.len() > 16000 {
                return Err("Browser window title is too long.".into());
            }
            browser_from(&request, window, None).validate()?;
        }
        let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
        if !running.load(Ordering::SeqCst) {
            return Err("The browser connection is off.".into());
        }
        if request.action == "snapshot" && !accepts_snapshot(&state, &request, &client_id) {
            return Err("Live tab sharing is off. Request tabs from Window Warp instead.".into());
        }
        state.snapshots.retain(|old| old.client_id != client_id);
        state
            .snapshots
            .retain(|old| old.updated.elapsed() < SNAPSHOT_LIFETIME);
        if state.snapshots.len() >= 8 {
            return Err(
                "Too many browser profiles are connected. Turn off an unused extension profile."
                    .into(),
            );
        }
        state.snapshots.push(Snapshot {
            client_id: client_id.clone(),
            session_id: request.session_id.clone(),
            browser: request.browser,
            profile_path: request.profile_path.clone(),
            profile_name: request.profile_name.clone(),
            windows: request.windows.clone(),
            updated: Instant::now(),
        });
        if request.request_id == state.request_id {
            if state.request_target.as_deref() == Some(client_id.as_str()) && request.open_guard {
                state.request_blocked = true;
            }
            state.awaiting.remove(&client_id);
        }
    }
    if request.action == "save-browser" {
        return save_browser_from_extension(app, &request, &client_id);
    }
    if request.action == "save-workspace" {
        return save_workspace_from_extension(app, &request, &client_id);
    }
    if request.action == "suggest-sync" {
        let window = selected_extension_window(&request)?;
        let runtime = app.state::<crate::Runtime>();
        let _guard = runtime
            .workspace_io
            .lock()
            .map_err(|error| error.to_string())?;
        let workspaces = crate::workspaces::load(app)?;
        let saved = crate::workspaces::load_saved_browsers(app)?;
        let suggestions = sync_suggestions(
            &workspaces.profiles,
            &saved.profiles,
            request.browser,
            &request.profile_path,
            window,
        );
        return Ok(serde_json::json!({"suggestions": suggestions}));
    }
    if request.action == "sync-current" {
        return sync_current_from_extension(app, &request, &client_id, None);
    }
    if request.action == "update-elsewhere" {
        return replace_tabs_elsewhere(app, &request, &client_id);
    }
    if request.action == "update" {
        if request.workspace_id.is_empty()
            || request.item_index.is_none()
            || request.window_id.is_none()
        {
            return Err("Choose a saved browser or workspace and browser window to sync.".into());
        }
        return replace_tabs_elsewhere(app, &request, &client_id);
    }
    if request.action == "link-current" {
        return link_current_from_extension(app, &request, &client_id);
    }
    if request.action == "snapshot" {
        if request.live {
            let snapshot = Snapshot {
                client_id: client_id.clone(),
                session_id: request.session_id.clone(),
                browser: request.browser,
                profile_path: request.profile_path.clone(),
                profile_name: request.profile_name.clone(),
                windows: request.windows.clone(),
                updated: Instant::now(),
            };
            let destinations = save_live_snapshot(app, &snapshot)?;
            let visible: HashMap<_, _> = destinations
                .iter()
                .map(|(id, (_, name))| (*id, name.clone()))
                .collect();
            return Ok(serde_json::json!({"received":true,"destinations":visible}));
        }
        return Ok(serde_json::json!({"received":true}));
    }
    let desktop = crate::platform::current_desktop_key(app).ok();
    let (current, windows_available) = match crate::platform::snapshot_current(app) {
        Ok(windows) => (windows, true),
        Err(_) if request.action == "status" => (Vec::new(), false),
        Err(error) => return Err(error),
    };
    let (active, live, extension_version, config, has_owners) = {
        let state = bridge.state.lock().map_err(|e| e.to_string())?;
        (
            desktop
                .and_then(|key| active_on_desktop(&state.config.active, &key, &current).cloned()),
            client_live(&state, &client_id),
            update_version(&state, &request).map(str::to_owned),
            state.config.clone(),
            !state.config.browser_bindings.is_empty()
                || state
                    .config
                    .opened
                    .values()
                    .any(|owner| owner.targets.iter().any(Option::is_some)),
        )
    };
    let mut storage_error = None;
    let store = match crate::workspaces::load(app) {
        Ok(store) => store,
        Err(_) if request.action == "status" => {
            storage_error =
                Some("Saved workspaces could not be read. Open Window Warp to review them.");
            crate::workspaces::WorkspaceStore::default()
        }
        Err(error) => return Err(error),
    };
    let saved_browsers = if request.action == "status" {
        match crate::workspaces::load_saved_browsers(app) {
            Ok(store) => Some(store),
            Err(_) => {
                storage_error =
                    Some("Saved browsers could not be read. Open Window Warp to review them.");
                None
            }
        }
    } else {
        None
    };
    let destination = saved_browsers.as_ref().and_then(|saved| {
        status_destination(&request, &client_id, &current, &config, &store, saved)
    });
    let destination_revision = destination
        .as_ref()
        .map(|(id, _)| destination_revision(&config, id))
        .transpose()?
        .flatten();
    let (destination_id, destination_name) = match (destination, destination_revision) {
        (Some((_, name)), Some(revision)) => (Some(revision), Some(name)),
        _ => (None, None),
    };
    let workspace = active
        .as_ref()
        .and_then(|active| store.profiles.iter().find(|p| p.id == active.id));
    let choices: Vec<_> = store
        .profiles
        .iter()
        .map(|workspace| {
            let items: Vec<_> = workspace
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| target_browser_kind_matches(item, request.browser))
                .map(|(index, item)| serde_json::json!({"index":index,"label":browser_item_label(workspace, index),"revision":revision(item).unwrap_or_default()}))
                .collect();
            serde_json::json!({"id":workspace.id,"name":workspace.name,"items":items,"windowCount":workspace.items.len(),"revision":revision(workspace).unwrap_or_default()})
        })
        .collect();
    let saved_choices: Vec<_> = saved_browsers
        .into_iter()
        .flat_map(|store| store.profiles)
        .filter_map(|profile| {
            let [item] = profile.items.as_slice() else { return None; };
            let browser = item.browser.as_ref().filter(|browser| browser.kind == request.browser)?;
            Some(serde_json::json!({"id":profile.id,"name":profile.name,"kind":browser.kind,"tabCount":browser.tabs.len(),"revision":revision(&profile).unwrap_or_default(),"itemRevision":revision(item).unwrap_or_default()}))
        })
        .collect();
    Ok(
        serde_json::json!({"libraryVersion":1, "workspace":workspace.map(|p| &p.name), "destination":destination_name, "destinationId":destination_id, "hasOwners":has_owners, "profiles":profiles(request.browser), "workspaces":choices, "savedBrowsers":saved_choices, "live":live, "extensionVersion":extension_version, "storageError":storage_error, "windowsAvailable":windows_available}),
    )
}

fn update_version<'a>(state: &'a State, request: &Request) -> Option<&'a str> {
    let browser = if request.browser == BrowserKind::Firefox {
        "firefox"
    } else {
        "chromium"
    };
    state
        .prepared
        .get(browser)
        .filter(|prepared| {
            !request.installation_id.is_empty()
                && prepared.installation_id == request.installation_id
        })
        .map(|prepared| prepared.version.as_str())
}
fn scoped_client_id(base: &str, session: &str) -> String {
    if session.is_empty() {
        base.to_string()
    } else {
        format!("{base}::{session}")
    }
}
fn client_live(state: &State, client_id: &str) -> bool {
    state
        .config
        .live_clients
        .get(client_id)
        .copied()
        .unwrap_or(state.config.live)
}
fn record_focus_result(
    state: &mut State,
    client_id: &str,
    id: &str,
    success: bool,
) -> Result<(), String> {
    let command = state
        .focus_pending
        .get_mut(client_id)
        .and_then(|commands| {
            commands
                .iter()
                .position(|command| command.id == id)
                .map(|index| commands.remove(index))
        })
        .ok_or("The browser tab request has expired.")?;
    state.focus_results.insert(command.id, success);
    Ok(())
}
fn pending_snapshot_request(state: &mut State, client_id: &str) -> String {
    if state.request_id.is_empty()
        || state
            .request_target
            .as_deref()
            .is_some_and(|target| target != client_id)
    {
        return String::new();
    }
    if state.requested.insert(client_id.to_string()) {
        state.awaiting.insert(client_id.to_string());
    }
    if state.awaiting.contains(client_id) {
        state.request_id.clone()
    } else {
        String::new()
    }
}
fn pending_snapshot_for_poll(
    state: &mut State,
    client_id: &str,
    supports_targeted: bool,
) -> String {
    if !state.request_id.is_empty()
        && state.request_target.as_deref() == Some(client_id)
        && !supports_targeted
    {
        state.request_unsupported = true;
        return String::new();
    }
    pending_snapshot_request(state, client_id)
}
fn accepts_snapshot(state: &State, request: &Request, client_id: &str) -> bool {
    request.explicit
        || (request.live && client_live(state, client_id))
        || (!request.request_id.is_empty()
            && request.request_id == state.request_id
            && state.awaiting.contains(client_id))
}
fn browser_from(
    request: &Request,
    window: &ExtensionWindow,
    previous: Option<&Browser>,
) -> Browser {
    Browser {
        kind: request.browser,
        profile_path: if request.profile_path.is_empty() {
            previous
                .filter(|p| p.kind == request.browser)
                .map(|p| p.profile_path.clone())
                .unwrap_or_default()
        } else {
            request.profile_path.clone()
        },
        profile_name: if request.profile_name.is_empty() {
            previous
                .filter(|p| p.kind == request.browser)
                .map(|p| p.profile_name.clone())
                .unwrap_or_default()
        } else {
            request.profile_name.clone()
        },
        tabs: window.tabs.clone(),
        active_tab: window.active_tab,
    }
}
fn app_is_browser(item: &WorkspaceItem, kind: BrowserKind) -> bool {
    !item.window.id.is_empty() && is_browser_kind(item, kind)
}
pub(crate) fn is_browser_kind(item: &WorkspaceItem, kind: BrowserKind) -> bool {
    is_browser_window(&item.window, kind)
}
fn is_browser_window(window: &crate::workspaces::WindowInfo, kind: BrowserKind) -> bool {
    if kind == BrowserKind::Firefox {
        return crate::firefox::is_firefox(window);
    }
    let name = window.app_id.to_ascii_lowercase();
    [
        "chrome",
        "chromium",
        "msedge",
        "brave",
        "vivaldi",
        "opera",
        "google-chrome",
        "google-chrome-stable",
        "chromium-browser",
        "microsoft-edge",
        "microsoft-edge-stable",
        "brave-browser",
    ]
    .iter()
    .any(|prefix| {
        name == *prefix
            || name == format!("{prefix}.exe")
            || name == format!("{prefix}.desktop")
            || name.contains(&format!(".{prefix}."))
    })
}
pub(crate) fn has_browser(items: &[WorkspaceItem]) -> bool {
    items.iter().any(|item| {
        is_browser_kind(item, BrowserKind::Firefox) || is_browser_kind(item, BrowserKind::Chromium)
    })
}
fn title_matches(native: &str, title: &str) -> bool {
    if title.trim().is_empty() {
        return false;
    }
    let native = native.to_lowercase();
    let title = title.to_lowercase();
    if native == title
        || [" — ", " – ", " - "]
            .iter()
            .any(|separator| native.starts_with(&format!("{title}{separator}")))
    {
        return true;
    }
    // Edge can insert "and N more page(s)" before its profile/browser suffix.
    let Some(rest) = native
        .strip_prefix(&title)
        .and_then(|rest| rest.strip_prefix(" and "))
    else {
        return false;
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return false;
    }
    let Some(rest) = rest[digits..].strip_prefix(" more page") else {
        return false;
    };
    let rest = rest.strip_prefix('s').unwrap_or(rest);
    rest.is_empty()
        || [" — ", " – ", " - "]
            .iter()
            .any(|separator| rest.starts_with(separator))
}

fn match_snapshot(items: &[WorkspaceItem], snapshot: &Snapshot) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if !app_is_browser(item, snapshot.browser)
            || item.browser.as_ref().is_some_and(|existing| {
                existing.kind == snapshot.browser
                    && !existing.profile_path.is_empty()
                    && !snapshot.profile_path.is_empty()
                    && !same_path(&existing.profile_path, &snapshot.profile_path)
            })
        {
            continue;
        }
        for (window_index, window) in snapshot.windows.iter().enumerate() {
            if !title_matches(&item.window.title, &window.title) {
                continue;
            }
            let overlap = item
                .browser
                .as_ref()
                .map(|browser| {
                    window
                        .tabs
                        .iter()
                        .filter(|tab| browser.tabs.iter().any(|saved| saved.url == tab.url))
                        .count()
                })
                .unwrap_or(0);
            let rect = item.window.rect;
            let distance = window
                .x
                .zip(window.y)
                .zip(window.width.zip(window.height))
                .map(|((x, y), (width, height))| {
                    (i64::from(rect.x) - i64::from(x)).abs()
                        + (i64::from(rect.y) - i64::from(y)).abs()
                        + (i64::from(rect.width) - i64::from(width)).abs()
                        + (i64::from(rect.height) - i64::from(height)).abs()
                });
            let proximity = distance
                .filter(|distance| *distance <= 128)
                .map(|distance| 129 - distance)
                .unwrap_or(0);
            pairs.push((index, window_index, (overlap, proximity)));
        }
    }
    pairs
        .iter()
        .filter_map(|&(index, window, score)| {
            let item_best = pairs
                .iter()
                .filter(|&&(other, _, candidate)| other == index && candidate >= score)
                .count()
                == 1;
            let window_best = pairs
                .iter()
                .filter(|&&(_, other, candidate)| other == window && candidate >= score)
                .count()
                == 1;
            (item_best && window_best).then_some((index, window))
        })
        .collect()
}
// Browser and native geometry can use different DPI coordinate systems.
// Focus only when the active title identifies exactly one window on both sides.
#[cfg(test)]
fn match_focus_snapshot(items: &[WorkspaceItem], snapshot: &Snapshot) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    for (index, item) in items.iter().enumerate() {
        if !app_is_browser(item, snapshot.browser) {
            continue;
        }
        for (window_index, window) in snapshot.windows.iter().enumerate() {
            if title_matches(&item.window.title, &window.title) {
                pairs.push((index, window_index));
            }
        }
    }
    pairs
        .iter()
        .filter_map(|&(index, window)| {
            let item_unique = pairs.iter().filter(|&&(other, _)| other == index).count() == 1;
            let window_unique = pairs.iter().filter(|&&(_, other)| other == window).count() == 1;
            (item_unique && window_unique).then_some((index, window))
        })
        .collect()
}

#[cfg(test)]
fn focus_plans_after_launch<Observe, Pause>(
    workspace: &crate::workspaces::Workspace,
    results: &[RestoreResult],
    requested: &[usize],
    capable: &HashSet<String>,
    snapshots: &CapturedSnapshots,
    cancelled: &AtomicBool,
    deadline: Instant,
    mut observe: Observe,
    mut pause: Pause,
) -> Vec<(usize, String, FocusCommand)>
where
    Observe: FnMut() -> Option<(
        Vec<crate::workspaces::WindowInfo>,
        Vec<crate::workspaces::WindowInfo>,
    )>,
    Pause: FnMut(Duration),
{
    // Newly created browser windows can still be called "Untitled" when the
    // extension has already reported their final tab titles. Reobserve the
    // native windows briefly without waiting for another extension poll.
    let mut last_plans = Vec::new();
    for attempt in 0..3 {
        if cancelled.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if attempt > 0 && Instant::now() >= deadline {
            return last_plans;
        }
        let Some((before, after)) = observe() else {
            return Vec::new();
        };
        if cancelled.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let mut plans = focus_plans(workspace, results, &after, snapshots, capable);
        // A target whose title is still changing is not a reliable match.
        plans.retain(|(index, _, _)| {
            let Some((id, pid)) = results
                .get(*index)
                .and_then(|result| result.target.as_ref())
            else {
                return false;
            };
            let old = before
                .iter()
                .find(|window| &window.id == id && &window.pid == pid);
            let new = after
                .iter()
                .find(|window| &window.id == id && &window.pid == pid);
            old.zip(new)
                .is_some_and(|(old, new)| old.title == new.title)
        });
        let pending_launch = requested.iter().any(|&index| {
            results.get(index).is_some_and(|result| result.launched)
                && !plans.iter().any(|(planned, _, _)| *planned == index)
        });
        let remaining = deadline.saturating_duration_since(Instant::now());
        if !pending_launch || attempt == 2 || remaining <= Duration::from_millis(250) {
            return plans;
        }
        last_plans = plans;
        pause(Duration::from_millis(250));
    }
    Vec::new()
}

#[cfg(test)]
fn focus_plans(
    workspace: &crate::workspaces::Workspace,
    results: &[RestoreResult],
    current: &[crate::workspaces::WindowInfo],
    snapshots: &CapturedSnapshots,
    capable: &HashSet<String>,
) -> Vec<(usize, String, FocusCommand)> {
    let mut observed: Vec<_> = current
        .iter()
        .cloned()
        .map(|window| WorkspaceItem {
            label: window.title.clone(),
            window,
            launch: Default::default(),
            browser: None,
            terminal: None,
            capture_note: String::new(),
        })
        .collect();
    let mut owners = vec![None; current.len()];
    let mut ambiguous = HashSet::new();
    for (index, item) in workspace.items.iter().enumerate() {
        let Some(browser) = item
            .browser
            .as_ref()
            .filter(|browser| browser.tabs.len() > 1)
        else {
            continue;
        };
        let Some((id, pid)) = results
            .get(index)
            .filter(|result| result.restored)
            .and_then(|result| result.target.as_ref())
        else {
            continue;
        };
        let Some(found) = current
            .iter()
            .position(|window| &window.id == id && &window.pid == pid)
        else {
            continue;
        };
        if owners[found].replace(index).is_some() {
            ambiguous.insert(found);
        }
        observed[found].browser = Some(browser.clone());
    }
    let mut candidates: HashMap<usize, Vec<(&Snapshot, &ExtensionWindow)>> = HashMap::new();
    for snapshot in snapshots
        .0
        .iter()
        .filter(|snapshot| capable.contains(&snapshot.client_id))
    {
        // The native title and the extension snapshot are captured at
        // different times. Even two individually unique titles can have
        // swapped between windows in that interval. Only infer a focus target
        // when there is exactly one native and one extension window of this
        // browser kind; otherwise report that selection needs review.
        if observed
            .iter()
            .filter(|item| app_is_browser(item, snapshot.browser))
            .count()
            != 1
            || snapshots
                .0
                .iter()
                .filter(|other| {
                    capable.contains(&other.client_id) && other.browser == snapshot.browser
                })
                .map(|other| other.windows.len())
                .sum::<usize>()
                != 1
        {
            continue;
        }
        for (native, extension) in match_focus_snapshot(&observed, snapshot) {
            let Some(index) = owners[native].filter(|_| !ambiguous.contains(&native)) else {
                continue;
            };
            let browser = workspace.items[index].browser.as_ref().unwrap();
            let profile_matches = if !browser.profile_path.is_empty() {
                if !snapshot.profile_path.is_empty() {
                    same_path(&browser.profile_path, &snapshot.profile_path)
                } else if browser.kind == BrowserKind::Firefox {
                    crate::firefox::profile_for_pid(current[native].pid)
                        .is_some_and(|(path, _)| same_path(&browser.profile_path, &path))
                } else {
                    false
                }
            } else if !browser.profile_name.is_empty() {
                !snapshot.profile_name.is_empty() && browser.profile_name == snapshot.profile_name
            } else {
                true
            };
            if profile_matches {
                candidates
                    .entry(index)
                    .or_default()
                    .push((snapshot, &snapshot.windows[extension]));
            }
        }
    }
    candidates
        .into_iter()
        .filter_map(|(index, matches)| {
            if matches.len() != 1 {
                return None;
            }
            let (snapshot, window) = matches[0];
            let browser = workspace.items[index].browser.as_ref()?;
            let selected = browser.tabs.get(browser.active_tab.saturating_sub(1))?;
            // Titles from the OS and extension can briefly describe different
            // moments. If another potentially matching profile has the same
            // selected URL, title alone cannot safely distinguish its window.
            let matching_windows = snapshots
                .0
                .iter()
                .filter(|other| {
                    capable.contains(&other.client_id)
                        && other.browser == snapshot.browser
                        && (snapshot.profile_path.is_empty()
                            || other.profile_path.is_empty()
                            || same_path(&snapshot.profile_path, &other.profile_path))
                })
                .flat_map(|other| &other.windows)
                .filter(|other| other.tabs.iter().any(|tab| tab.url == selected.url))
                .count();
            if matching_windows != 1 {
                return None;
            }
            let matching: Vec<_> = window
                .tabs
                .iter()
                .enumerate()
                .filter_map(|(index, tab)| (tab.url == selected.url).then_some(index))
                .collect();
            let tab_index = if matching.len() == 1 {
                matching[0]
            } else if matching.len() > 1
                && browser.tabs.len() == window.tabs.len()
                && browser
                    .tabs
                    .iter()
                    .zip(&window.tabs)
                    .all(|(a, b)| a.url == b.url)
            {
                browser.active_tab - 1
            } else {
                return None;
            };
            Some((
                index,
                snapshot.client_id.clone(),
                FocusCommand {
                    id: uuid::Uuid::new_v4().simple().to_string(),
                    window_id: window.id,
                    tab_index,
                    expected_urls: window.tabs.iter().map(|tab| tab.url.clone()).collect(),
                },
            ))
        })
        .collect()
}
fn assign_browser(
    item: &mut WorkspaceItem,
    snapshot: &Snapshot,
    window: &ExtensionWindow,
    allow_profile_change: bool,
) -> bool {
    let request = Request {
        action: String::new(),
        browser: snapshot.browser,
        client_id: String::new(),
        session_id: String::new(),
        installation_id: String::new(),
        profile_path: snapshot.profile_path.clone(),
        profile_name: snapshot.profile_name.clone(),
        windows: vec![],
        request_id: String::new(),
        live: false,
        explicit: false,
        workspace_id: String::new(),
        item_index: None,
        window_id: None,
        name: String::new(),
        saved_browser_id: String::new(),
        expected_revision: String::new(),
        operation_id: String::new(),
        make_current: None,
        supports_focus: false,
        supports_targeted_snapshot: false,
        open_guard: false,
        expected_destination_id: None,
        native_window: None,
    };
    let mut browser = browser_from(&request, window, item.browser.as_ref());
    if snapshot.browser == BrowserKind::Firefox {
        if let Some((path, name)) = crate::firefox::profile_for_pid(item.window.pid) {
            if !snapshot.profile_path.is_empty() && !same_path(&snapshot.profile_path, &path) {
                return false;
            }
            if !allow_profile_change
                && item.browser.as_ref().is_some_and(|previous| {
                    !previous.profile_path.is_empty() && !same_path(&previous.profile_path, &path)
                })
            {
                return false;
            }
            if !name.is_empty()
                || (!browser.profile_path.is_empty() && !same_path(&browser.profile_path, &path))
            {
                browser.profile_name = name;
            }
            browser.profile_path = path;
        }
    }
    if browser.validate().is_err() {
        return false;
    }
    item.browser = Some(browser);
    item.capture_note.clear();
    true
}
#[cfg(test)]
fn apply_snapshot(items: &mut [WorkspaceItem], snapshot: &Snapshot) -> Vec<usize> {
    match_snapshot(items, snapshot)
        .into_iter()
        .filter_map(|(index, window)| {
            assign_browser(
                &mut items[index],
                snapshot,
                &snapshot.windows[window],
                false,
            )
            .then_some(index)
        })
        .collect()
}

#[derive(Clone)]
struct ResolvedBrowserTarget {
    extension_index: usize,
    id: String,
    item_index: usize,
    saved_browser: bool,
}

fn browser_destination<'a>(
    workspaces: &'a crate::workspaces::WorkspaceStore,
    saved_browsers: &'a crate::workspaces::WorkspaceStore,
    id: &str,
) -> Option<(&'a crate::workspaces::Workspace, bool)> {
    workspaces
        .profiles
        .iter()
        .find(|profile| profile.id == id)
        .map(|profile| (profile, false))
        .or_else(|| {
            saved_browsers
                .profiles
                .iter()
                .find(|profile| profile.id == id)
                .map(|profile| (profile, true))
        })
}

fn browser_item_base_label(item: &WorkspaceItem) -> &str {
    if !item.label.is_empty() {
        &item.label
    } else if !item.window.title.is_empty() {
        &item.window.title
    } else {
        &item.window.app_id
    }
}

fn browser_item_label(profile: &crate::workspaces::Workspace, index: usize) -> String {
    let Some(item) = profile.items.get(index) else {
        return "Browser window".into();
    };
    let label = browser_item_base_label(item);
    let mut names = HashSet::new();
    let duplicates = profile
        .items
        .iter()
        .filter(|item| has_browser(std::slice::from_ref(item)))
        .any(|item| !names.insert(browser_item_base_label(item).to_lowercase()));
    if duplicates {
        let ordinal = profile
            .items
            .iter()
            .take(index + 1)
            .filter(|item| has_browser(std::slice::from_ref(item)))
            .count();
        format!("{ordinal}. {label}")
    } else {
        label.to_string()
    }
}

fn browser_destination_name(
    profile: &crate::workspaces::Workspace,
    index: usize,
    saved_browser: bool,
) -> String {
    let count = profile
        .items
        .iter()
        .filter(|item| has_browser(std::slice::from_ref(item)))
        .count();
    if !saved_browser && count > 1 {
        return format!("{} / {}", profile.name, browser_item_label(profile, index));
    }
    profile.name.clone()
}

// WebExtensions do not identify their source Firefox profile to the desktop.
// With multiple windows, titles and coordinates (which can use a different
// DPI scale) cannot prove which native window sent the snapshot.
// Explicit choices are keyed by the extension's browser-session nonce and
// window ID. Native IDs alone may be recycled inside the same browser process.
fn resolve_browser_targets(
    workspaces: &crate::workspaces::WorkspaceStore,
    saved_browsers: &crate::workspaces::WorkspaceStore,
    _opened: &HashMap<String, Active>,
    bindings: &[BrowserBinding],
    _windows: &[crate::workspaces::WindowInfo],
    snapshot: &Snapshot,
) -> Vec<ResolvedBrowserTarget> {
    let mut resolved = Vec::new();
    if !snapshot.session_id.is_empty() {
        for (extension_index, window) in snapshot.windows.iter().enumerate() {
            let mut matches = bindings.iter().filter(|binding| {
                binding.client_id == snapshot.client_id
                    && binding.session_id == snapshot.session_id
                    && binding.window_id == window.id
            });
            let Some(binding) = matches.next() else {
                continue;
            };
            if matches.next().is_some() {
                continue;
            }
            let Some((profile, saved_browser)) =
                browser_destination(workspaces, saved_browsers, &binding.destination_id)
            else {
                continue;
            };
            let mut items = profile
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| saved_window_key(item) == binding.saved);
            let (Some((item_index, item)), None) = (items.next(), items.next()) else {
                continue;
            };
            if !is_browser_kind(item, snapshot.browser)
                || item
                    .browser
                    .as_ref()
                    .is_some_and(|browser| browser.kind != snapshot.browser)
            {
                continue;
            }
            resolved.push(ResolvedBrowserTarget {
                extension_index,
                id: profile.id.clone(),
                item_index,
                saved_browser,
            });
        }
    }

    resolved
}

fn exact_capture_indices(
    saved: &crate::workspaces::Workspace,
    capture: &crate::workspaces::Workspace,
) -> Option<Vec<usize>> {
    if saved.platform != capture.platform
        || saved.items.is_empty()
        || saved.items.len() != capture.items.len()
    {
        return None;
    }
    let mut used = HashSet::new();
    let mut indices = Vec::new();
    for item in &saved.items {
        let original = &item.window;
        if original.id.is_empty() || original.pid == 0 || original.app_id.is_empty() {
            return None;
        }
        let matches: Vec<_> = capture
            .items
            .iter()
            .enumerate()
            .filter(|(index, current)| {
                !used.contains(index)
                    && current.window.id == original.id
                    && current.window.pid == original.pid
                    && current.window.app_id.eq_ignore_ascii_case(&original.app_id)
            })
            .map(|(index, _)| index)
            .collect();
        let [index] = matches.as_slice() else {
            return None;
        };
        used.insert(*index);
        indices.push(*index);
    }
    Some(indices)
}

// Update layout only for one exact saved workspace. Browser tabs must come
// from fresh extension snapshots with explicit session/window ownership;
// the captured browser data may instead be a heuristic or a recovery file.
fn apply_verified_workspace_capture(
    store: &mut crate::workspaces::WorkspaceStore,
    saved_browsers: &crate::workspaces::WorkspaceStore,
    state: &State,
    snapshots: &[Snapshot],
    workspace_id: &str,
    capture: &crate::workspaces::Workspace,
) -> bool {
    let candidates: Vec<_> = store
        .profiles
        .iter()
        .enumerate()
        .filter_map(|(index, profile)| {
            exact_capture_indices(profile, capture).map(|indices| (index, indices))
        })
        .collect();
    let [(profile_index, indices)] = candidates.as_slice() else {
        return false;
    };
    if store.profiles[*profile_index].id != workspace_id {
        return false;
    }
    let mut browsers = HashMap::new();
    for snapshot in snapshots {
        for target in resolve_browser_targets(
            store,
            saved_browsers,
            &state.config.opened,
            &state.config.browser_bindings,
            &[],
            snapshot,
        ) {
            if target.saved_browser || target.id != workspace_id {
                continue;
            }
            let item = &store.profiles[*profile_index].items[target.item_index];
            let window = &snapshot.windows[target.extension_index];
            if window.tabs.is_empty()
                || has_other_live_item(
                    state,
                    workspace_id,
                    &saved_window_key(item),
                    &snapshot.client_id,
                    window.id,
                    Some(snapshot.browser),
                )
            {
                return false;
            }
            let Some(mut browser) = item.browser.clone() else {
                return false;
            };
            browser.tabs = window.tabs.clone();
            browser.active_tab = window.active_tab;
            if browser.validate().is_err() || browsers.insert(target.item_index, browser).is_some()
            {
                return false;
            }
        }
    }
    let profile = &mut store.profiles[*profile_index];
    if profile.items.iter().enumerate().any(|(index, item)| {
        has_browser(std::slice::from_ref(item)) && !browsers.contains_key(&index)
    }) {
        return false;
    }
    // A native ID and PID can be reused within a browser process. Until we
    // have a lifetime identity, never auto-save changed window placement.
    if profile.items.iter().enumerate().any(|(index, item)| {
        let saved = &item.window;
        let current = &capture.items[indices[index]].window;
        saved.rect != current.rect
            || saved.work_area != current.work_area
            || saved.monitor != current.monitor
            || saved.monitor_name != current.monitor_name
            || saved.maximized_horizontal != current.maximized_horizontal
            || saved.maximized_vertical != current.maximized_vertical
            || saved.fullscreen != current.fullscreen
    }) {
        return false;
    }
    for (index, item) in profile.items.iter_mut().enumerate() {
        if let Some(browser) = browsers.remove(&index) {
            item.browser = Some(browser);
            crate::workspaces::clear_browser_capture_note(item);
        }
    }
    true
}

#[tauri::command]
pub async fn sync_captured_workspace(
    app: AppHandle,
    workspace_id: String,
    capture: crate::workspaces::Workspace,
    expected: crate::workspaces::WorkspaceStore,
) -> Result<Option<crate::workspaces::WorkspaceStore>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some(selected) = expected
            .profiles
            .iter()
            .find(|profile| profile.id == workspace_id)
        else {
            return Ok(None);
        };
        let bridge = app.state::<Bridge>();
        let (snapshots, expected_link_version) = if has_browser(&selected.items) {
            let version = {
                let state = bridge.state.lock().map_err(|e| e.to_string())?;
                if !state
                    .config
                    .browser_bindings
                    .iter()
                    .any(|binding| binding.destination_id == workspace_id)
                {
                    return Ok(None);
                }
                destination_revision(&state.config, &workspace_id)?
                    .map(|version| (version, state.ownership_generation))
            };
            (
                bridge.capture_snapshots_with_discovery(true, false),
                version,
            )
        } else {
            (CapturedSnapshots::default(), None)
        };
        let runtime = app.state::<crate::Runtime>();
        let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
        if runtime.restoring.load(Ordering::SeqCst) {
            return Err("Wait for the workspace to finish opening, then sync again.".into());
        }
        let mut store = crate::workspaces::load(&app)?;
        if serde_json::to_value(&store).map_err(|e| e.to_string())?
            != serde_json::to_value(&expected).map_err(|e| e.to_string())?
        {
            return Err(
                "Workspaces changed while syncing. Review the latest workspace and try again."
                    .into(),
            );
        }
        let state = bridge.state.lock().map_err(|e| e.to_string())?;
        if let Some((version, generation)) = expected_link_version {
            if state.ownership_generation != generation
                || destination_revision(&state.config, &workspace_id)?.as_deref()
                    != Some(version.as_str())
            {
                return Err(
                    "Browser links changed while syncing. Review the workspace and try again."
                        .into(),
                );
            }
        }
        let saved_browsers = crate::workspaces::load_saved_browsers(&app)?;
        if !apply_verified_workspace_capture(
            &mut store,
            &saved_browsers,
            &state,
            &snapshots.0,
            &workspace_id,
            &capture,
        ) {
            return Ok(None);
        }
        crate::workspaces::save(&app, &store)?;
        Ok(Some(store))
    })
    .await
    .map_err(|e| e.to_string())?
}

fn status_destination(
    request: &Request,
    client_id: &str,
    windows: &[crate::workspaces::WindowInfo],
    config: &Config,
    workspaces: &crate::workspaces::WorkspaceStore,
    saved_browsers: &crate::workspaces::WorkspaceStore,
) -> Option<(String, String)> {
    let id = request.window_id?;
    let snapshot = Snapshot {
        client_id: client_id.into(),
        session_id: request.session_id.clone(),
        browser: request.browser,
        profile_path: String::new(),
        profile_name: String::new(),
        windows: request.windows.clone(),
        updated: Instant::now(),
    };
    let selected = snapshot.windows.iter().position(|window| window.id == id)?;
    let targets = resolve_browser_targets(
        workspaces,
        saved_browsers,
        &config.opened,
        &config.browser_bindings,
        windows,
        &snapshot,
    );
    let matching: Vec<_> = targets
        .iter()
        .filter(|target| target.extension_index == selected)
        .collect();
    let [target] = matching.as_slice() else {
        return None;
    };
    let (profile, _) = browser_destination(workspaces, saved_browsers, &target.id)?;
    Some((
        profile.id.clone(),
        browser_destination_name(profile, target.item_index, target.saved_browser),
    ))
}

type OwnedSnapshotResult = (Vec<String>, Vec<String>, HashMap<i64, (String, String)>);

#[derive(Debug, PartialEq, Eq)]
enum LiveWriterConflict {
    SharedDestination,
}

fn competing_live_writers(
    state: &State,
    snapshot: &Snapshot,
    windows: &[crate::workspaces::WindowInfo],
    workspaces: &crate::workspaces::WorkspaceStore,
    saved_browsers: &crate::workspaces::WorkspaceStore,
) -> Option<LiveWriterConflict> {
    let ours = resolve_browser_targets(
        workspaces,
        saved_browsers,
        &state.config.opened,
        &state.config.browser_bindings,
        windows,
        snapshot,
    );
    let destinations: HashSet<_> = ours
        .iter()
        .map(|target| (target.id.clone(), target.item_index, target.saved_browser))
        .collect();
    if state.config.browser_bindings.iter().any(|binding| {
        if binding.client_id == snapshot.client_id || !client_live(state, &binding.client_id) {
            return false;
        }
        let Some(connection) = state.connections.iter().find(|connection| {
            connection.client_id == binding.client_id
                && connection.session_id == binding.session_id
                && connection.updated.elapsed() < SNAPSHOT_LIFETIME
        }) else {
            return false;
        };
        let Some((profile, saved_browser)) =
            browser_destination(workspaces, saved_browsers, &binding.destination_id)
        else {
            return false;
        };
        let mut items = profile
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| saved_window_key(item) == binding.saved);
        let (Some((index, item)), None) = (items.next(), items.next()) else {
            return false;
        };
        is_browser_kind(item, connection.browser)
            && destinations.contains(&(profile.id.clone(), index, saved_browser))
    }) {
        return Some(LiveWriterConflict::SharedDestination);
    }
    let shared = state
        .snapshots
        .iter()
        .filter(|other| {
            other.client_id != snapshot.client_id
                && other.updated.elapsed() < SNAPSHOT_LIFETIME
                && client_live(state, &other.client_id)
        })
        .any(|other| {
            resolve_browser_targets(
                workspaces,
                saved_browsers,
                &state.config.opened,
                &state.config.browser_bindings,
                windows,
                other,
            )
            .iter()
            .any(|target| {
                destinations.contains(&(target.id.clone(), target.item_index, target.saved_browser))
            })
        });
    if shared {
        Some(LiveWriterConflict::SharedDestination)
    } else {
        None
    }
}

// A live snapshot may update several independent destinations, but never let
// two windows silently replace the same saved browser in one pass.
fn apply_live_snapshot(
    workspaces: &mut crate::workspaces::WorkspaceStore,
    saved_browsers: &mut crate::workspaces::WorkspaceStore,
    opened: &HashMap<String, Active>,
    bindings: &[BrowserBinding],
    windows: &[crate::workspaces::WindowInfo],
    snapshot: &Snapshot,
) -> Result<OwnedSnapshotResult, String> {
    apply_owned_snapshot(
        workspaces,
        saved_browsers,
        opened,
        bindings,
        windows,
        snapshot,
        None,
    )
}

fn apply_owned_snapshot(
    workspaces: &mut crate::workspaces::WorkspaceStore,
    saved_browsers: &mut crate::workspaces::WorkspaceStore,
    opened: &HashMap<String, Active>,
    bindings: &[BrowserBinding],
    windows: &[crate::workspaces::WindowInfo],
    snapshot: &Snapshot,
    only_window: Option<i64>,
) -> Result<OwnedSnapshotResult, String> {
    let targets: Vec<_> = resolve_browser_targets(
        workspaces,
        saved_browsers,
        opened,
        bindings,
        windows,
        snapshot,
    )
    .into_iter()
    .filter(|target| only_window.is_none_or(|id| snapshot.windows[target.extension_index].id == id))
    .collect();
    if only_window.is_none() {
        let mut destinations = HashSet::new();
        for target in &targets {
            if !destinations.insert((target.id.clone(), target.item_index, target.saved_browser)) {
                return Err("Two browser windows share this sync destination. Choose separate destinations or sync one window at a time.".into());
            }
        }
    }
    // Existing destinations with no configured browser settings cannot safely
    // inherit the sending browser's profile or silently default on restore.
    if targets.iter().any(|target| {
        let store = if target.saved_browser {
            &*saved_browsers
        } else {
            &*workspaces
        };
        store
            .profiles
            .iter()
            .find(|profile| profile.id == target.id)
            .and_then(|profile| profile.items.get(target.item_index))
            .is_some_and(|item| item.browser.is_none())
    }) {
        return Err(UNCONFIGURED_TARGET_BROWSER.into());
    }
    let mut changed_workspaces = HashSet::new();
    let mut changed_browsers = HashSet::new();
    let mut destinations = HashMap::new();
    for target in targets {
        let extension = &snapshot.windows[target.extension_index];
        if extension.tabs.is_empty() {
            continue;
        }
        let store = if target.saved_browser {
            &mut *saved_browsers
        } else {
            &mut *workspaces
        };
        let Some(profile) = store
            .profiles
            .iter_mut()
            .find(|profile| profile.id == target.id)
        else {
            continue;
        };
        let display_name =
            browser_destination_name(profile, target.item_index, target.saved_browser);
        let Some(item) = profile.items.get_mut(target.item_index) else {
            continue;
        };
        // An explicit choice updates tabs only; the saved profile and launch
        // settings remain unchanged, even across Firefox profiles.
        let Some(mut browser) = item.browser.clone() else {
            continue;
        };
        browser.tabs = extension.tabs.clone();
        browser.active_tab = extension.active_tab;
        if browser.validate().is_err() {
            continue;
        }
        destinations.insert(extension.id, (profile.id.clone(), display_name));
        let note_cleared = crate::workspaces::clear_browser_capture_note(item);
        if item.browser.as_ref() != Some(&browser) || note_cleared {
            item.browser = Some(browser);
            if target.saved_browser {
                changed_browsers.insert(target.id);
            } else {
                changed_workspaces.insert(target.id);
            }
        }
    }
    Ok((
        changed_workspaces.into_iter().collect(),
        changed_browsers.into_iter().collect(),
        destinations,
    ))
}

// A shortcut has no browser sender. Use only the most recently explicitly
// linked window, and recheck its destination and saved item after asking the
// extension for fresh tabs. Never fall back to a different linked window.
#[tauri::command]
pub async fn sync_last_linked_browser(app: AppHandle) -> Result<Option<String>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let runtime = app.state::<crate::Runtime>();
        let (binding, destination_name, item_revision, destination_version, generation) = {
            let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
            let bridge = app.state::<Bridge>();
            let state = bridge.state.lock().map_err(|e| e.to_string())?;
            let Some(binding) = state.config.browser_bindings.last().cloned() else {
                return Ok(None);
            };
            let workspaces = crate::workspaces::load(&app)?;
            let saved = crate::workspaces::load_saved_browsers(&app)?;
            let Some((profile, _)) = browser_destination(&workspaces, &saved, &binding.destination_id) else {
                return Ok(None);
            };
            let mut items = profile.items.iter().filter(|item| saved_window_key(item) == binding.saved);
            let (Some(item), None) = (items.next(), items.next()) else { return Ok(None) };
            let version = destination_revision(&state.config, &binding.destination_id)?
                .ok_or("The linked browser destination is no longer available.")?;
            (binding, profile.name.clone(), revision(item)?, version, state.ownership_generation)
        };
        let bridge = app.state::<Bridge>();
        let snapshots = bridge.capture_snapshots_for_client(&binding.client_id, binding.window_id)?;
        let Some(snapshot) = snapshot_for_binding(&snapshots.0, &binding) else {
            if snapshots.0.iter().any(|snapshot| snapshot.client_id == binding.client_id) {
                return Err(format!("The window linked to “{destination_name}” is no longer available. Open that saved group in the browser extension to link the current window, then try again."));
            }
            return Err("The linked browser did not respond. Make sure it is open and the Window Warp extension is connected, then try again.".into());
        };
        let request = Request {
            action: "sync-current".into(), browser: snapshot.browser,
            client_id: snapshot.client_id.clone(), session_id: snapshot.session_id.clone(),
            installation_id: String::new(), profile_path: snapshot.profile_path.clone(),
            profile_name: snapshot.profile_name.clone(), windows: snapshot.windows.clone(),
            request_id: String::new(), live: false, explicit: true, workspace_id: String::new(),
            item_index: None, window_id: Some(binding.window_id), name: String::new(),
            saved_browser_id: String::new(), expected_revision: item_revision,
            operation_id: String::new(), make_current: None, supports_focus: false,
            supports_targeted_snapshot: true, open_guard: false,
            expected_destination_id: Some(destination_version),
            native_window: None,
        };
        let result = sync_current_from_extension(&app, &request, &binding.client_id, Some(generation))?;
        result.get("destination").and_then(|value| value.as_str()).map(|name| Some(name.to_string()))
            .ok_or_else(|| "The browser sync did not report a destination.".into())
    }).await.map_err(|e| e.to_string())?
}

fn snapshot_for_binding<'a>(
    snapshots: &'a [Snapshot],
    binding: &BrowserBinding,
) -> Option<&'a Snapshot> {
    let mut matches = snapshots.iter().filter(|snapshot| {
        snapshot.client_id == binding.client_id
            && snapshot.session_id == binding.session_id
            && !snapshot.session_id.is_empty()
            && snapshot
                .windows
                .iter()
                .filter(|window| window.id == binding.window_id)
                .count()
                == 1
    });
    match (matches.next(), matches.next()) {
        (Some(snapshot), None) => Some(snapshot),
        _ => None,
    }
}

fn is_latest_link(
    bindings: &[BrowserBinding],
    client_id: &str,
    session_id: &str,
    window_id: i64,
) -> bool {
    bindings.last().is_some_and(|binding| {
        binding.client_id == client_id
            && binding.session_id == session_id
            && binding.window_id == window_id
    })
}

fn sync_current_from_extension(
    app: &AppHandle,
    request: &Request,
    client_id: &str,
    expected_generation: Option<u64>,
) -> Result<serde_json::Value, String> {
    let window = selected_extension_window(request)?;
    let runtime = app.state::<crate::Runtime>();
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then sync again.".into());
    }
    let windows = crate::platform::snapshot(app)?;
    let snapshot = Snapshot {
        client_id: client_id.to_string(),
        session_id: request.session_id.clone(),
        browser: request.browser,
        profile_path: request.profile_path.clone(),
        profile_name: request.profile_name.clone(),
        windows: request.windows.clone(),
        updated: Instant::now(),
    };
    let _guard = runtime
        .workspace_io
        .lock()
        .map_err(|error| error.to_string())?;
    if runtime.restoring.load(Ordering::SeqCst) {
        return Err("Wait for the workspace to finish opening, then sync again.".into());
    }
    let bridge = app.state::<Bridge>();
    let mut state = bridge.state.lock().map_err(|error| error.to_string())?;
    let require_latest_binding = expected_generation.is_some();
    if expected_generation.is_some_and(|generation| state.ownership_generation != generation) {
        return Err("Browser links changed while syncing. Press the shortcut again.".into());
    }
    if require_latest_binding
        && !is_latest_link(
            &state.config.browser_bindings,
            client_id,
            &snapshot.session_id,
            window.id,
        )
    {
        return Err("The last linked browser changed. Press the shortcut again to sync it.".into());
    }
    let mut workspaces = crate::workspaces::load(app)?;
    let mut saved = crate::workspaces::load_saved_browsers(app)?;
    if !request.expected_revision.is_empty() {
        check_sync_item_revision(
            &workspaces,
            &saved,
            &state.config,
            &windows,
            &snapshot,
            window.id,
            &request.expected_revision,
        )?;
    }
    let (changed_workspaces, changed_browsers, destinations) = apply_owned_snapshot(
        &mut workspaces,
        &mut saved,
        &state.config.opened,
        &state.config.browser_bindings,
        &windows,
        &snapshot,
        Some(window.id),
    )?;
    let destination = destinations.get(&window.id).cloned().ok_or(
        "This window has no unique saved destination. Choose a saved browser or workspace to sync.",
    )?;
    if require_latest_binding
        && state.config.browser_bindings.last().is_some_and(|binding| {
            has_other_live_item(
                &state,
                &destination.0,
                &binding.saved,
                client_id,
                window.id,
                Some(request.browser),
            )
        })
    {
        return Err("Another browser has live updates for this destination. Turn those updates off, then try the sync shortcut again.".into());
    }
    let current_revision = destination_revision(&state.config, &destination.0)?
        .ok_or("The current sync destination is no longer available.")?;
    confirm_sync_destination(
        &mut state,
        client_id,
        window.id,
        request.expected_destination_id.as_deref(),
        &destination,
        &current_revision,
    )?;
    if !changed_workspaces.is_empty() {
        crate::workspaces::save(app, &workspaces)?;
        for id in changed_workspaces {
            let _ = app.emit("warp-browser-updated", id);
        }
    }
    if !changed_browsers.is_empty() {
        crate::workspaces::save_saved_browsers(app, &saved)?;
        let _ = app.emit("warp-saved-browsers-updated", ());
    }
    state
        .live_destinations
        .entry(client_id.to_string())
        .or_default()
        .insert(window.id, destination.clone());
    Ok(serde_json::json!({"updated":1,"destination":destination.1}))
}

fn check_sync_item_revision(
    workspaces: &crate::workspaces::WorkspaceStore,
    saved: &crate::workspaces::WorkspaceStore,
    config: &Config,
    windows: &[crate::workspaces::WindowInfo],
    snapshot: &Snapshot,
    window_id: i64,
    expected: &str,
) -> Result<(), String> {
    let targets: Vec<_> = resolve_browser_targets(
        workspaces,
        saved,
        &config.opened,
        &config.browser_bindings,
        windows,
        snapshot,
    )
    .into_iter()
    .filter(|target| snapshot.windows[target.extension_index].id == window_id)
    .collect();
    let [target] = targets.as_slice() else {
        return Err("The current sync destination changed. Review it and try again.".into());
    };
    let (profile, _) = browser_destination(workspaces, saved, &target.id)
        .ok_or("The saved destination no longer exists.")?;
    let item = profile
        .items
        .get(target.item_index)
        .ok_or("The saved destination changed.")?;
    require_revision(item, expected)
}

fn confirm_sync_destination(
    state: &mut State,
    client_id: &str,
    window_id: i64,
    expected: Option<&str>,
    destination: &(String, String),
    current_revision: &str,
) -> Result<(), String> {
    if expected.is_some_and(|expected| expected != current_revision) {
        state
            .live_destinations
            .entry(client_id.to_string())
            .or_default()
            .insert(window_id, destination.clone());
        return Err("The current sync destination changed. Review it and try again.".into());
    }
    Ok(())
}

fn save_live_snapshot(
    app: &AppHandle,
    snapshot: &Snapshot,
) -> Result<HashMap<i64, (String, String)>, String> {
    let runtime = app.state::<crate::Runtime>();
    if runtime.restoring.load(Ordering::SeqCst) {
        return Ok(HashMap::new());
    }
    let bridge = app.state::<Bridge>();
    if snapshot.windows.is_empty() {
        let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
        if !client_live(&state, &snapshot.client_id) {
            return Err("Live tab sharing is off.".into());
        }
        cache_live_destinations(&mut state, &snapshot.client_id, HashMap::new());
        return Ok(HashMap::new());
    }
    let windows = crate::platform::snapshot(app)?;
    let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
    if runtime.restoring.load(Ordering::SeqCst) {
        return Ok(HashMap::new());
    }
    let mut state = bridge.state.lock().map_err(|e| e.to_string())?;
    if !client_live(&state, &snapshot.client_id) {
        return Err("Live tab sharing is off.".into());
    }
    if state.config.opened.is_empty() && state.config.browser_bindings.is_empty() {
        cache_live_destinations(&mut state, &snapshot.client_id, HashMap::new());
        return Ok(HashMap::new());
    }
    let mut workspaces = crate::workspaces::load(app)?;
    let mut saved_browsers = crate::workspaces::load_saved_browsers(app)?;
    match competing_live_writers(&state, snapshot, &windows, &workspaces, &saved_browsers) {
        Some(LiveWriterConflict::SharedDestination) => return Err("Two browser windows share this sync destination. Choose separate destinations or sync one window at a time.".into()),
        None => {}
    }
    let (changed_workspaces, changed_browsers, destinations) = apply_live_snapshot(
        &mut workspaces,
        &mut saved_browsers,
        &state.config.opened,
        &state.config.browser_bindings,
        &windows,
        snapshot,
    )?;
    if !changed_workspaces.is_empty() {
        crate::workspaces::save(app, &workspaces)?;
        for id in changed_workspaces {
            let _ = app.emit("warp-browser-updated", id);
        }
    }
    if !changed_browsers.is_empty() {
        crate::workspaces::save_saved_browsers(app, &saved_browsers)?;
        let _ = app.emit("warp-saved-browsers-updated", ());
    }
    // Publish the cache under the same ownership lock used to compute it.
    // A later workspace open then clears it rather than being followed by a
    // delayed cache write for the previous owner.
    cache_live_destinations(&mut state, &snapshot.client_id, destinations.clone());
    Ok(destinations)
}

fn cache_live_destinations(
    state: &mut State,
    client_id: &str,
    destinations: HashMap<i64, (String, String)>,
) {
    if destinations.is_empty() {
        state.live_destinations.remove(client_id);
    } else {
        state
            .live_destinations
            .insert(client_id.to_string(), destinations);
    }
}
pub(crate) fn same_path(left: &str, right: &str) -> bool {
    let left = fs::canonicalize(left).unwrap_or_else(|_| PathBuf::from(left));
    let right = fs::canonicalize(right).unwrap_or_else(|_| PathBuf::from(right));
    if cfg!(windows) {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    } else {
        left == right
    }
}
fn chromium_profile_name<'a>(
    profile: &'a serde_json::Value,
    entries: impl Iterator<Item = &'a serde_json::Value>,
) -> String {
    fn field<'a>(profile: &'a serde_json::Value, keys: &[&str]) -> &'a str {
        keys.iter()
            .find_map(|key| profile[*key].as_str().filter(|value| !value.is_empty()))
            .unwrap_or("")
    }
    let local = field(profile, &["enterprise_label", "name"]);
    let account = field(
        profile,
        &["gaia_given_name", "gaia_name", "oidc_identity_name"],
    );
    if account.is_empty() {
        return local.to_string();
    }
    if local.is_empty() || account.eq_ignore_ascii_case(local) {
        return account.to_string();
    }
    let default = profile["is_using_default_name"].as_bool().unwrap_or(false);
    let custom = !default || !field(profile, &["enterprise_label"]).is_empty();
    let duplicate = entries
        .filter(|other| !std::ptr::eq(*other, profile))
        .any(|other| {
            let other_account = field(
                other,
                &["gaia_given_name", "gaia_name", "oidc_identity_name"],
            );
            let other_local = field(other, &["enterprise_label", "name"]);
            other_account == account
                && (other_account.eq_ignore_ascii_case(other_local)
                    || other["is_using_default_name"].as_bool().unwrap_or(false))
        });
    if custom || duplicate {
        format!("{account} ({local})")
    } else {
        account.to_string()
    }
}
fn profiles(kind: BrowserKind) -> Vec<serde_json::Value> {
    if kind == BrowserKind::Firefox {
        return crate::firefox::profiles()
            .into_iter()
            .map(|p| serde_json::json!({"name":p.name,"path":p.path}))
            .collect();
    }
    let base = if cfg!(windows) {
        std::env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config"))
    };
    let Some(base) = base else {
        return vec![];
    };
    let roots: &[(&str, &str)] = if cfg!(windows) {
        &[
            ("Chrome", "Google/Chrome/User Data"),
            ("Edge", "Microsoft/Edge/User Data"),
            ("Brave", "BraveSoftware/Brave-Browser/User Data"),
            ("Chromium", "Chromium/User Data"),
        ]
    } else {
        &[
            ("Chrome", "google-chrome"),
            ("Chromium", "chromium"),
            ("Edge", "microsoft-edge"),
            ("Brave", "BraveSoftware/Brave-Browser"),
        ]
    };
    let mut result = Vec::new();
    for (label, relative) in roots {
        let root = base.join(relative);
        let file = root.join("Local State");
        if fs::metadata(&file)
            .map(|m| m.len() > 4 * 1024 * 1024)
            .unwrap_or(true)
        {
            continue;
        }
        let Some(value) = fs::read(&file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<serde_json::Value>(&bytes).ok())
        else {
            continue;
        };
        if let Some(entries) = value
            .pointer("/profile/info_cache")
            .and_then(|v| v.as_object())
        {
            for (directory, profile) in entries {
                let path = root.join(directory);
                if path.is_dir() {
                    let name = chromium_profile_name(profile, entries.values());
                    let name = if name.is_empty() {
                        "Unnamed profile"
                    } else {
                        &name
                    };
                    result.push(serde_json::json!({"name":format!("{label}: {name}"),"path":path}));
                }
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::Rect,
        workspaces::{LaunchSpec, WindowInfo},
    };

    #[test]
    fn opener_keeps_later_browser_selection_warnings_without_duplicates() {
        let result = |label: &str, warning: &str| RestoreResult {
            label: label.into(),
            restored: true,
            launched: false,
            error: None,
            warning: Some(warning.into()),
            target: None,
        };
        let results = [
            result("Editor", "Choose the sync destination again."),
            result("Browser", "Check the selected browser tab."),
            result("Other browser", "Check the selected browser tab."),
        ];
        let warning = restore_warnings(&results).unwrap();
        assert!(warning.contains("Choose the sync destination again."));
        assert_eq!(
            warning.matches("Check the selected browser tab.").count(),
            1
        );
    }

    #[test]
    fn opening_a_second_item_keeps_the_first_result_for_its_owner() {
        let now = Instant::now();
        let mut operations = ExtensionOperations::default();
        operations.start("firefox", "first".into(), now).unwrap();
        assert_eq!(
            operations.status("firefox", "first").unwrap()["done"],
            false
        );
        assert!(operations
            .start("firefox", "too-early".into(), now)
            .is_err());
        operations.finish(
            "firefox",
            "first",
            serde_json::json!({"done":true,"opened":1}),
            now,
        );
        operations.start("firefox", "second".into(), now).unwrap();
        assert_eq!(operations.status("firefox", "first").unwrap()["opened"], 1);
        assert!(operations.status("other-profile", "first").is_err());
        operations.finish(
            "firefox",
            "second",
            serde_json::json!({"done":true,"opened":2}),
            now,
        );
        assert_eq!(operations.status("firefox", "second").unwrap()["opened"], 2);
        operations.remove_client("firefox");
        assert!(operations.status("firefox", "first").is_err());
        assert!(operations.status("firefox", "second").is_err());
    }

    #[test]
    fn opener_capacity_never_evicts_an_unread_result() {
        let now = Instant::now();
        let mut operations = ExtensionOperations::default();
        for index in 0..MAX_EXTENSION_OPERATIONS {
            let id = index.to_string();
            operations.start("browser", id.clone(), now).unwrap();
            operations.finish(
                "browser",
                &id,
                serde_json::json!({"done":true,"opened":index}),
                now,
            );
        }
        assert!(operations.start("browser", "extra".into(), now).is_err());
        assert_eq!(operations.status("browser", "0").unwrap()["opened"], 0);
        operations.start("browser", "extra".into(), now).unwrap();
        assert_eq!(operations.status("browser", "1").unwrap()["opened"], 1);
        assert!(operations.status("browser", "0").is_err());
        operations.finish("browser", "extra", serde_json::json!({"done":true}), now);
        operations
            .start(
                "browser",
                "after-expiry".into(),
                now + EXTENSION_OPERATION_LIFETIME,
            )
            .unwrap();
        assert!(operations.status("browser", "1").is_err());
    }

    #[test]
    fn firefox_addon_url_defaults_to_the_published_listing() {
        assert_eq!(firefox_addon_url(None), DEFAULT_FIREFOX_ADDON_URL);
        assert_eq!(firefox_addon_url(Some("  ")), DEFAULT_FIREFOX_ADDON_URL);
        assert!(extension_setup_options().firefox_store_available);
        assert_eq!(
            firefox_addon_url(Some(" https://example.com/addon/ ")),
            "https://example.com/addon/"
        );
    }

    #[test]
    fn fixed_bridge_port_rotates_legacy_pairings_and_keeps_current_ones() {
        let old_token = "0123456789abcdef0123456789abcdef";
        let mut config = Config {
            port: 43210,
            token: old_token.into(),
            ..Default::default()
        };
        prepare_bridge_config(&mut config);
        assert_eq!(config.port, BRIDGE_PORT);
        assert_eq!(config.protocol_version, SECURE_PROTOCOL_VERSION);
        assert_ne!(config.token, old_token);
        assert_eq!(config.token.len(), 32);
        let current = config.token.clone();
        prepare_bridge_config(&mut config);
        assert_eq!(config.token, current);
        config.token = "invalid".into();
        prepare_bridge_config(&mut config);
        assert_ne!(config.token, "invalid");
        assert_eq!(config.token.len(), 32);
        // A plaintext-era configuration may already use the fixed port; it
        // still needs a new secret because its old one was sent over HTTP.
        let mut fixed_legacy = Config {
            port: BRIDGE_PORT,
            token: old_token.into(),
            ..Default::default()
        };
        prepare_bridge_config(&mut fixed_legacy);
        assert_ne!(fixed_legacy.token, old_token);
        assert_eq!(fixed_legacy.protocol_version, SECURE_PROTOCOL_VERSION);
        let renewed = fixed_legacy.token.clone();
        prepare_bridge_config(&mut fixed_legacy);
        assert_eq!(fixed_legacy.token, renewed);
    }

    #[test]
    fn aes_gcm_matches_the_nist_zero_key_known_answer() {
        let cipher = Aes128Gcm::new_from_slice(&[0; 16]).unwrap();
        let output = cipher
            .encrypt(Nonce::from_slice(&[0; 12]), &[0; 16][..])
            .unwrap();
        assert_eq!(
            output,
            decode_hex(
                "0388dace60b6a392f328c2b971b2fe78ab6e47d42cec13bdf53a67b21257bddf",
                32
            )
            .unwrap()
        );
    }

    fn secure_test_frame(
        secure: &SecureBridge,
        client: &str,
        challenge: &str,
        iv: &str,
        plaintext: &[u8],
    ) -> Vec<u8> {
        let nonce = decode_hex(iv, 12).unwrap();
        let aad = bridge_aad("request", client, challenge, None);
        let ciphertext = secure
            .cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad: aad.as_bytes(),
                },
            )
            .unwrap();
        serde_json::to_vec(&serde_json::json!({"action":"secure", "challenge":challenge, "iv":iv, "ciphertext":BASE64.encode(ciphertext)})).unwrap()
    }

    #[test]
    fn secure_exchange_authenticates_proof_payload_response_and_rejects_replay() {
        let token = "0123456789abcdef0123456789abcdef";
        let mut secure = SecureBridge::new(token).unwrap();
        let now = Instant::now();
        let client = "11".repeat(32);
        let hello = secure.challenge(&client, now).unwrap();
        let id = hello["challenge"].as_str().unwrap();
        let proof_iv = decode_hex(hello["iv"].as_str().unwrap(), 12).unwrap();
        let proof = BASE64.decode(hello["proof"].as_str().unwrap()).unwrap();
        let aad = bridge_aad("proof", &client, id, None);
        assert_eq!(
            secure
                .cipher
                .decrypt(
                    Nonce::from_slice(&proof_iv),
                    Payload {
                        msg: &proof,
                        aad: aad.as_bytes()
                    }
                )
                .unwrap(),
            PROOF_TEXT
        );
        let wrong = SecureBridge::new(&"ff".repeat(16)).unwrap();
        assert!(wrong
            .cipher
            .decrypt(
                Nonce::from_slice(&proof_iv),
                Payload {
                    msg: &proof,
                    aad: aad.as_bytes()
                }
            )
            .is_err());
        let stale_aad = bridge_aad("proof", &"22".repeat(32), id, None);
        assert!(secure
            .cipher
            .decrypt(
                Nonce::from_slice(&proof_iv),
                Payload {
                    msg: &proof,
                    aad: stale_aad.as_bytes()
                }
            )
            .is_err());

        let iv = "33".repeat(12);
        let frame = secure_test_frame(
            &secure,
            &client,
            id,
            &iv,
            br#"{"action":"poll","browser":"firefox"}"#,
        );
        let reply = secure
            .process(&frame, now, |plain| {
                assert_eq!(plain, br#"{"action":"poll","browser":"firefox"}"#);
                serde_json::json!({"ok":true})
            })
            .unwrap();
        let response_iv = decode_hex(reply["iv"].as_str().unwrap(), 12).unwrap();
        let response = BASE64
            .decode(reply["ciphertext"].as_str().unwrap())
            .unwrap();
        let response_aad = bridge_aad("response", &client, id, Some(&iv));
        let plaintext = secure
            .cipher
            .decrypt(
                Nonce::from_slice(&response_iv),
                Payload {
                    msg: &response,
                    aad: response_aad.as_bytes(),
                },
            )
            .unwrap();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&plaintext).unwrap(),
            serde_json::json!({"ok":true})
        );
        let other_aad = bridge_aad("response", &client, id, Some(&"44".repeat(12)));
        assert!(secure
            .cipher
            .decrypt(
                Nonce::from_slice(&response_iv),
                Payload {
                    msg: &response,
                    aad: other_aad.as_bytes()
                }
            )
            .is_err());
        assert!(secure
            .process(&frame, now, |_| panic!("replay reached handler"))
            .is_err());
        let mut restarted = SecureBridge::new(token).unwrap();
        assert!(restarted
            .process(&frame, now, |_| panic!("old challenge survived restart"))
            .is_err());
    }

    #[test]
    fn secure_challenges_are_bounded_expiring_and_only_consumed_after_authentication() {
        let mut secure = SecureBridge::new(&"aa".repeat(16)).unwrap();
        let now = Instant::now();
        let client = "ab".repeat(32);
        let hello = secure.challenge(&client, now).unwrap();
        let id = hello["challenge"].as_str().unwrap();
        let iv = "12".repeat(12);
        let mut tampered: serde_json::Value =
            serde_json::from_slice(&secure_test_frame(&secure, &client, id, &iv, b"{}")).unwrap();
        tampered["ciphertext"] = serde_json::Value::String(BASE64.encode([0u8; 18]));
        assert!(secure
            .process(&serde_json::to_vec(&tampered).unwrap(), now, |_| panic!(
                "tampering reached handler"
            ))
            .is_err());
        assert!(
            secure.challenges.contains_key(id),
            "invalid ciphertext does not consume a valid challenge"
        );
        let valid = secure_test_frame(&secure, &client, id, &iv, b"{}");
        assert!(secure
            .process(&valid, now + CHALLENGE_LIFETIME, |_| panic!(
                "expired challenge reached handler"
            ))
            .is_err());
        assert!(!secure.challenges.contains_key(id));
        assert!(secure.challenge("bad", now).is_err());
        for _ in 0..MAX_CHALLENGES {
            secure.challenge(&client, now).unwrap();
        }
        assert!(secure.challenge(&client, now).is_err());
        assert!(secure.challenge(&client, now + CHALLENGE_LIFETIME).is_ok());
    }

    #[test]
    fn secure_bridge_rejects_plaintext_and_oversized_input_before_dispatch() {
        let mut secure = SecureBridge::new(&"aa".repeat(16)).unwrap();
        let now = Instant::now();
        assert!(secure
            .process(
                br#"{"token":"old-secret","action":"poll","browser":"firefox"}"#,
                now,
                |_| panic!("plaintext reached handler")
            )
            .is_err());
        let client = "ab".repeat(32);
        let hello = secure.challenge(&client, now).unwrap();
        let id = hello["challenge"].as_str().unwrap();
        let oversized = "A".repeat(((MAX_PLAINTEXT + 16 + 2) / 3) * 4 + 4);
        assert!(secure.open(id, &"11".repeat(12), &oversized, now).is_err());
        assert!(secure.challenges.contains_key(id));
    }

    #[test]
    fn secure_plaintext_limit_accepts_boundary_and_consumes_oversized_authenticated_frames() {
        let mut secure = SecureBridge::new(&"aa".repeat(16)).unwrap();
        let now = Instant::now();
        let client = "ab".repeat(32);
        let hello = secure.challenge(&client, now).unwrap();
        let id = hello["challenge"].as_str().unwrap();
        let frame = secure_test_frame(
            &secure,
            &client,
            id,
            &"12".repeat(12),
            &vec![b'x'; MAX_PLAINTEXT],
        );
        assert!(frame.len() <= MAX_REQUEST);
        assert!(secure
            .process(&frame, now, |plain| {
                assert_eq!(plain.len(), MAX_PLAINTEXT);
                serde_json::json!({"ok":true})
            })
            .is_ok());
        let hello = secure.challenge(&client, now).unwrap();
        let id = hello["challenge"].as_str().unwrap();
        let oversized = secure_test_frame(
            &secure,
            &client,
            id,
            &"13".repeat(12),
            &vec![b'x'; MAX_PLAINTEXT + 1],
        );
        assert!(secure
            .process(&oversized, now, |_| panic!(
                "oversized plaintext reached handler"
            ))
            .is_err());
        assert!(!secure.challenges.contains_key(id));
    }

    #[test]
    fn an_unavailable_bridge_port_does_not_fall_back_to_another_port() {
        let occupied = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        let error = bind_bridge(port)
            .err()
            .expect("the occupied port must be rejected");
        assert!(error.contains(&port.to_string()));
    }

    #[test]
    fn matches_edge_multi_tab_titles_without_accepting_unrelated_prefixes() {
        assert!(title_matches(
            "Research and 1 more page - Profile 1 - Microsoft Edge",
            "Research"
        ));
        assert!(title_matches(
            "Research and 12 more pages — Microsoft Edge",
            "Research"
        ));
        assert!(!title_matches(
            "Research and updates - Microsoft Edge",
            "Research"
        ));
        assert!(!title_matches(
            "Research and 2 more pageant - Microsoft Edge",
            "Research"
        ));
    }

    #[test]
    fn connection_status_only_reports_recent_snapshots_while_bridge_is_running() {
        let mut state = State::default();
        state.connections.push(Connection {
            client_id: "fixture".into(),
            session_id: String::new(),
            browser: BrowserKind::Chromium,
            updated: Instant::now(),
            supports_focus: false,
        });
        assert!(!info(&state).chromium_connected);
        state.running = Some(Arc::new(AtomicBool::new(true)));
        assert!(info(&state).chromium_connected);
        assert!(!info(&state).firefox_connected);
        state.connections[0].updated = Instant::now() - Duration::from_secs(91);
        assert!(!info(&state).chromium_connected);
        state
            .running
            .as_ref()
            .unwrap()
            .store(false, Ordering::SeqCst);
        assert!(!info(&state).enabled);
    }

    #[test]
    fn chromium_names_match_displayed_account_and_custom_profile_names() {
        let entries = serde_json::json!([
            {"name":"Person 1", "gaia_given_name":"Alex", "is_using_default_name":true},
            {"name":"Work", "gaia_given_name":"Alex", "is_using_default_name":false},
            {"name":"Person 2", "gaia_given_name":"Sam", "is_using_default_name":true},
            {"name":"Offline"}
        ]);
        let values = entries.as_array().unwrap();
        assert_eq!(chromium_profile_name(&values[0], values.iter()), "Alex");
        assert_eq!(
            chromium_profile_name(&values[1], values.iter()),
            "Alex (Work)"
        );
        assert_eq!(chromium_profile_name(&values[2], values.iter()), "Sam");
        assert_eq!(chromium_profile_name(&values[3], values.iter()), "Offline");
        let duplicates = serde_json::json!([{"name":"Person 1","gaia_name":"Sam","is_using_default_name":true},{"name":"Person 2","gaia_name":"Sam","is_using_default_name":true}]);
        let values = duplicates.as_array().unwrap();
        assert_eq!(
            chromium_profile_name(&values[0], values.iter()),
            "Sam (Person 1)"
        );
        assert_eq!(
            chromium_profile_name(&values[1], values.iter()),
            "Sam (Person 2)"
        );
    }

    fn item(id: &str, title: &str, x: i32) -> WorkspaceItem {
        WorkspaceItem {
            label: title.into(),
            window: WindowInfo {
                id: id.into(),
                pid: 1,
                title: title.into(),
                class_name: String::new(),
                app_id: "chrome.exe".into(),
                desktop_id: String::new(),
                path: "chrome.exe".into(),
                rect: Rect {
                    x,
                    y: 0,
                    width: 800,
                    height: 600,
                },
                work_area: Rect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1080,
                },
                monitor: 1,
                monitor_name: String::new(),
                maximized_horizontal: false,
                maximized_vertical: false,
                fullscreen: false,
                minimized: false,
                active: false,
            },
            launch: LaunchSpec::default(),
            browser: None,
            terminal: None,
            capture_note: String::new(),
        }
    }

    #[test]
    fn extension_delete_requires_the_reviewed_item_and_matching_browser() {
        let mut browser_item = item("browser-window", "Browser", 0);
        browser_item.browser = Some(Browser {
            kind: BrowserKind::Firefox,
            profile_path: String::new(),
            profile_name: String::new(),
            tabs: vec![Tab {
                url: "https://example.test/".into(),
                title: "Example".into(),
            }],
            active_tab: 1,
        });
        let mut store = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![
                crate::workspaces::Workspace {
                    id: "first".into(),
                    name: "First".into(),
                    platform: String::new(),
                    items: vec![browser_item],
                },
                crate::workspaces::Workspace {
                    id: "second".into(),
                    name: "Second".into(),
                    platform: String::new(),
                    items: vec![item("other", "Other", 20)],
                },
            ],
        };
        let expected = revision(&store.profiles[0]).unwrap();
        assert!(delete_reviewed_extension_profile(
            &mut store,
            "first",
            "",
            Some(BrowserKind::Firefox)
        )
        .is_err());
        assert!(delete_reviewed_extension_profile(
            &mut store,
            "first",
            &expected,
            Some(BrowserKind::Chromium)
        )
        .is_err());
        store.profiles[0].name = "Changed".into();
        assert!(delete_reviewed_extension_profile(
            &mut store,
            "first",
            &expected,
            Some(BrowserKind::Firefox)
        )
        .is_err());
        assert_eq!(store.profiles.len(), 2);
        let current = revision(&store.profiles[0]).unwrap();
        delete_reviewed_extension_profile(
            &mut store,
            "first",
            &current,
            Some(BrowserKind::Firefox),
        )
        .unwrap();
        assert_eq!(store.profiles.len(), 1);
        let remaining = revision(&store.profiles[0]).unwrap();
        delete_reviewed_extension_profile(&mut store, "second", &remaining, None).unwrap();
        assert!(store.profiles.is_empty());
    }

    #[test]
    fn deleting_a_destination_forgets_only_its_sync_owners() {
        let active = |id: &str| Active {
            id: id.into(),
            targets: vec![],
            saved: vec![],
        };
        let mut config = Config::default();
        config.active.insert("desktop-a".into(), active("first"));
        config.active.insert("desktop-b".into(), active("second"));
        config.opened.insert("first".into(), active("first"));
        config.opened.insert("second".into(), active("second"));
        config.browser_bindings.push(test_browser_binding(
            "client",
            "session",
            1,
            "first",
            &item("one", "One", 0),
        ));
        config.browser_bindings.push(test_browser_binding(
            "client",
            "session",
            2,
            "second",
            &item("two", "Two", 0),
        ));
        assert!(forget_deleted_destination(&mut config, "first"));
        assert!(!config.active.contains_key("desktop-a"));
        assert!(!config.opened.contains_key("first"));
        assert_eq!(config.browser_bindings.len(), 1);
        assert_eq!(config.browser_bindings[0].destination_id, "second");
        assert!(config.active.contains_key("desktop-b"));
        assert!(config.opened.contains_key("second"));
        assert!(!forget_deleted_destination(&mut config, "first"));
    }
    fn snapshot() -> Snapshot {
        Snapshot {
            client_id: "fixture".into(),
            session_id: "session".into(),
            browser: BrowserKind::Chromium,
            profile_path: String::new(),
            profile_name: String::new(),
            updated: Instant::now(),
            windows: vec![ExtensionWindow {
                id: 1,
                title: "Example".into(),
                x: Some(10),
                y: Some(0),
                width: Some(800),
                height: Some(600),
                active_tab: 1,
                tabs: vec![Tab {
                    url: "https://example.test/".into(),
                    title: "Example".into(),
                }],
            }],
        }
    }

    #[test]
    fn saving_tabs_requires_a_reviewed_current_native_window() {
        let mut request: Request = serde_json::from_value(serde_json::json!({
            "action":"save-browser", "browser":"chromium", "sessionId":"session",
            "windowId":1, "windows":[{"id":1,"title":"Example","activeTab":1,
              "tabs":[{"url":"https://example.test/","title":"Example"}]}]
        }))
        .unwrap();
        let native = item("window-1", "Example - Google Chrome", 10).window;
        let mut edge = item("window-2", "Example - Microsoft Edge", 10).window;
        edge.app_id = "msedge.exe".into();
        edge.path = "msedge.exe".into();
        let mut minimized = native.clone();
        minimized.id = "minimized".into();
        minimized.minimized = true;
        let windows = vec![native.clone(), edge, minimized];
        let candidates = capture_candidates(&windows, &request).unwrap();
        assert_eq!(candidates.len(), 2);
        assert!(
            !serde_json::to_string(&candidates)
                .unwrap()
                .contains("Example"),
            "native page titles, including private ones, are not disclosed to the extension"
        );
        assert!(reviewed_capture_window(&windows, &request, &request.windows[0]).is_err());
        request.native_window = Some(NativeWindowSelection {
            id: candidates[0].id.clone(),
            pid: candidates[0].pid,
            revision: candidates[0].revision.clone(),
        });
        assert_eq!(
            reviewed_capture_window(&windows, &request, &request.windows[0])
                .unwrap()
                .id,
            native.id
        );
        let mut changed = native.clone();
        changed.path = "other-browser.exe".into();
        assert!(reviewed_capture_window(&[changed], &request, &request.windows[0]).is_err());
        request.session_id = "restarted".into();
        assert!(reviewed_capture_window(&windows, &request, &request.windows[0]).is_err());
        request.session_id = "session".into();
        let mut twin = native.clone();
        twin.id = "other-desktop-window".into();
        assert!(
            capture_candidates(&[native.clone(), twin.clone()], &request)
                .unwrap()
                .is_empty()
        );
        assert!(reviewed_capture_window(
            &[native.clone(), twin.clone()],
            &request,
            &request.windows[0]
        )
        .is_err());
        twin.rect.x += 100;
        assert_eq!(
            capture_candidates(&[native, twin], &request).unwrap().len(),
            2
        );
    }

    #[test]
    fn reviewed_browser_capture_uses_an_executable_for_native_tab_restore() {
        let mut captured = item("desktop-window", "Example", 10);
        captured.window.path = std::env::current_exe()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        captured.launch.kind = crate::workspaces::LaunchKind::DesktopEntry;
        captured.launch.program = "browser.desktop".into();
        configure_captured_browser_launch(&mut captured).unwrap();
        assert_eq!(
            captured.launch.kind,
            crate::workspaces::LaunchKind::Executable
        );
        assert_eq!(captured.launch.program, captured.window.path);
        for kind in [BrowserKind::Firefox, BrowserKind::Chromium] {
            let browser = Browser {
                kind,
                active_tab: 1,
                tabs: snapshot().windows[0].tabs.clone(),
                ..Default::default()
            };
            assert!(browser.launch_commands(&captured.launch, true).is_ok());
        }
        captured.window.path = String::new();
        assert!(configure_captured_browser_launch(&mut captured).is_err());
    }

    #[test]
    fn linked_workspace_updates_do_not_guess_from_titles_or_copy_sender_profiles() {
        let mut saved = item("edge", "Example", 10);
        saved.window.app_id = "msedge.exe".into();
        saved.window.path = "msedge.exe".into();
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            profile_path: "edge-profile".into(),
            profile_name: "Edge".into(),
            tabs: vec![Tab {
                url: "https://saved.test/".into(),
                title: String::new(),
            }],
            active_tab: 1,
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved.clone()],
        };
        let mut incoming = snapshot();
        incoming.profile_path = "chrome-profile".into();
        let mut state = State::default();
        assert!(
            linked_workspace_tab_updates(&workspace, &state, &[incoming.clone()])
                .0
                .is_empty()
        );
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 1, "work", &saved,
        ));
        let (updates, conflict) =
            linked_workspace_tab_updates(&workspace, &state, &[incoming.clone()]);
        assert!(!conflict);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].browser.tabs[0].url, "https://example.test/");
        assert_eq!(updates[0].browser.profile_path, "edge-profile");
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 2, "work", &saved,
        ));
        state.config.live_clients.insert("fixture".into(), true);
        let (updates, conflict) =
            linked_workspace_tab_updates(&workspace, &state, &[incoming.clone()]);
        assert!(updates.is_empty());
        assert!(conflict);
        let mut both = incoming.clone();
        let mut second_window = both.windows[0].clone();
        second_window.id = 2;
        second_window.tabs[0].url = "https://other-writer.test/".into();
        both.windows.push(second_window);
        let (updates, conflict) = linked_workspace_tab_updates(&workspace, &state, &[both.clone()]);
        assert!(updates.is_empty(), "neither competing writer may be chosen");
        assert!(
            conflict,
            "two responding linked writers still report the live conflict"
        );
        let mut unconfigured = workspace.clone();
        unconfigured.items[0].browser = None;
        assert!(!linked_workspace_tab_updates(&unconfigured, &state, &[both.clone()]).1);
        let mut wrong_kind = both.clone();
        wrong_kind.browser = BrowserKind::Firefox;
        assert!(!linked_workspace_tab_updates(&workspace, &state, &[wrong_kind]).1);

        let mut other_item = saved.clone();
        other_item.window.id = "other-item".into();
        let mut other_window = both.windows[0].clone();
        other_window.id = 3;
        other_window.tabs[0].url = "https://uncontested.test/".into();
        both.windows.push(other_window);
        state.config.browser_bindings.push(test_browser_binding(
            "fixture",
            "session",
            3,
            "work",
            &other_item,
        ));
        let mut partial = workspace.clone();
        partial.items.push(other_item);
        let (updates, conflict) = linked_workspace_tab_updates(&partial, &state, &[both]);
        assert!(conflict);
        assert_eq!(
            updates.len(),
            1,
            "an unrelated linked item can still update"
        );
        assert_eq!(updates[0].index, 1);
        assert_eq!(updates[0].browser.tabs[0].url, "https://uncontested.test/");

        let mut restarted = incoming;
        restarted.session_id = "restarted".into();
        assert!(
            linked_workspace_tab_updates(&workspace, &state, &[restarted])
                .0
                .is_empty()
        );
    }

    #[test]
    fn one_time_sync_requires_explicit_configuration_for_unknown_destination() {
        let mut target = item("edge", "Example", 10);
        target.window.app_id = "msedge.exe".into();
        let mut request: Request = serde_json::from_value(serde_json::json!({
            "action":"update-elsewhere", "browser":"chromium", "profilePath":"chrome-profile"
        }))
        .unwrap();
        request.expected_revision = revision(&target).unwrap();
        target.capture_note = "Existing launch warning".into();
        request.expected_revision = revision(&target).unwrap();
        assert_eq!(
            replace_target_tabs(&mut target, &request, &snapshot().windows[0]).unwrap_err(),
            UNCONFIGURED_TARGET_BROWSER
        );
        assert!(target.browser.is_none());
        assert_eq!(target.capture_note, "Existing launch warning");
    }

    #[test]
    fn configured_browser_kind_cannot_link_or_conflict_as_another_kind() {
        let mut saved = item("mixed", "Browser", 10);
        saved.window.app_id = "msedge.exe".into();
        saved.window.path = "C:/Firefox/firefox.exe".into();
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            active_tab: 1,
            tabs: snapshot().windows[0].tabs.clone(),
            ..Default::default()
        });
        assert!(is_browser_kind(&saved, BrowserKind::Firefox));
        assert!(target_browser_kind_matches(&saved, BrowserKind::Chromium));
        assert!(!target_browser_kind_matches(&saved, BrowserKind::Firefox));

        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved.clone()],
        };
        let mut state = State::default();
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 1, "work", &saved,
        ));
        state.config.browser_bindings.push(test_browser_binding(
            "firefox-client",
            "firefox-session",
            2,
            "work",
            &saved,
        ));
        state
            .config
            .live_clients
            .insert("firefox-client".into(), true);
        state.connections.push(Connection {
            client_id: "firefox-client".into(),
            session_id: "firefox-session".into(),
            browser: BrowserKind::Firefox,
            updated: Instant::now(),
            supports_focus: false,
        });
        let chrome = snapshot();
        let mut firefox = chrome.clone();
        firefox.client_id = "firefox-client".into();
        firefox.session_id = "firefox-session".into();
        firefox.browser = BrowserKind::Firefox;
        firefox.windows[0].id = 2;
        let snapshots = [chrome, firefox];
        let (updates, conflict) = linked_workspace_tab_updates(&workspace, &state, &snapshots);
        assert_eq!(updates.len(), 1);
        assert!(
            !conflict,
            "a confirmed different kind is not a writer for this item"
        );
        state.connections.clear();
        let (updates, conflict) = linked_workspace_tab_updates(&workspace, &state, &snapshots[..1]);
        assert_eq!(updates.len(), 1);
        assert!(
            !conflict,
            "a disconnected client cannot block updates indefinitely"
        );
    }

    #[test]
    fn sync_suggestions_require_two_distinct_urls_and_respect_browser_profiles() {
        let mut live = snapshot().windows.remove(0);
        live.tabs.push(Tab {
            url: "https://second.test/".into(),
            title: "Second".into(),
        });
        let mut candidate = item("one", "Research", 10);
        candidate.browser = Some(Browser {
            kind: BrowserKind::Firefox,
            profile_path: "profile-a".into(),
            tabs: live.tabs.clone(),
            active_tab: 1,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: std::env::consts::OS.into(),
            items: vec![candidate.clone()],
        };
        let saved = crate::workspaces::Workspace {
            id: "saved".into(),
            name: "Research".into(),
            platform: std::env::consts::OS.into(),
            items: vec![candidate],
        };
        let both = sync_suggestions(
            std::slice::from_ref(&workspace),
            std::slice::from_ref(&saved),
            BrowserKind::Firefox,
            "profile-a",
            &live,
        );
        assert_eq!(
            both.len(),
            2,
            "competing workspace and saved-browser matches remain visible"
        );
        assert!(both.iter().all(|candidate| candidate.overlap == 2));
        assert!(sync_suggestions(
            std::slice::from_ref(&workspace),
            &[],
            BrowserKind::Firefox,
            "profile-b",
            &live
        )
        .is_empty());
        assert!(sync_suggestions(
            std::slice::from_ref(&workspace),
            &[],
            BrowserKind::Chromium,
            "",
            &live
        )
        .is_empty());
        live.tabs[1] = live.tabs[0].clone();
        assert!(
            sync_suggestions(&[workspace], &[saved], BrowserKind::Firefox, "", &live).is_empty(),
            "duplicate URLs are not independent evidence"
        );
    }

    #[test]
    fn one_time_update_preserves_target_profile_and_rejects_stale_confirmation() {
        let mut target = item("saved", "Example - Google Chrome", 10);
        target.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            profile_path: "target-profile".into(),
            profile_name: "Target".into(),
            tabs: vec![Tab {
                url: "https://old.test/".into(),
                title: "Old".into(),
            }],
            active_tab: 1,
        });
        target.capture_note = crate::workspaces::BROWSER_CAPTURE_NOTE.into();
        let mut request: Request = serde_json::from_value(serde_json::json!({
            "token":"fixture", "action":"update-elsewhere", "browser":"chromium"
        }))
        .unwrap();
        request.profile_path = "source-profile".into();
        request.expected_revision = revision(&target).unwrap();
        let window = snapshot().windows.remove(0);
        replace_target_tabs(&mut target, &request, &window).unwrap();
        let browser = target.browser.as_ref().unwrap();
        assert_eq!(browser.profile_path, "target-profile");
        assert_eq!(browser.profile_name, "Target");
        assert_eq!(browser.tabs[0].url, "https://example.test/");
        assert!(
            target.capture_note.is_empty(),
            "successful tab sync clears the obsolete setup hint"
        );
        let changed = serde_json::to_value(&target).unwrap();
        assert!(replace_target_tabs(&mut target, &request, &window).is_err());
        assert_eq!(serde_json::to_value(&target).unwrap(), changed);
        request.expected_revision.clear();
        assert!(replace_target_tabs(&mut target, &request, &window).is_err());
        target.capture_note = format!(
            "{} Review the launch command.",
            crate::workspaces::BROWSER_CAPTURE_NOTE
        );
        request.expected_revision = revision(&target).unwrap();
        replace_target_tabs(&mut target, &request, &window).unwrap();
        assert_eq!(target.capture_note, "Review the launch command.");
        request.expected_revision = revision(&target).unwrap();
        replace_target_tabs(&mut target, &request, &window).unwrap();
        assert_eq!(target.capture_note, "Review the launch command.");
    }

    #[test]
    fn focus_capability_must_belong_to_the_saved_browser_profile() {
        let mut state = State {
            running: Some(Arc::new(AtomicBool::new(true))),
            ..Default::default()
        };
        state.connections.push(Connection {
            client_id: "fixture".into(),
            session_id: String::new(),
            browser: BrowserKind::Chromium,
            updated: Instant::now(),
            supports_focus: true,
        });
        let mut live = snapshot();
        live.profile_path = "/profiles/connected".into();
        live.profile_name = "Connected".into();
        state.snapshots.push(live);
        let bridge = Bridge {
            state: Arc::new(Mutex::new(state)),
            ..Default::default()
        };
        let mut browser = Browser {
            kind: BrowserKind::Chromium,
            profile_path: "/profiles/connected".into(),
            ..Default::default()
        };
        assert!(bridge.supports_tab_focus(&browser));
        browser.profile_path = "/profiles/unpaired".into();
        assert!(!bridge.supports_tab_focus(&browser));
        browser.profile_path.clear();
        browser.profile_name = "Connected".into();
        assert!(
            !bridge.supports_tab_focus(&browser),
            "profile names can be shared"
        );
        browser.profile_name.clear();
        assert!(!bridge.supports_tab_focus(&browser));
        bridge.state.lock().unwrap().connections[0].supports_focus = false;
        browser.profile_path = "/profiles/connected".into();
        assert!(!bridge.supports_tab_focus(&browser));
    }

    #[test]
    fn focus_preflight_can_discover_a_connected_profile_after_restart() {
        let bridge = Arc::new(Bridge::default());
        {
            let mut state = bridge.state.lock().unwrap();
            state.running = Some(Arc::new(AtomicBool::new(true)));
            state.connections.push(Connection {
                client_id: "fixture".into(),
                session_id: String::new(),
                browser: BrowserKind::Chromium,
                updated: Instant::now(),
                supports_focus: true,
            });
        }
        let browser = Browser {
            kind: BrowserKind::Chromium,
            profile_path: "/profiles/connected".into(),
            ..Default::default()
        };
        assert!(!bridge.supports_tab_focus(&browser));
        let worker_bridge = bridge.clone();
        let worker = std::thread::spawn(move || {
            worker_bridge.refresh_focus_profiles(&AtomicBool::new(false))
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut state = bridge.state.lock().unwrap();
            if !state.request_id.is_empty() {
                let mut live = snapshot();
                live.profile_path = "/profiles/connected".into();
                state.snapshots.push(live);
                state.awaiting.remove("fixture");
                break;
            }
            drop(state);
            assert!(Instant::now() < deadline, "focus preflight did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(worker.join().unwrap());
        assert!(bridge.supports_tab_focus(&browser));
        let other = Browser {
            profile_path: "/profiles/unpaired".into(),
            ..browser
        };
        assert!(!bridge.supports_tab_focus(&other));
    }

    #[test]
    fn focus_matching_uses_unique_titles_when_geometry_uses_different_dpi() {
        let target = item("target", "Example - Google Chrome", 10);
        let mut live = snapshot();
        live.windows[0].x = Some(3000);
        assert_eq!(match_focus_snapshot(&[target], &live), [(0, 0)]);
    }

    #[test]
    fn focus_matching_rejects_identical_titles_on_other_desktops() {
        let target = item("target", "Example - Google Chrome", 10);
        let other = item("other", "Example - Google Chrome", 10);
        let mut live = snapshot();
        let mut other_window = live.windows[0].clone();
        other_window.id = 2;
        live.windows.push(other_window);
        assert!(match_focus_snapshot(&[target, other], &live).is_empty());
    }

    #[test]
    fn focus_waits_for_a_new_browser_window_title_to_settle() {
        let mut saved = item("native", "Example - Google Chrome", 10);
        let tabs = vec![
            Tab {
                url: "https://example.test/".into(),
                title: "Example".into(),
            },
            Tab {
                url: "https://second.test/".into(),
                title: "Second".into(),
            },
        ];
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: tabs.clone(),
            active_tab: 2,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: std::env::consts::OS.into(),
            items: vec![saved.clone()],
        };
        let result = RestoreResult {
            label: "Browser".into(),
            restored: true,
            launched: true,
            error: None,
            warning: None,
            target: Some((saved.window.id.clone(), saved.window.pid)),
        };
        let mut live = snapshot();
        live.windows[0].tabs = tabs;
        let captured = CapturedSnapshots(vec![live.clone()]);
        let mut observations = 0;
        let pauses = std::cell::Cell::new(0);
        let plans = focus_plans_after_launch(
            &workspace,
            std::slice::from_ref(&result),
            &[0],
            &HashSet::from(["fixture".to_string()]),
            &captured,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(1),
            || {
                observations += 1;
                let mut native = saved.window.clone();
                if observations == 1 {
                    native.title = "Untitled - Google Chrome".into();
                }
                Some((vec![native], vec![saved.window.clone()]))
            },
            |_| pauses.set(pauses.get() + 1),
        );
        assert_eq!(observations, 2);
        assert_eq!(pauses.get(), 1);
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].2.window_id, 1);
        assert_eq!(plans[0].2.tab_index, 1);

        // Repeated observations must never choose between identical windows.
        let mut ambiguous = live.clone();
        let mut other = ambiguous.windows[0].clone();
        other.id = 2;
        ambiguous.windows.push(other);
        let ambiguous_capture = CapturedSnapshots(vec![ambiguous.clone()]);
        let mut attempts = 0;
        let plans = focus_plans_after_launch(
            &workspace,
            std::slice::from_ref(&result),
            &[0],
            &HashSet::from(["fixture".to_string()]),
            &ambiguous_capture,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(1),
            || {
                attempts += 1;
                Some((vec![saved.window.clone()], vec![saved.window.clone()]))
            },
            |_| {},
        );
        assert!(plans.is_empty());
        assert_eq!(attempts, 3);

        // A slow observation consumes the shared budget and is not retried.
        let mut slow_attempts = 0;
        let slow_pauses = std::cell::Cell::new(0);
        let plans = focus_plans_after_launch(
            &workspace,
            std::slice::from_ref(&result),
            &[0],
            &HashSet::from(["fixture".to_string()]),
            &ambiguous_capture,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_millis(100),
            || {
                slow_attempts += 1;
                std::thread::sleep(Duration::from_millis(150));
                Some((vec![saved.window.clone()], vec![saved.window.clone()]))
            },
            |_| slow_pauses.set(slow_pauses.get() + 1),
        );
        assert!(plans.is_empty());
        assert_eq!(slow_attempts, 1);
        assert_eq!(slow_pauses.get(), 0);

        // A title swap during capture must not redirect focus to another window.
        let mut swapped_live = live.clone();
        let mut other = swapped_live.windows[0].clone();
        other.id = 2;
        other.title = "Second".into();
        swapped_live.windows[0].tabs = vec![Tab {
            url: "https://different.test/".into(),
            title: "Example".into(),
        }];
        swapped_live.windows.push(other);
        let swapped_capture = CapturedSnapshots(vec![swapped_live]);
        let original_other = item("other", "Second - Google Chrome", 20).window;
        let mut after_target = saved.window.clone();
        after_target.title = "Second - Google Chrome".into();
        let mut after_other = original_other.clone();
        after_other.title = saved.window.title.clone();
        let plans = focus_plans_after_launch(
            &workspace,
            std::slice::from_ref(&result),
            &[0],
            &HashSet::from(["fixture".to_string()]),
            &swapped_capture,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(1),
            || {
                Some((
                    vec![saved.window.clone(), original_other.clone()],
                    vec![after_target.clone(), after_other.clone()],
                ))
            },
            |_| {},
        );
        assert!(plans.is_empty());

        // Even stable but stale native titles cannot disambiguate two windows
        // that both contain the selected URL.
        let mut stale_live = live.clone();
        stale_live.windows[0].title = "Second".into();
        let mut stale_other = live.windows[0].clone();
        stale_other.id = 2;
        stale_live.windows.push(stale_other);
        let stale_capture = CapturedSnapshots(vec![stale_live]);
        let plans = focus_plans_after_launch(
            &workspace,
            std::slice::from_ref(&result),
            &[0],
            &HashSet::from(["fixture".to_string()]),
            &stale_capture,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_secs(1),
            || {
                Some((
                    vec![saved.window.clone(), original_other.clone()],
                    vec![saved.window.clone(), original_other.clone()],
                ))
            },
            |_| {},
        );
        assert!(plans.is_empty());

        // A missing second target must not discard a valid first target when
        // too little time remains for another observation.
        let mut two_windows = workspace.clone();
        let mut missing = saved.clone();
        missing.window.id = "missing".into();
        two_windows.items.push(missing);
        let missing_result = RestoreResult {
            label: "Missing".into(),
            restored: true,
            launched: true,
            error: None,
            warning: None,
            target: Some(("missing".into(), saved.window.pid)),
        };
        let short_pause = std::cell::Cell::new(0);
        let plans = focus_plans_after_launch(
            &two_windows,
            &[result, missing_result],
            &[0, 1],
            &HashSet::from(["fixture".to_string()]),
            &captured,
            &AtomicBool::new(false),
            Instant::now() + Duration::from_millis(100),
            || Some((vec![saved.window.clone()], vec![saved.window.clone()])),
            |_| short_pause.set(short_pause.get() + 1),
        );
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].0, 0);
        assert_eq!(short_pause.get(), 0);
    }

    #[test]
    fn focus_matching_does_not_assign_another_windows_saved_tabs_to_the_target() {
        let mut target = item("target", "Example - Google Chrome", 10);
        let saved_tabs = vec![
            Tab {
                url: "https://example.test/".into(),
                title: "Example".into(),
            },
            Tab {
                url: "https://second.test/".into(),
                title: "Second".into(),
            },
        ];
        target.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: saved_tabs.clone(),
            active_tab: 2,
            ..Default::default()
        });
        let other = item("other", "Example - Google Chrome", 1010);
        let mut live = snapshot();
        live.windows[0].tabs = vec![Tab {
            url: "https://different.test/".into(),
            title: "Example".into(),
        }];
        let mut other_window = live.windows[0].clone();
        other_window.id = 2;
        other_window.x = Some(1010);
        other_window.tabs = saved_tabs;
        live.windows.push(other_window);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: std::env::consts::OS.into(),
            items: vec![target.clone()],
        };
        let result = RestoreResult {
            label: "Browser".into(),
            restored: true,
            launched: false,
            error: None,
            warning: None,
            target: Some((target.window.id.clone(), target.window.pid)),
        };
        let captured = CapturedSnapshots(vec![live]);
        assert!(focus_plans(
            &workspace,
            std::slice::from_ref(&result),
            &[target.window.clone(), other.window],
            &captured,
            &HashSet::from(["fixture".to_string()]),
        )
        .is_empty());
        assert!(
            focus_plans(
                &workspace,
                &[result],
                &[target.window],
                &captured,
                &HashSet::from(["fixture".to_string()]),
            )
            .is_empty(),
            "an extra extension window is ambiguous even if native enumeration missed it"
        );
    }

    #[test]
    fn focus_rejects_stale_distinct_titles_that_point_to_another_window() {
        let mut target = item("target", "Example - Google Chrome", 10);
        let tabs = vec![
            Tab {
                url: "https://example.test/".into(),
                title: "Example".into(),
            },
            Tab {
                url: "https://second.test/".into(),
                title: "Second".into(),
            },
        ];
        target.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: tabs.clone(),
            active_tab: 2,
            ..Default::default()
        });
        let other = item("other", "Second - Google Chrome", 1010);
        let mut live = snapshot();
        // The target has already changed title. The other window now has its
        // old title and, coincidentally, the selected saved URL.
        live.windows[0].title = "Second".into();
        live.windows[0].tabs = vec![Tab {
            url: "https://different.test/".into(),
            title: "Second".into(),
        }];
        let mut wrong = live.windows[0].clone();
        wrong.id = 2;
        wrong.title = "Example".into();
        wrong.tabs = tabs;
        live.windows.push(wrong);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: std::env::consts::OS.into(),
            items: vec![target.clone()],
        };
        let result = RestoreResult {
            label: "Browser".into(),
            restored: true,
            launched: false,
            error: None,
            warning: None,
            target: Some((target.window.id.clone(), target.window.pid)),
        };
        assert!(focus_plans(
            &workspace,
            &[result],
            &[target.window, other.window],
            &CapturedSnapshots(vec![live]),
            &HashSet::from(["fixture".to_string()]),
        )
        .is_empty());
    }

    #[test]
    fn cancelling_focus_snapshot_does_not_wait_for_another_request() {
        let bridge = Arc::new(Bridge::default());
        let guard = bridge.snapshot_request.lock().unwrap();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_bridge = bridge.clone();
        let worker_cancelled = cancelled.clone();
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            worker_bridge.capture_focus_snapshots(&worker_cancelled);
            done.send(()).unwrap();
        });
        cancelled.store(true, Ordering::Relaxed);
        assert!(finished.recv_timeout(Duration::from_secs(2)).is_ok());
        drop(guard);
        worker.join().unwrap();
    }

    #[test]
    fn cancelling_an_active_focus_snapshot_clears_its_request() {
        let bridge = Arc::new(Bridge::default());
        {
            let mut state = bridge.state.lock().unwrap();
            state.running = Some(Arc::new(AtomicBool::new(true)));
            state.connections.push(Connection {
                client_id: "fixture".into(),
                session_id: String::new(),
                browser: BrowserKind::Chromium,
                updated: Instant::now(),
                supports_focus: true,
            });
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_bridge = bridge.clone();
        let worker_cancelled = cancelled.clone();
        let (done, finished) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            worker_bridge.capture_focus_snapshots(&worker_cancelled);
            done.send(()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        while bridge.state.lock().unwrap().request_id.is_empty() {
            assert!(Instant::now() < deadline, "snapshot request did not start");
            std::thread::sleep(Duration::from_millis(10));
        }
        cancelled.store(true, Ordering::Relaxed);
        assert!(finished.recv_timeout(Duration::from_secs(2)).is_ok());
        worker.join().unwrap();
        assert!(bridge.state.lock().unwrap().request_id.is_empty());
    }

    #[test]
    fn focusing_a_saved_tab_requires_a_unique_matching_window_and_profile() {
        let mut saved = item("native", "Example - Google Chrome", 10);
        let tabs = vec![
            Tab {
                url: "https://example.test/".into(),
                title: "Example".into(),
            },
            Tab {
                url: "https://second.test/".into(),
                title: "Second".into(),
            },
        ];
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: tabs.clone(),
            active_tab: 2,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: std::env::consts::OS.into(),
            items: vec![saved.clone()],
        };
        let result = RestoreResult {
            label: "Browser".into(),
            restored: true,
            launched: false,
            error: None,
            warning: None,
            target: Some((saved.window.id.clone(), saved.window.pid)),
        };
        let mut live = snapshot();
        live.windows[0].tabs = tabs;
        let capable = HashSet::from(["fixture".to_string()]);
        let plans = focus_plans(
            &workspace,
            std::slice::from_ref(&result),
            std::slice::from_ref(&saved.window),
            &CapturedSnapshots(vec![live.clone()]),
            &capable,
        );
        assert_eq!(plans.len(), 1);
        assert_eq!(plans[0].2.window_id, 1);
        assert_eq!(plans[0].2.tab_index, 1);
        assert_eq!(
            plans[0].2.expected_urls,
            ["https://example.test/", "https://second.test/"]
        );

        let mut other = live.clone();
        other.client_id = "other".into();
        let both = HashSet::from(["fixture".to_string(), "other".to_string()]);
        assert!(focus_plans(
            &workspace,
            std::slice::from_ref(&result),
            std::slice::from_ref(&saved.window),
            &CapturedSnapshots(vec![live.clone(), other]),
            &both
        )
        .is_empty());
        let mut wrong_profile = workspace.clone();
        wrong_profile.items[0]
            .browser
            .as_mut()
            .unwrap()
            .profile_path = "saved-profile".into();
        live.profile_path = "different-profile".into();
        assert!(focus_plans(
            &wrong_profile,
            &[result],
            &[saved.window],
            &CapturedSnapshots(vec![live]),
            &capable
        )
        .is_empty());
    }

    #[test]
    fn focus_acknowledgements_are_scoped_to_the_requested_client_and_expire() {
        let mut state = State::default();
        state.focus_pending.insert(
            "right".into(),
            vec![FocusCommand {
                id: "one".into(),
                window_id: 7,
                tab_index: 0,
                expected_urls: vec!["https://one.test/".into()],
            }],
        );
        assert!(record_focus_result(&mut state, "other", "one", true).is_err());
        assert!(!state.focus_results.contains_key("one"));
        record_focus_result(&mut state, "right", "one", true).unwrap();
        assert_eq!(state.focus_results.get("one"), Some(&true));
        assert!(record_focus_result(&mut state, "right", "one", true).is_err());
    }

    #[test]
    fn a_live_cache_write_cannot_follow_a_new_owner() {
        let state = Arc::new(Mutex::new(State::default()));
        let (cached_tx, cached_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let writer_state = state.clone();
        let writer = std::thread::spawn(move || {
            let mut state = writer_state.lock().unwrap();
            cache_live_destinations(
                &mut state,
                "client",
                HashMap::from([(7, ("a".into(), "A".into()))]),
            );
            cached_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        cached_rx.recv().unwrap();
        let owner_state = state.clone();
        let owner = std::thread::spawn(move || {
            let mut state = owner_state.lock().unwrap();
            remember_opened_for_state(
                &mut state,
                Active {
                    id: "b".into(),
                    targets: vec![],
                    saved: vec![],
                },
            );
        });
        release_tx.send(()).unwrap();
        writer.join().unwrap();
        owner.join().unwrap();
        let state = state.lock().unwrap();
        assert!(state.config.opened.contains_key("b"));
        assert!(state.live_destinations.is_empty());
    }

    #[test]
    fn a_changed_owner_invalidates_old_labels_and_rejects_a_stale_sync() {
        let saved = item("saved", "Example", 10);
        let active = |id: &str| Active {
            id: id.into(),
            targets: vec![Some(("open".into(), 1))],
            saved: vec![saved_window_key(&saved)],
        };
        let mut state = State::default();
        let old_revision = revision(&active("workspace-a")).unwrap();
        let new_revision = revision(&active("workspace-b")).unwrap();
        remember_opened_for_state(&mut state, active("workspace-a"));
        state
            .live_destinations
            .entry("client".into())
            .or_default()
            .insert(7, ("workspace-a".into(), "Workspace A".into()));

        remember_opened_for_state(&mut state, active("workspace-b"));
        assert!(state.live_destinations.is_empty());
        assert!(state.config.opened["workspace-a"].targets[0].is_none());
        let current = ("workspace-b".into(), "Workspace B".into());
        assert!(confirm_sync_destination(
            &mut state,
            "client",
            7,
            Some(&old_revision),
            &current,
            &new_revision
        )
        .is_err());
        assert_eq!(state.live_destinations["client"][&7], current);
        assert!(confirm_sync_destination(
            &mut state,
            "client",
            7,
            Some(&new_revision),
            &current,
            &new_revision
        )
        .is_ok());
    }

    #[test]
    fn relinking_within_a_workspace_moves_the_claim_and_changes_the_sync_revision() {
        let first = item("saved-a", "Example", 10);
        let mut second = item("saved-b", "Example", 10);
        second.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            active_tab: 1,
            ..Default::default()
        });
        let owner = Active {
            id: "work".into(),
            targets: vec![Some(("open".into(), 1)), None],
            saved: vec![saved_window_key(&first), saved_window_key(&second)],
        };
        let mut config = Config::default();
        config.opened.insert("work".into(), owner);
        let previous_revision = destination_revision(&config, "work").unwrap().unwrap();
        remember_browser_binding(
            &mut config,
            BrowserBinding {
                client_id: "fixture".into(),
                session_id: "session".into(),
                window_id: 1,
                destination_id: "work".into(),
                saved: saved_window_key(&second),
            },
        );
        let new_revision = destination_revision(&config, "work").unwrap().unwrap();
        assert_ne!(previous_revision, new_revision);
        assert_eq!(
            config.opened["work"].targets[0],
            Some(("open".into(), 1)),
            "geometry must not mutate another inferred owner"
        );
        let mut store = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![crate::workspaces::Workspace {
                id: "work".into(),
                name: "Work".into(),
                platform: std::env::consts::OS.into(),
                items: vec![first, second],
            }],
        };
        let mut saved = crate::workspaces::WorkspaceStore::default();
        let (changed, _, destinations) = apply_owned_snapshot(
            &mut store,
            &mut saved,
            &config.opened,
            &config.browser_bindings,
            &[item("open", "Example", 10).window],
            &snapshot(),
            Some(1),
        )
        .unwrap();
        assert_eq!(changed, vec!["work"]);
        assert!(destinations.contains_key(&1));
        assert!(store.profiles[0].items[0].browser.is_none());
        assert_eq!(
            store.profiles[0].items[1].browser.as_ref().unwrap().tabs[0].url,
            "https://example.test/"
        );
        let mut state = State::default();
        assert!(confirm_sync_destination(
            &mut state,
            "client",
            1,
            Some(&previous_revision),
            &destinations[&1],
            &new_revision
        )
        .is_err());
    }

    fn test_browser_binding(
        client: &str,
        session: &str,
        window: i64,
        destination: &str,
        saved: &WorkspaceItem,
    ) -> BrowserBinding {
        BrowserBinding {
            client_id: client.into(),
            session_id: session.into(),
            window_id: window,
            destination_id: destination.into(),
            saved: saved_window_key(saved),
        }
    }

    #[test]
    fn saved_browser_refresh_prefers_an_exact_live_extension_binding() {
        let mut saved = item("old-native-window", "Saved", 0);
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            profile_path: "original-profile".into(),
            profile_name: "Original".into(),
            tabs: vec![Tab {
                url: "https://old.test/".into(),
                title: String::new(),
            }],
            active_tab: 1,
        });
        let incoming = snapshot();
        let binding = test_browser_binding("fixture", "session", 1, "saved", &saved);
        let result = tabs_for_linked_saved_browser(
            std::slice::from_ref(&incoming),
            std::slice::from_ref(&binding),
            "saved",
            &saved,
        )
        .unwrap()
        .unwrap();
        assert_eq!(result.0.tabs[0].url, "https://example.test/");
        assert_eq!(result.0.profile_path, "original-profile");
        assert_eq!(result.1, "fixture");
        assert_eq!(result.2, 1);
        let mut restarted = incoming.clone();
        restarted.session_id = "new-session".into();
        assert!(
            tabs_for_linked_saved_browser(&[restarted], &[binding.clone()], "saved", &saved)
                .unwrap()
                .is_none()
        );
        let mut duplicate = incoming.clone();
        duplicate.windows[0].id = 2;
        let second = test_browser_binding("fixture", "session", 2, "saved", &saved);
        assert!(tabs_for_linked_saved_browser(
            &[incoming, duplicate],
            &[binding, second],
            "saved",
            &saved
        )
        .is_err());
    }

    #[test]
    fn hotkey_link_requires_the_current_unique_browser_session_and_last_link() {
        let saved = item("window", "Saved", 0);
        let first = test_browser_binding("fixture", "session", 1, "saved", &saved);
        let incoming = snapshot();
        assert!(snapshot_for_binding(std::slice::from_ref(&incoming), &first).is_some());
        let mut restarted = incoming.clone();
        restarted.session_id = "new-session".into();
        assert!(snapshot_for_binding(&[restarted], &first).is_none());
        assert!(snapshot_for_binding(&[incoming.clone(), incoming], &first).is_none());
        assert!(is_latest_link(
            std::slice::from_ref(&first),
            "fixture",
            "session",
            1
        ));
        let second = test_browser_binding("other", "session", 2, "other-saved", &saved);
        assert!(!is_latest_link(&[first, second], "fixture", "session", 1));
    }

    #[test]
    fn targeted_snapshot_waits_for_the_linked_browser_not_another_profile() {
        let bridge = Arc::new(Bridge::default());
        {
            let mut state = bridge.state.lock().unwrap();
            state.running = Some(Arc::new(AtomicBool::new(true)));
            state.connections.push(Connection {
                client_id: "other".into(),
                session_id: "other-session".into(),
                browser: BrowserKind::Chromium,
                updated: Instant::now(),
                supports_focus: false,
            });
        }
        let worker = bridge.clone();
        let (sent, done) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            worker.request_snapshots_cancellable(
                Duration::from_secs(2),
                true,
                None,
                Some(("fixture", 1)),
            );
            sent.send(()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let mut state = bridge.state.lock().unwrap();
            if !state.request_id.is_empty() {
                assert!(pending_snapshot_request(&mut state, "other").is_empty());
                assert!(!pending_snapshot_request(&mut state, "fixture").is_empty());
                break;
            }
            drop(state);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(done.recv_timeout(Duration::from_millis(200)).is_err());
        {
            let mut state = bridge.state.lock().unwrap();
            state.snapshots.push(snapshot());
            state.awaiting.remove("fixture");
        }
        done.recv_timeout(Duration::from_secs(1)).unwrap();
        thread.join().unwrap();
        let state = bridge.state.lock().unwrap();
        assert!(state.request_target.is_none());
        assert_eq!(state.snapshots[0].client_id, "fixture");
    }

    #[test]
    fn targeted_request_requires_a_capable_extension() {
        let mut state = State::default();
        state.request_id = "request".into();
        state.request_target = Some("fixture".into());
        state.request_window = Some(7);
        assert!(pending_snapshot_for_poll(&mut state, "other", false).is_empty());
        assert!(!state.request_unsupported);
        assert!(pending_snapshot_for_poll(&mut state, "fixture", false).is_empty());
        assert!(state.request_unsupported);
        assert!(!state.awaiting.contains("fixture"));
        state.request_unsupported = false;
        assert_eq!(
            pending_snapshot_for_poll(&mut state, "fixture", true),
            "request"
        );
        assert!(state.awaiting.contains("fixture"));
    }

    #[test]
    fn ownership_generation_detects_a_link_changed_away_and_back() {
        let saved = item("native", "Browser", 0);
        let mut state = State::default();
        let mut first = state.config.clone();
        first.browser_bindings.push(test_browser_binding(
            "fixture", "session", 1, "work", &saved,
        ));
        commit_opened_config(&mut state, first.clone());
        let version = destination_revision(&state.config, "work").unwrap();
        let generation = state.ownership_generation;
        let mut second = first.clone();
        second.browser_bindings[0].destination_id = "other".into();
        commit_opened_config(&mut state, second);
        commit_opened_config(&mut state, first);
        assert_eq!(
            destination_revision(&state.config, "work").unwrap(),
            version
        );
        assert_ne!(state.ownership_generation, generation);
    }

    #[test]
    fn competing_live_writers_are_compared_per_browser_item() {
        let first = item("first", "One", 0);
        let second = item("second", "Two", 0);
        let mut state = State::default();
        state.config.live_clients.insert("fixture".into(), true);
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 1, "work", &first,
        ));
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 2, "work", &second,
        ));
        assert!(!has_other_live_item(
            &state,
            "work",
            &saved_window_key(&first),
            "fixture",
            1,
            None
        ));
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 3, "work", &first,
        ));
        assert!(has_other_live_item(
            &state,
            "work",
            &saved_window_key(&first),
            "fixture",
            1,
            None
        ));
    }

    #[test]
    fn workspace_auto_sync_uses_only_fresh_explicit_browser_bindings() {
        let mut saved = item("native", "Browser", 0);
        saved.window.app_id = "firefox.exe".into();
        saved.launch.args = vec!["--custom".into()];
        saved.browser = Some(Browser {
            kind: BrowserKind::Firefox,
            profile_path: "profile-a".into(),
            profile_name: "A".into(),
            tabs: vec![Tab {
                url: "https://saved.test/".into(),
                title: String::new(),
            }],
            active_tab: 1,
        });
        let profile = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved.clone()],
        };
        let original = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![profile.clone()],
        };
        let empty = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![],
        };
        let mut capture = profile.clone();
        capture.items[0].browser.as_mut().unwrap().tabs[0].url =
            "https://stale-recovery.test/".into();
        let mut incoming = snapshot();
        incoming.browser = BrowserKind::Firefox;
        incoming.windows[0].tabs[0].url = "https://live.test/".into();
        let mut state = State::default();
        let mut result = original.clone();
        assert!(!apply_verified_workspace_capture(
            &mut result,
            &empty,
            &state,
            &[incoming.clone()],
            "work",
            &capture
        ));
        state.config.browser_bindings.push(test_browser_binding(
            "fixture", "session", 1, "work", &saved,
        ));
        let mut restarted = incoming.clone();
        restarted.session_id = "new-session".into();
        assert!(!apply_verified_workspace_capture(
            &mut result,
            &empty,
            &state,
            &[restarted],
            "work",
            &capture
        ));
        assert!(!apply_verified_workspace_capture(
            &mut result,
            &empty,
            &state,
            &[incoming.clone(), incoming.clone()],
            "work",
            &capture
        ));
        assert_eq!(
            result.profiles[0].items[0].browser.as_ref().unwrap().tabs[0].url,
            "https://saved.test/"
        );
        let mut moved = capture.clone();
        moved.items[0].window.rect.x = 400;
        assert!(!apply_verified_workspace_capture(
            &mut result,
            &empty,
            &state,
            std::slice::from_ref(&incoming),
            "work",
            &moved
        ));
        assert!(apply_verified_workspace_capture(
            &mut result,
            &empty,
            &state,
            &[incoming],
            "work",
            &capture
        ));
        let item = &result.profiles[0].items[0];
        assert_eq!(
            item.browser.as_ref().unwrap().tabs[0].url,
            "https://live.test/"
        );
        assert_eq!(item.window.rect.x, 0);
        assert_eq!(item.launch.args, ["--custom"]);
    }

    #[test]
    fn sync_binding_is_per_browser_window_and_preserves_the_saved_profile() {
        let make_item = |id: &str, profile: &str| {
            let mut saved = item(id, "Saved", 0);
            saved.window.app_id = "firefox.desktop".into();
            saved.browser = Some(Browser {
                kind: BrowserKind::Firefox,
                profile_path: profile.into(),
                profile_name: "Original".into(),
                tabs: vec![Tab {
                    url: "https://original.test/".into(),
                    title: "Original".into(),
                }],
                active_tab: 1,
            });
            saved
        };
        let first = make_item("a", "profile-a");
        let second = make_item("b", "profile-b");
        let mut saved = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![
                crate::workspaces::Workspace {
                    id: "a".into(),
                    name: "A".into(),
                    platform: String::new(),
                    items: vec![first.clone()],
                },
                crate::workspaces::Workspace {
                    id: "b".into(),
                    name: "B".into(),
                    platform: String::new(),
                    items: vec![second.clone()],
                },
            ],
        };
        let mut config = Config::default();
        remember_browser_binding(
            &mut config,
            test_browser_binding("fixture", "session", 1, "a", &first),
        );
        remember_browser_binding(
            &mut config,
            test_browser_binding("fixture", "session", 1, "b", &second),
        );
        remember_browser_binding(
            &mut config,
            test_browser_binding("fixture", "session", 2, "a", &first),
        );
        assert_eq!(config.browser_bindings.len(), 2);
        let mut incoming = snapshot();
        incoming.browser = BrowserKind::Firefox;
        incoming.profile_path = "other-profile".into();
        let mut other = incoming.windows[0].clone();
        other.id = 2;
        other.tabs[0].url = "https://second.test/".into();
        incoming.windows.push(other);
        let mut workspaces = crate::workspaces::WorkspaceStore::default();
        let (_, changed, destinations) = apply_owned_snapshot(
            &mut workspaces,
            &mut saved,
            &config.opened,
            &config.browser_bindings,
            &[],
            &incoming,
            Some(1),
        )
        .unwrap();
        assert_eq!(changed, vec!["b"]);
        assert_eq!(destinations[&1].1, "B");
        assert_eq!(
            saved.profiles[1].items[0]
                .browser
                .as_ref()
                .unwrap()
                .profile_path,
            "profile-b"
        );
        assert_eq!(
            saved.profiles[0].items[0].browser.as_ref().unwrap().tabs[0].url,
            "https://original.test/"
        );
        let (_, changed, destinations) = apply_owned_snapshot(
            &mut workspaces,
            &mut saved,
            &config.opened,
            &config.browser_bindings,
            &[],
            &incoming,
            Some(2),
        )
        .unwrap();
        assert_eq!(changed, vec!["a"]);
        assert_eq!(destinations[&2].1, "A");
        assert_eq!(
            saved.profiles[0].items[0]
                .browser
                .as_ref()
                .unwrap()
                .profile_path,
            "profile-a"
        );
        saved.profiles[0].items[0].capture_note = format!(
            "{} Review the launch command.",
            crate::workspaces::BROWSER_CAPTURE_NOTE
        );
        let (_, changed, _) = apply_owned_snapshot(
            &mut workspaces,
            &mut saved,
            &config.opened,
            &config.browser_bindings,
            &[],
            &incoming,
            Some(2),
        )
        .unwrap();
        assert_eq!(changed, vec!["a"], "note-only cleanup must be persisted");
        assert_eq!(
            saved.profiles[0].items[0].capture_note,
            "Review the launch command."
        );
    }

    #[test]
    fn sync_binding_does_not_survive_a_reused_window_id_in_a_new_browser_session() {
        let saved_item = item("saved", "Example", 10);
        let saved = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![crate::workspaces::Workspace {
                id: "saved".into(),
                name: "Saved".into(),
                platform: String::new(),
                items: vec![saved_item.clone()],
            }],
        };
        let mut config = Config::default();
        remember_browser_binding(
            &mut config,
            test_browser_binding("fixture", "old-session", 1, "saved", &saved_item),
        );
        let workspaces = crate::workspaces::WorkspaceStore::default();
        let mut incoming = snapshot();
        incoming.session_id = "new-session".into();
        assert!(resolve_browser_targets(
            &workspaces,
            &saved,
            &config.opened,
            &config.browser_bindings,
            &[],
            &incoming
        )
        .is_empty());
        incoming.session_id = "old-session".into();
        assert_eq!(
            resolve_browser_targets(
                &workspaces,
                &saved,
                &config.opened,
                &config.browser_bindings,
                &[],
                &incoming
            )
            .len(),
            1
        );
    }

    #[test]
    fn sync_binding_rejects_competing_live_writers_across_browser_profiles() {
        let mut saved_item = item("saved", "Example", 10);
        saved_item.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            active_tab: 1,
            ..Default::default()
        });
        let mut saved = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![crate::workspaces::Workspace {
                id: "saved".into(),
                name: "Saved".into(),
                platform: String::new(),
                items: vec![saved_item.clone()],
            }],
        };
        let workspaces = crate::workspaces::WorkspaceStore::default();
        let mut state = State::default();
        let first_id = scoped_client_id("cloned-profile", "one");
        let second_id = scoped_client_id("cloned-profile", "two");
        remember_browser_binding(
            &mut state.config,
            test_browser_binding(&first_id, "one", 1, "saved", &saved_item),
        );
        remember_browser_binding(
            &mut state.config,
            test_browser_binding(&second_id, "two", 2, "saved", &saved_item),
        );
        state.config.live_clients.insert(first_id.clone(), true);
        state.config.live_clients.insert(second_id.clone(), true);
        let mut first = snapshot();
        first.client_id = first_id.clone();
        first.session_id = "one".into();
        let mut second = snapshot();
        second.client_id = second_id;
        second.session_id = "two".into();
        second.windows[0].id = 2;
        state.snapshots.push(first.clone());
        assert_eq!(
            competing_live_writers(&state, &second, &[], &workspaces, &saved),
            Some(LiveWriterConflict::SharedDestination)
        );
        state.snapshots[0].updated = Instant::now() - std::time::Duration::from_secs(121);
        state.connections.push(Connection {
            client_id: first_id.clone(),
            session_id: "one".into(),
            browser: BrowserKind::Chromium,
            updated: Instant::now(),
            supports_focus: false,
        });
        assert_eq!(
            competing_live_writers(&state, &second, &[], &workspaces, &saved),
            Some(LiveWriterConflict::SharedDestination),
            "an idle but connected profile is still a competing live writer"
        );
        state.config.live_clients.insert(first_id, false);
        assert_eq!(
            competing_live_writers(&state, &second, &[], &workspaces, &saved),
            None
        );
        let mut same_client = first.clone();
        same_client.client_id = "first".into();
        same_client.windows.push(first.windows[0].clone());
        same_client.windows[1].id = 2;
        let mut config = Config::default();
        remember_browser_binding(
            &mut config,
            test_browser_binding("first", "one", 1, "saved", &saved_item),
        );
        remember_browser_binding(
            &mut config,
            test_browser_binding("first", "one", 2, "saved", &saved_item),
        );
        let mut spaces = workspaces.clone();
        assert!(apply_live_snapshot(
            &mut spaces,
            &mut saved,
            &config.opened,
            &config.browser_bindings,
            &[],
            &same_client
        )
        .unwrap_err()
        .contains("Two browser windows"));
        assert!(saved.profiles[0].items[0]
            .browser
            .as_ref()
            .unwrap()
            .tabs
            .is_empty());
        assert!(apply_owned_snapshot(
            &mut spaces,
            &mut saved,
            &config.opened,
            &config.browser_bindings,
            &[],
            &same_client,
            Some(1)
        )
        .is_ok());
    }

    #[test]
    fn sync_binding_status_needs_no_tabs_and_rejects_an_old_session() {
        let saved_item = item("saved", "Example", 10);
        let saved = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![crate::workspaces::Workspace {
                id: "saved".into(),
                name: "Saved".into(),
                platform: String::new(),
                items: vec![saved_item.clone()],
            }],
        };
        let mut config = Config::default();
        remember_browser_binding(
            &mut config,
            test_browser_binding("fixture", "session", 1, "saved", &saved_item),
        );
        let mut request: Request = serde_json::from_value(serde_json::json!({"action":"status", "browser":"chromium", "sessionId":"session", "windowId":1,
            "windows":[{"id":1,"title":"","activeTab":0,"tabs":[]}]})).unwrap();
        let workspaces = crate::workspaces::WorkspaceStore::default();
        assert_eq!(
            status_destination(&request, "fixture", &[], &config, &workspaces, &saved),
            Some(("saved".into(), "Saved".into()))
        );
        request.session_id = "new-session".into();
        assert!(
            status_destination(&request, "fixture", &[], &config, &workspaces, &saved).is_none()
        );
    }

    #[test]
    fn sync_binding_ignores_an_unbound_idle_window() {
        let saved_item = item("saved", "Example", 10);
        let other_item = item("other-saved", "Other", 1010);
        let saved = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![
                crate::workspaces::Workspace {
                    id: "saved".into(),
                    name: "Saved".into(),
                    platform: String::new(),
                    items: vec![saved_item.clone()],
                },
                crate::workspaces::Workspace {
                    id: "other".into(),
                    name: "Other".into(),
                    platform: String::new(),
                    items: vec![other_item.clone()],
                },
            ],
        };
        let workspaces = crate::workspaces::WorkspaceStore::default();
        let mut state = State::default();
        state.config.opened.insert(
            "saved".into(),
            Active {
                id: "saved".into(),
                targets: vec![Some(("native".into(), 1))],
                saved: vec![saved_window_key(&saved_item)],
            },
        );
        remember_browser_binding(
            &mut state.config,
            test_browser_binding("second", "two", 2, "saved", &saved_item),
        );
        state.config.live_clients.insert("first".into(), true);
        state.config.live_clients.insert("second".into(), true);
        let mut current = snapshot();
        current.client_id = "second".into();
        current.session_id = "two".into();
        current.windows[0].id = 2;
        state.connections.push(Connection {
            client_id: "first".into(),
            session_id: "one".into(),
            browser: BrowserKind::Chromium,
            updated: Instant::now(),
            supports_focus: false,
        });
        let windows = vec![item("native", "Example", 10).window];
        assert_eq!(
            competing_live_writers(&state, &current, &windows, &workspaces, &saved),
            None
        );
        remember_browser_binding(
            &mut state.config,
            test_browser_binding("first", "one", 1, "other", &other_item),
        );
        assert_eq!(
            competing_live_writers(&state, &current, &windows, &workspaces, &saved),
            None
        );
    }

    #[test]
    fn sync_elsewhere_warns_only_for_another_live_window() {
        let mut state = State::default();
        let first = scoped_client_id("profile", "session-a");
        let other = scoped_client_id("profile", "session-b");
        state.config.live_clients.insert(first.clone(), true);
        state.config.live_clients.insert(other.clone(), true);
        let saved = item("saved", "Example", 10);
        remember_browser_binding(
            &mut state.config,
            test_browser_binding(&first, "session-a", 7, "saved", &saved),
        );
        assert!(!has_other_live_destination(
            &state,
            "saved",
            &first,
            Some(7)
        ));
        assert!(has_other_live_destination(&state, "saved", &first, Some(8)));
        remember_browser_binding(
            &mut state.config,
            test_browser_binding(&other, "session-b", 7, "saved", &saved),
        );
        state.connections.push(Connection {
            client_id: other.clone(),
            session_id: "session-b".into(),
            browser: BrowserKind::Chromium,
            updated: Instant::now(),
            supports_focus: false,
        });
        state.live_destinations.clear(); // Linking a different window clears this cache.
        assert!(has_other_live_destination(&state, "saved", &first, Some(7)));
        state.config.live_clients.insert(other, false);
        assert!(!has_other_live_destination(
            &state,
            "saved",
            &first,
            Some(7)
        ));
    }

    #[test]
    fn suggested_sync_rejects_a_saved_item_changed_after_linking() {
        let saved_item = item("saved", "Example", 10);
        let mut saved = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![crate::workspaces::Workspace {
                id: "saved".into(),
                name: "Saved".into(),
                platform: String::new(),
                items: vec![saved_item.clone()],
            }],
        };
        let mut config = Config::default();
        remember_browser_binding(
            &mut config,
            test_browser_binding("fixture", "session", 1, "saved", &saved_item),
        );
        let expected = revision(&saved_item).unwrap();
        let spaces = crate::workspaces::WorkspaceStore::default();
        assert!(
            check_sync_item_revision(&spaces, &saved, &config, &[], &snapshot(), 1, &expected)
                .is_ok()
        );
        saved.profiles[0].items[0].label = "Edited by another window".into();
        assert!(
            check_sync_item_revision(&spaces, &saved, &config, &[], &snapshot(), 1, &expected)
                .is_err()
        );
    }

    #[test]
    fn workspace_sync_destination_names_the_browser_item() {
        let one = item("one", "Research", 10);
        let two = item("two", "Email", 900);
        let mut profile = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: String::new(),
            items: vec![one, two],
        };
        assert_eq!(
            browser_destination_name(&profile, 0, false),
            "Work / Research"
        );
        assert_eq!(browser_destination_name(&profile, 1, false), "Work / Email");
        assert_eq!(browser_destination_name(&profile, 0, true), "Work");
        profile.items[1].label = "Research".into();
        profile.items.push(item("three", "Research (1)", 1500));
        assert_eq!(
            browser_destination_name(&profile, 0, false),
            "Work / 1. Research"
        );
        assert_eq!(
            browser_destination_name(&profile, 1, false),
            "Work / 2. Research"
        );
        assert_eq!(
            browser_destination_name(&profile, 2, false),
            "Work / 3. Research (1)"
        );
    }

    #[test]
    fn live_tabs_update_only_the_workspace_that_owns_each_open_window() {
        let old = Browser {
            kind: BrowserKind::Chromium,
            profile_path: String::new(),
            profile_name: String::new(),
            tabs: vec![Tab {
                url: "https://saved.test/".into(),
                title: "Saved".into(),
            }],
            active_tab: 1,
        };
        let mut first = item("saved-a", "First", 10);
        first.browser = Some(old.clone());
        let mut second = item("saved-b", "Second", 910);
        second.browser = Some(old.clone());
        let copy = first.clone();
        let profile = |id: &str, item: WorkspaceItem| crate::workspaces::Workspace {
            id: id.into(),
            name: id.into(),
            platform: std::env::consts::OS.into(),
            items: vec![item],
        };
        let mut workspaces = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![
                profile("work", first.clone()),
                profile("home", second.clone()),
                profile("copy", copy),
            ],
        };
        let mut browsers = crate::workspaces::WorkspaceStore::default();
        let mut current_first = item("open-a", "Example", 10).window;
        let current_second = item("open-b", "Other", 910).window;
        current_first.pid = 11;
        let opened = HashMap::from([
            (
                "work".into(),
                Active {
                    id: "work".into(),
                    targets: vec![Some(("open-a".into(), 11))],
                    saved: vec![saved_window_key(&first)],
                },
            ),
            (
                "home".into(),
                Active {
                    id: "home".into(),
                    targets: vec![Some(("open-b".into(), 1))],
                    saved: vec![saved_window_key(&second)],
                },
            ),
        ]);
        let mut incoming = snapshot();
        incoming.windows[0].tabs.push(Tab {
            url: "https://new.test/".into(),
            title: "New".into(),
        });
        incoming.windows.push(ExtensionWindow {
            id: 2,
            title: "Other".into(),
            x: Some(910),
            y: Some(0),
            width: Some(800),
            height: Some(600),
            active_tab: 1,
            tabs: vec![Tab {
                url: "https://home.test/".into(),
                title: "Home".into(),
            }],
        });
        let windows = vec![current_first.clone(), current_second.clone()];
        let bindings = vec![
            test_browser_binding("fixture", "session", 1, "work", &first),
            test_browser_binding("fixture", "session", 2, "home", &second),
        ];
        let mut single = workspaces.clone();
        let mut single_browsers = browsers.clone();
        let (changed, _, selected) = apply_owned_snapshot(
            &mut single,
            &mut single_browsers,
            &opened,
            &bindings,
            &windows,
            &incoming,
            Some(1),
        )
        .unwrap();
        assert_eq!(changed, vec!["work"]);
        assert_eq!(selected.len(), 1);
        assert_eq!(
            single.profiles[0].items[0]
                .browser
                .as_ref()
                .unwrap()
                .tabs
                .len(),
            2
        );
        assert_eq!(
            single.profiles[1].items[0].browser.as_ref().unwrap(),
            &old,
            "syncing one browser leaves the other owned window untouched"
        );
        let mut ambiguous = incoming.clone();
        let mut duplicate = ambiguous.windows[0].clone();
        duplicate.id = 3;
        ambiguous.windows.push(duplicate);
        let mut untouched = workspaces.clone();
        let (_, _, selected) = apply_owned_snapshot(
            &mut untouched,
            &mut single_browsers,
            &opened,
            &bindings,
            &windows,
            &ambiguous,
            Some(1),
        )
        .unwrap();
        assert_eq!(
            selected.len(),
            1,
            "an explicit window binding is unaffected by an unrelated same-title window"
        );
        let (changed, _, destinations) = apply_live_snapshot(
            &mut workspaces,
            &mut browsers,
            &opened,
            &bindings,
            &windows,
            &incoming,
        )
        .unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(
            destinations.get(&1).map(|(_, name)| name.as_str()),
            Some("work")
        );
        assert_eq!(
            destinations.get(&2).map(|(_, name)| name.as_str()),
            Some("home")
        );
        assert_eq!(
            workspaces.profiles[0].items[0]
                .browser
                .as_ref()
                .unwrap()
                .tabs
                .len(),
            2
        );
        assert_eq!(
            workspaces.profiles[1].items[0]
                .browser
                .as_ref()
                .unwrap()
                .tabs[0]
                .url,
            "https://home.test/"
        );
        assert_eq!(
            workspaces.profiles[2].items[0].browser.as_ref().unwrap(),
            &old,
            "an unopened copy stays unchanged"
        );

        incoming.windows[0].tabs.remove(1);
        apply_live_snapshot(
            &mut workspaces,
            &mut browsers,
            &opened,
            &bindings,
            &windows,
            &incoming,
        )
        .unwrap();
        assert_eq!(
            workspaces.profiles[0].items[0]
                .browser
                .as_ref()
                .unwrap()
                .tabs
                .len(),
            1,
            "closing a tab updates its owner"
        );
        incoming.windows.clear();
        apply_live_snapshot(
            &mut workspaces,
            &mut browsers,
            &opened,
            &bindings,
            &[],
            &incoming,
        )
        .unwrap();
        assert_eq!(
            workspaces.profiles[0].items[0]
                .browser
                .as_ref()
                .unwrap()
                .tabs
                .len(),
            1,
            "closing a browser retains its last tabs"
        );
    }

    #[test]
    fn live_tabs_never_guess_between_identical_windows_or_owners() {
        let first = item("saved-a", "Example", 10);
        let second = item("saved-b", "Example", 10);
        let profile = |id: &str, item: WorkspaceItem| crate::workspaces::Workspace {
            id: id.into(),
            name: id.into(),
            platform: std::env::consts::OS.into(),
            items: vec![item],
        };
        let mut store = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![
                profile("first", first.clone()),
                profile("second", second.clone()),
            ],
        };
        let mut browsers = crate::workspaces::WorkspaceStore::default();
        let owners = HashMap::from([
            (
                "first".into(),
                Active {
                    id: "first".into(),
                    targets: vec![Some(("one".into(), 1))],
                    saved: vec![saved_window_key(&first)],
                },
            ),
            (
                "second".into(),
                Active {
                    id: "second".into(),
                    targets: vec![Some(("two".into(), 1))],
                    saved: vec![saved_window_key(&second)],
                },
            ),
        ]);
        let windows = vec![
            item("one", "Example", 10).window,
            item("two", "Example", 10).window,
        ];
        let (changed, _, destinations) = apply_live_snapshot(
            &mut store,
            &mut browsers,
            &owners,
            &[],
            &windows,
            &snapshot(),
        )
        .unwrap();
        assert!(changed.is_empty());
        assert!(destinations.is_empty());
        assert!(store.profiles.iter().all(|p| p.items[0].browser.is_none()));
        let mut config = Config::default();
        remember_opened(&mut config, owners["first"].clone());
        let mut replacement = owners["second"].clone();
        replacement.targets[0] = Some(("one".into(), 1));
        remember_opened(&mut config, replacement);
        assert!(
            config.opened["first"].targets[0].is_none(),
            "opening a different workspace transfers that window's ownership"
        );
    }

    #[test]
    fn recycled_native_window_identity_cannot_infer_a_sync_owner() {
        for kind in [BrowserKind::Firefox, BrowserKind::Chromium] {
            let mut saved = item("saved", "Example", 10);
            let executable = if kind == BrowserKind::Firefox {
                "firefox.exe"
            } else {
                "chrome.exe"
            };
            saved.window.app_id = executable.into();
            saved.window.path = executable.into();
            saved.browser = Some(Browser {
                kind,
                tabs: vec![Tab {
                    url: "https://saved.test/".into(),
                    title: "Saved".into(),
                }],
                active_tab: 1,
                ..Default::default()
            });
            let mut live = snapshot();
            live.browser = kind;
            let mut recycled = saved.window.clone();
            recycled.id = "old-native-id".into();
            let owner = Active {
                id: "saved".into(),
                targets: vec![Some((recycled.id.clone(), recycled.pid))],
                saved: vec![saved_window_key(&saved)],
            };
            let mut store = crate::workspaces::WorkspaceStore {
                version: 1,
                profiles: vec![crate::workspaces::Workspace {
                    id: "saved".into(),
                    name: "Saved".into(),
                    platform: String::new(),
                    items: vec![saved.clone()],
                }],
            };
            let mut browsers = crate::workspaces::WorkspaceStore::default();
            let (_, _, destinations) = apply_live_snapshot(
                &mut store,
                &mut browsers,
                &HashMap::from([("saved".into(), owner)]),
                &[],
                &[recycled],
                &live,
            )
            .unwrap();
            assert!(
                destinations.is_empty(),
                "a matching recycled native ID and PID cannot establish ownership"
            );
            assert_eq!(store.profiles[0].items[0].browser, saved.browser);
        }
    }

    #[test]
    fn a_reused_workspace_browser_invalidates_old_bindings_before_restore() {
        let mut firefox = item("f", "Example", 10);
        firefox.window.app_id = "firefox.exe".into();
        firefox.window.path = "firefox.exe".into();
        let chrome = item("c", "Other", 20);
        let mut profile = crate::workspaces::Workspace {
            id: "new-workspace".into(),
            name: "New".into(),
            platform: String::new(),
            items: vec![firefox.clone()],
        };
        let mut config = Config::default();
        remember_browser_binding(
            &mut config,
            test_browser_binding("firefox-client", "session", 1, "old", &firefox),
        );
        remember_browser_binding(
            &mut config,
            test_browser_binding("chrome-client", "session", 2, "other", &chrome),
        );
        let connections = vec![
            Connection {
                client_id: "firefox-client".into(),
                session_id: "session".into(),
                browser: BrowserKind::Firefox,
                updated: Instant::now(),
                supports_focus: false,
            },
            Connection {
                client_id: "chrome-client".into(),
                session_id: "session".into(),
                browser: BrowserKind::Chromium,
                updated: Instant::now(),
                supports_focus: false,
            },
        ];
        profile.items[0].launch.new_window = true;
        assert!(!invalidate_bindings_for_restore(
            &mut config,
            &connections,
            &profile
        ));
        profile.items[0].launch.new_window = false;
        assert!(invalidate_bindings_for_restore(
            &mut config,
            &connections,
            &profile
        ));
        assert_eq!(config.browser_bindings.len(), 1);
        assert_eq!(config.browser_bindings[0].client_id, "chrome-client");
    }

    #[test]
    fn firefox_capture_requires_profile_proof_even_after_another_window_closes() {
        let mut one = item("one", "Example - Mozilla Firefox", 10);
        one.window.app_id = "firefox.exe".into();
        one.window.path = "firefox.exe".into();
        let mut two = one.clone();
        two.window.id = "two".into();
        two.window.pid = 2;
        two.window.rect.x = 1200;
        let mut s = snapshot();
        s.browser = BrowserKind::Firefox;
        assert!(
            match_focus_snapshot(&[one.clone(), two.clone()], &s).is_empty(),
            "different DPI coordinates cannot break a same-title tie"
        );
        assert!(!capture_firefox_profile_is_safe(&s, 2, |_, _| true));
        s.profile_path = "/profiles/work".into();
        assert!(!capture_firefox_profile_is_safe(&s, 2, |_, _| false));
        assert!(capture_firefox_profile_is_safe(
            &s,
            2,
            |_, selected| selected == "/profiles/work"
        ));
    }

    #[test]
    fn live_tabs_follow_reordered_items_and_independent_saved_browsers() {
        let mut browser = item("saved-browser", "Example", 10);
        browser.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            active_tab: 1,
            ..Default::default()
        });
        let other = item("saved-other", "Other", 910);
        let profile = crate::workspaces::Workspace {
            id: "saved".into(),
            name: "Research".into(),
            platform: std::env::consts::OS.into(),
            items: vec![other.clone(), browser.clone()],
        };
        let owner = Active {
            id: "saved".into(),
            targets: vec![Some(("open-browser".into(), 1)), None],
            saved: vec![saved_window_key(&browser), saved_window_key(&other)],
        };
        let mut workspaces = crate::workspaces::WorkspaceStore::default();
        let mut browsers = crate::workspaces::WorkspaceStore {
            version: 1,
            profiles: vec![profile],
        };
        let (_, changed, destinations) = apply_live_snapshot(
            &mut workspaces,
            &mut browsers,
            &HashMap::from([("saved".into(), owner)]),
            &[test_browser_binding(
                "fixture", "session", 1, "saved", &browser,
            )],
            &[item("open-browser", "Example", 10).window],
            &snapshot(),
        )
        .unwrap();
        assert_eq!(changed, vec!["saved"]);
        assert_eq!(
            destinations.get(&1).map(|(_, name)| name.as_str()),
            Some("Research")
        );
        assert!(browsers.profiles[0].items[0].browser.is_none());
        assert_eq!(
            browsers.profiles[0].items[1].browser.as_ref().unwrap().tabs[0].url,
            "https://example.test/"
        );
    }
    #[test]
    fn workspace_open_locations_only_use_tracked_live_windows() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let saved = item("saved", "Captured window", 10);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved.clone()],
        };
        let desktop = |id: &str| VirtualDesktop {
            id: id.into(),
            name: id.into(),
        };
        let snapshot = DesktopSnapshot {
            current: Some(desktop("here")),
            windows: vec![
                LocatedWindow {
                    window: saved.window.clone(),
                    desktops: vec![desktop("elsewhere")],
                },
                LocatedWindow {
                    window: item("opened", "Workspace window", 10).window,
                    desktops: vec![desktop("here")],
                },
            ],
        };
        assert!(
            locations_for_workspace_with_saved(&workspace, &HashMap::new(), &snapshot, false)
                .is_empty()
        );
        assert_eq!(
            locations_for_workspace(&workspace, &HashMap::new(), &snapshot)[0]
                .summary
                .id,
            "elsewhere"
        );
        let active = Active {
            id: "work".into(),
            targets: vec![Some(("opened".into(), 1))],
            saved: vec![(
                saved.window.id.clone(),
                saved.window.pid,
                saved.window.app_id.clone(),
                saved.window.desktop_id.clone(),
            )],
        };
        let associations = HashMap::from([("old-desktop".into(), active)]);
        let tracked =
            locations_for_workspace_with_saved(&workspace, &associations, &snapshot, false);
        assert_eq!(tracked.len(), 1);
        assert_eq!(tracked[0].summary.id, "here");
        assert!(tracked[0].summary.current);
        let mut forced = workspace.clone();
        forced.items[0].launch.new_window = true;
        let mut remote = snapshot.clone();
        remote.windows[1].desktops = vec![desktop("elsewhere")];
        assert!(
            locations_for_workspace_with_saved(&forced, &associations, &remote, false).is_empty(),
            "A requested new window must not be blocked by an old desktop association"
        );
        assert!(
            !locations_for_workspace(&forced, &associations, &remote).is_empty(),
            "The existing window is still available as a tab source"
        );
    }
    #[test]
    fn workspace_open_tracks_remaining_windows_after_items_are_reordered() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let first = item("saved-one", "First", 10);
        let second = item("saved-two", "Second", 20);
        let saved = [&first, &second]
            .iter()
            .map(|item| {
                (
                    item.window.id.clone(),
                    item.window.pid,
                    item.window.app_id.clone(),
                    item.window.desktop_id.clone(),
                )
            })
            .collect();
        let active = Active {
            id: "work".into(),
            targets: vec![
                Some(("opened-one".into(), 1)),
                Some(("opened-two".into(), 1)),
            ],
            saved,
        };
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![second],
        };
        let desktop = VirtualDesktop {
            id: "remote".into(),
            name: "Desktop 2".into(),
        };
        let snapshot = DesktopSnapshot {
            current: Some(VirtualDesktop {
                id: "here".into(),
                name: "Desktop 1".into(),
            }),
            windows: vec![LocatedWindow {
                window: item("opened-two", "Second", 20).window,
                desktops: vec![desktop],
            }],
        };
        let tracked = locations_for_workspace_with_saved(
            &workspace,
            &HashMap::from([("old".into(), active)]),
            &snapshot,
            false,
        );
        assert_eq!(tracked.len(), 1);
        assert_eq!(tracked[0].targets[&0], vec![("opened-two".into(), 1)]);
    }
    #[test]
    fn a_failed_desktop_move_attempts_to_restore_every_window() {
        let windows = vec![
            item("one", "First", 10).window,
            item("two", "Second", 20).window,
            item("three", "Third", 30).window,
        ];
        let mut calls = Vec::new();
        let error = move_windows_with_rollback(
            &windows,
            "source",
            "destination",
            || Ok(()),
            |window, desktop| {
                calls.push((window.id.clone(), desktop.to_string()));
                if window.id == "two" && desktop == "destination" {
                    Err("Move failed.".into())
                } else {
                    Ok(())
                }
            },
        )
        .unwrap_err();
        assert!(error.contains("returned to their original desktop"));
        assert_eq!(
            calls,
            vec![
                ("one".into(), "destination".into()),
                ("two".into(), "destination".into()),
                ("two".into(), "source".into()),
                ("one".into(), "source".into())
            ]
        );
    }
    #[test]
    fn workspace_sources_follow_moved_windows_and_require_a_desktop_choice() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let saved = item("saved", "Old - Google Chrome", 10);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved.clone()],
        };
        let association = |target: &str| Active {
            id: "work".into(),
            targets: vec![Some((target.into(), 1))],
            saved: vec![(
                saved.window.id.clone(),
                saved.window.pid,
                saved.window.app_id.clone(),
                saved.window.desktop_id.clone(),
            )],
        };
        let active = HashMap::from([
            ("old-a".into(), association("one")),
            ("old-b".into(), association("two")),
        ]);
        let desk = |id: &str, name: &str| VirtualDesktop {
            id: id.into(),
            name: name.into(),
        };
        let first = item("one", "First - Google Chrome", 10).window;
        let second = item("two", "Second - Google Chrome", 900).window;
        let desktop = DesktopSnapshot {
            current: Some(desk("three", "Desktop 3")),
            windows: vec![
                LocatedWindow {
                    window: first.clone(),
                    desktops: vec![desk("one", "Desktop 1")],
                },
                LocatedWindow {
                    window: second.clone(),
                    desktops: vec![desk("two", "Desktop 2")],
                },
            ],
        };
        let locations = locations_for_workspace(&workspace, &active, &desktop);
        assert_eq!(locations.len(), 2);
        assert!(selected_location(&locations, None).is_err());
        assert_eq!(
            selected_location(&locations, Some("two"))
                .unwrap()
                .unwrap()
                .summary
                .name,
            "Desktop 2"
        );
        assert!(selected_location(&locations, Some("gone")).is_err());
        let mut moved = desktop.clone();
        moved.windows[0].desktops = vec![desk("three", "Desktop 3")];
        let moved_locations = locations_for_workspace(&workspace, &active, &moved);
        assert!(moved_locations
            .iter()
            .any(|location| location.summary.id == "three"));
        assert!(!moved_locations
            .iter()
            .any(|location| location.summary.id == "one"));

        let mut live = snapshot();
        live.windows[0].title = "First".into();
        live.windows[0].tabs[0].url = "https://one.test/".into();
        let mut other = live.windows[0].clone();
        other.id = 2;
        other.title = "Second".into();
        other.x = Some(900);
        other.tabs[0].url = "https://two.test/".into();
        live.windows.push(other);
        let selected = selected_location(&locations, Some("two")).unwrap().unwrap();
        let updates = location_tab_updates(
            &workspace,
            selected,
            &desktop,
            &CapturedSnapshots(vec![live]),
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].browser.tabs[0].url, "https://two.test/");
    }
    #[test]
    fn desktop_update_does_not_guess_between_identical_browser_windows() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let first = item("one", "Example - Google Chrome", 10);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![first.clone()],
        };
        let desktop = DesktopSnapshot {
            current: None,
            windows: vec![
                LocatedWindow {
                    window: first.window.clone(),
                    desktops: vec![VirtualDesktop {
                        id: "one".into(),
                        name: "Desktop 1".into(),
                    }],
                },
                LocatedWindow {
                    window: item("two", "Example - Google Chrome", 10).window,
                    desktops: vec![VirtualDesktop {
                        id: "two".into(),
                        name: "Desktop 2".into(),
                    }],
                },
            ],
        };
        let mut live = snapshot();
        let mut second = live.windows[0].clone();
        second.id = 2;
        live.windows.push(second);
        let locations = locations_for_workspace(&workspace, &HashMap::new(), &desktop);
        let location = selected_location(&locations, Some("one")).unwrap().unwrap();
        assert!(location_tab_updates(
            &workspace,
            location,
            &desktop,
            &CapturedSnapshots(vec![live])
        )
        .is_empty());
    }
    #[test]
    fn desktop_update_uses_saved_tabs_to_distinguish_matching_windows() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let mut first = item("one", "Example - Google Chrome", 10);
        first.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: vec![
                Tab {
                    url: "https://one.test/".into(),
                    title: String::new(),
                },
                Tab {
                    url: "https://two.test/".into(),
                    title: String::new(),
                },
            ],
            active_tab: 1,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![first.clone()],
        };
        let desktop = DesktopSnapshot {
            current: None,
            windows: vec![
                LocatedWindow {
                    window: first.window.clone(),
                    desktops: vec![VirtualDesktop {
                        id: "one".into(),
                        name: "Desktop 1".into(),
                    }],
                },
                LocatedWindow {
                    window: item("two", "Example - Google Chrome", 10).window,
                    desktops: vec![VirtualDesktop {
                        id: "two".into(),
                        name: "Desktop 2".into(),
                    }],
                },
            ],
        };
        let mut live = snapshot();
        live.windows[0].tabs = first.browser.as_ref().unwrap().tabs.clone();
        live.windows[0].tabs.push(Tab {
            url: "https://new.test/".into(),
            title: String::new(),
        });
        let mut other = live.windows[0].clone();
        other.id = 2;
        other.tabs = vec![Tab {
            url: "https://other.test/".into(),
            title: String::new(),
        }];
        live.windows.push(other);
        let locations = locations_for_workspace(&workspace, &HashMap::new(), &desktop);
        let location = selected_location(&locations, Some("one")).unwrap().unwrap();
        let updated = location_tab_updates(
            &workspace,
            location,
            &desktop,
            &CapturedSnapshots(vec![live]),
        );
        assert_eq!(updated.len(), 1);
        assert!(updated[0]
            .browser
            .tabs
            .iter()
            .any(|tab| tab.url == "https://new.test/"));
        assert!(
            location_tab_updates(
                &workspace,
                location,
                &desktop,
                &CapturedSnapshots::default()
            )
            .is_empty(),
            "saved tabs must not count as a new snapshot"
        );
    }
    #[test]
    fn desktop_update_matches_chromium_and_firefox_to_their_own_windows() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let mut chrome = item("chrome", "Search - Google Chrome", 10);
        chrome.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            profile_path: "chrome-profile".into(),
            tabs: vec![Tab {
                url: "https://chrome.test/old".into(),
                title: String::new(),
            }],
            ..Default::default()
        });
        let mut firefox = item("firefox", "Research - Mozilla Firefox", 900);
        firefox.window.app_id = "firefox.exe".into();
        firefox.window.path = "firefox.exe".into();
        firefox.browser = Some(Browser {
            kind: BrowserKind::Firefox,
            profile_path: "firefox-profile".into(),
            tabs: vec![Tab {
                url: "https://firefox.test/old".into(),
                title: String::new(),
            }],
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![chrome.clone(), firefox.clone()],
        };
        let desk = VirtualDesktop {
            id: "one".into(),
            name: "Desktop 1".into(),
        };
        let desktop = DesktopSnapshot {
            current: Some(desk.clone()),
            windows: vec![
                LocatedWindow {
                    window: chrome.window,
                    desktops: vec![desk.clone()],
                },
                LocatedWindow {
                    window: firefox.window,
                    desktops: vec![desk],
                },
            ],
        };
        let mut chrome_snapshot = snapshot();
        chrome_snapshot.profile_path = "chrome-profile".into();
        chrome_snapshot.windows[0].title = "Search".into();
        chrome_snapshot.windows[0].tabs[0].url = "https://chrome.test/new".into();
        let mut firefox_snapshot = snapshot();
        firefox_snapshot.browser = BrowserKind::Firefox;
        firefox_snapshot.profile_path = "firefox-profile".into();
        firefox_snapshot.windows[0].title = "Research".into();
        firefox_snapshot.windows[0].x = Some(900);
        firefox_snapshot.windows[0].tabs[0].url = "https://firefox.test/new".into();
        let locations = locations_for_workspace(&workspace, &HashMap::new(), &desktop);
        let location = selected_location(&locations, None).unwrap().unwrap();
        let updates = location_tab_updates(
            &workspace,
            location,
            &desktop,
            &CapturedSnapshots(vec![chrome_snapshot.clone(), firefox_snapshot.clone()]),
        );
        assert_eq!(updates.len(), 2);
        assert_eq!(
            updates
                .iter()
                .find(|update| update.index == 0)
                .unwrap()
                .browser
                .tabs[0]
                .url,
            "https://chrome.test/new"
        );
        assert_eq!(
            updates
                .iter()
                .find(|update| update.index == 1)
                .unwrap()
                .browser
                .tabs[0]
                .url,
            "https://firefox.test/new"
        );
        firefox_snapshot.profile_path = "another-firefox-profile".into();
        let updates = location_tab_updates(
            &workspace,
            location,
            &desktop,
            &CapturedSnapshots(vec![chrome_snapshot, firefox_snapshot]),
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(
            updates[0].index, 0,
            "a different Firefox profile must keep its saved tabs"
        );
    }
    #[test]
    fn update_failure_distinguishes_no_response_from_an_unmatched_window() {
        let mut saved = item("firefox", "Browser - Mozilla Firefox", 10);
        saved.window.app_id = "firefox.exe".into();
        saved.window.path = "firefox.exe".into();
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved],
        };
        assert_eq!(
            tab_update_failure(&workspace, &CapturedSnapshots::default()),
            TabUpdateFailure::ExtensionDidNotRespond
        );
        assert_eq!(
            tab_update_failure(&workspace, &CapturedSnapshots(vec![snapshot()])),
            TabUpdateFailure::ExtensionDidNotRespond,
            "a different browser does not count as a response"
        );
        let mut firefox = snapshot();
        firefox.browser = BrowserKind::Firefox;
        assert_eq!(
            tab_update_failure(&workspace, &CapturedSnapshots(vec![firefox])),
            TabUpdateFailure::WindowNotMatched
        );
    }
    #[test]
    fn reopened_browser_can_be_found_on_another_desktop_only_with_strong_evidence() {
        use crate::workspaces::{DesktopSnapshot, LocatedWindow, VirtualDesktop};
        let mut saved = item("old", "Example - Google Chrome", 10);
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: vec![
                Tab {
                    url: "https://one.test/".into(),
                    title: String::new(),
                },
                Tab {
                    url: "https://two.test/".into(),
                    title: String::new(),
                },
            ],
            active_tab: 1,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved],
        };
        let desktop = DesktopSnapshot {
            current: Some(VirtualDesktop {
                id: "one".into(),
                name: "Desktop 1".into(),
            }),
            windows: vec![LocatedWindow {
                window: item("reopened", "Example - Google Chrome", 10).window,
                desktops: vec![VirtualDesktop {
                    id: "two".into(),
                    name: "Desktop 2".into(),
                }],
            }],
        };
        let mut live = snapshot();
        live.windows[0].tabs = workspace.items[0].browser.as_ref().unwrap().tabs.clone();
        let snapshots = CapturedSnapshots(vec![live.clone()]);
        let locations = browser_locations(&workspace, &HashMap::new(), &desktop, &snapshots);
        let location = selected_location(&locations, None).unwrap().unwrap();
        assert_eq!(location.summary.id, "two");
        assert_eq!(
            location_tab_updates(&workspace, location, &desktop, &snapshots).len(),
            1
        );
        live.windows[0].tabs[1].url = live.windows[0].tabs[0].url.clone();
        let weak = browser_locations(
            &workspace,
            &HashMap::new(),
            &desktop,
            &CapturedSnapshots(vec![live]),
        );
        assert!(
            selected_location(&weak, None).unwrap().is_none(),
            "one repeated URL is not enough to identify a restarted browser"
        );
    }
    #[test]
    fn workspace_associations_follow_current_desktop_and_moved_windows() {
        let association = |id: &str, window: &str| Active {
            id: id.into(),
            targets: vec![Some((window.into(), 1))],
            saved: vec![],
        };
        let entries = HashMap::from([
            ("desktop-one".into(), association("work", "one")),
            ("desktop-two".into(), association("home", "two")),
        ]);
        let one = item("one", "One - Google Chrome", 10).window;
        let two = item("two", "Two - Google Chrome", 900).window;
        assert_eq!(
            active_on_desktop(&entries, "desktop-one", &[one.clone()])
                .unwrap()
                .id,
            "work"
        );
        assert_eq!(
            active_on_desktop(&entries, "desktop-two", &[two.clone()])
                .unwrap()
                .id,
            "home"
        );
        assert_eq!(
            active_on_desktop(&entries, "desktop-three", &[one.clone()])
                .unwrap()
                .id,
            "work",
            "a moved window retains its workspace"
        );
        assert_eq!(
            active_on_desktop(&entries, "desktop-one", &[two.clone()])
                .unwrap()
                .id,
            "home",
            "a stale association does not hide the moved window"
        );
        assert!(
            active_on_desktop(&entries, "desktop-three", &[one.clone(), two.clone()]).is_none(),
            "different workspaces are ambiguous"
        );
        assert_eq!(
            active_on_desktop(&entries, "desktop-one", &[one.clone(), two])
                .unwrap()
                .id,
            "work",
            "an explicit workspace for this desktop wins"
        );
        let mut replacement = one;
        replacement.pid = 2;
        assert!(
            active_on_desktop(&entries, "desktop-one", &[replacement]).is_none(),
            "reused window IDs are not enough"
        );
        let shared = HashMap::from([
            ("desktop-one".into(), association("work", "one")),
            ("desktop-two".into(), association("work", "two")),
        ]);
        let one = item("one", "One - Google Chrome", 10).window;
        let two = item("two", "Two - Google Chrome", 900).window;
        assert_eq!(
            active_on_desktop(&shared, "desktop-one", &[one])
                .unwrap()
                .targets[0]
                .as_ref()
                .unwrap()
                .0,
            "one"
        );
        assert_eq!(
            active_on_desktop(&shared, "desktop-two", &[two])
                .unwrap()
                .targets[0]
                .as_ref()
                .unwrap()
                .0,
            "two"
        );
    }
    #[test]
    fn workspace_tab_refresh_uses_restored_targets_and_preserves_unmatched_windows() {
        let first = item("old-1", "Earlier title - Google Chrome", 10);
        let second = item("old-2", "Other - Google Chrome", 900);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![first.clone(), second.clone()],
        };
        let restored = item("new-1", "Example - Google Chrome", 10);
        let active = Active {
            id: "work".into(),
            targets: vec![Some(("new-1".into(), 1)), None],
            saved: workspace
                .items
                .iter()
                .map(|item| {
                    (
                        item.window.id.clone(),
                        item.window.pid,
                        item.window.app_id.clone(),
                        item.window.desktop_id.clone(),
                    )
                })
                .collect(),
        };
        let updates = matching_workspace_tabs(
            &workspace,
            &[restored.window.clone()],
            &CapturedSnapshots(vec![snapshot()]),
            Some(&active),
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].index, 0);
        assert_eq!(updates[0].browser.tabs[0].url, "https://example.test/");
        assert!(workspace.items[1].browser.is_none());
        assert!(matching_workspace_tabs(
            &workspace,
            &[restored.window],
            &CapturedSnapshots::default(),
            Some(&active)
        )
        .is_empty());
    }
    #[test]
    fn new_workspace_is_inferred_from_its_original_window_only_when_unique() {
        let captured = item("original", "Example - Google Chrome", 10);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![captured.clone()],
        };
        let snapshots = CapturedSnapshots(vec![snapshot()]);
        let current = vec![captured.window.clone()];
        let (index, updates) =
            infer_workspace_tabs(&[workspace.clone()], &current, &snapshots, "windows").unwrap();
        assert_eq!(index, 0);
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].browser.tabs[0].url, "https://example.test/");
        assert!(
            infer_workspace_tabs(
                &[workspace.clone(), workspace.clone()],
                &current,
                &snapshots,
                "windows"
            )
            .is_none(),
            "competing workspaces require a choice"
        );
        assert!(infer_workspace_tabs(&[workspace], &current, &snapshots, "linux").is_none());
    }
    #[test]
    fn reopened_window_needs_two_distinct_shared_web_urls() {
        let mut captured = item("old", "Example - Google Chrome", 10);
        captured.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: vec![
                Tab {
                    url: "https://one.test/".into(),
                    title: String::new(),
                },
                Tab {
                    url: "https://two.test/".into(),
                    title: String::new(),
                },
            ],
            active_tab: 1,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![captured],
        };
        let current = vec![item("new", "Example - Google Chrome", 10).window];
        let mut live = snapshot();
        live.windows[0].tabs = workspace.items[0].browser.as_ref().unwrap().tabs.clone();
        let snapshots = CapturedSnapshots(vec![live.clone()]);
        assert_eq!(
            infer_workspace_tabs(&[workspace.clone()], &current, &snapshots, "windows")
                .unwrap()
                .1
                .len(),
            1
        );
        assert!(infer_workspace_tabs(
            &[workspace.clone(), workspace.clone()],
            &current,
            &snapshots,
            "windows"
        )
        .is_none());
        live.windows[0].tabs[1].url = live.windows[0].tabs[0].url.clone();
        assert!(
            infer_workspace_tabs(
                &[workspace.clone()],
                &current,
                &CapturedSnapshots(vec![live.clone()]),
                "windows"
            )
            .is_none(),
            "duplicates are one piece of evidence"
        );
        live.profile_path = "different-profile".into();
        let mut different_profile = workspace;
        different_profile.items[0]
            .browser
            .as_mut()
            .unwrap()
            .profile_path = "saved-profile".into();
        assert!(infer_workspace_tabs(
            &[different_profile],
            &current,
            &CapturedSnapshots(vec![live]),
            "windows"
        )
        .is_none());
    }
    #[test]
    fn inferring_a_workspace_leaves_weakly_matched_windows_alone() {
        let first = item("first", "First - Google Chrome", 10);
        let second = item("old-second", "Second - Google Chrome", 900);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![first.clone(), second],
        };
        let current = vec![
            first.window,
            item("new-second", "Second - Google Chrome", 900).window,
        ];
        let mut live = snapshot();
        live.windows[0].title = "First".into();
        let mut other = live.windows[0].clone();
        other.id = 2;
        other.title = "Second".into();
        other.x = Some(900);
        live.windows.push(other);
        let (_, updates) = infer_workspace_tabs(
            &[workspace],
            &current,
            &CapturedSnapshots(vec![live]),
            "windows",
        )
        .unwrap();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].index, 0);
    }
    #[test]
    fn workspace_tab_refresh_never_guesses_between_ambiguous_windows() {
        let one = item("1", "Example - Google Chrome", 10);
        let two = item("2", "Example - Google Chrome", 10);
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![one.clone(), two.clone()],
        };
        let current = vec![one.window, two.window];
        assert!(matching_workspace_tabs(
            &workspace,
            &current,
            &CapturedSnapshots(vec![snapshot()]),
            None
        )
        .is_empty());
    }
    #[test]
    fn workspace_tab_refresh_finds_one_reopened_browser_but_respects_its_profile() {
        let mut saved = item("old", "Before - Google Chrome", 10);
        saved.browser = Some(Browser {
            kind: BrowserKind::Chromium,
            profile_path: "work-profile".into(),
            tabs: vec![Tab {
                url: "https://old.test".into(),
                title: String::new(),
            }],
            active_tab: 1,
            ..Default::default()
        });
        let workspace = crate::workspaces::Workspace {
            id: "work".into(),
            name: "Work".into(),
            platform: "windows".into(),
            items: vec![saved],
        };
        let mut reopened = item("new", "Example - Google Chrome", 10).window;
        reopened.minimized = true;
        let mut live = snapshot();
        live.profile_path = "work-profile".into();
        let updates = matching_workspace_tabs(
            &workspace,
            &[reopened.clone()],
            &CapturedSnapshots(vec![live.clone()]),
            None,
        );
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].browser.tabs[0].url, "https://example.test/");
        live.profile_path = "other-profile".into();
        assert!(matching_workspace_tabs(
            &workspace,
            &[reopened],
            &CapturedSnapshots(vec![live]),
            None
        )
        .is_empty());
    }
    #[test]
    fn browser_windows_match_without_guessing_between_identical_titles() {
        let mut items = vec![
            item("1", "Example - Google Chrome", 10),
            item("2", "Example - Google Chrome", 900),
        ];
        let mut s = snapshot();
        assert_eq!(apply_snapshot(&mut items, &s), vec![0]);
        assert_eq!(
            items[0].browser.as_ref().unwrap().kind,
            BrowserKind::Chromium
        );
        assert!(items[1].browser.is_none());
        items[0].browser = None;
        s.windows[0].x = None;
        assert!(apply_snapshot(&mut items, &s).is_empty());
        assert!(!title_matches("Example extra - Google Chrome", "Example"));
    }
    #[test]
    fn saved_tab_overlap_breaks_ties_but_competing_windows_are_never_guessed() {
        let mut items = vec![
            item("1", "Example - Google Chrome", 10),
            item("2", "Example - Google Chrome", 10),
        ];
        items[0].browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: vec![Tab {
                url: "https://one.test".into(),
                title: String::new(),
            }],
            active_tab: 1,
            ..Default::default()
        });
        items[1].browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: vec![Tab {
                url: "https://two.test".into(),
                title: String::new(),
            }],
            active_tab: 1,
            ..Default::default()
        });
        let mut s = snapshot();
        s.windows[0].tabs[0].url = "https://two.test".into();
        assert_eq!(match_snapshot(&items, &s), vec![(1, 0)]);
        s.windows.push(s.windows[0].clone());
        assert!(
            match_snapshot(&items, &s).is_empty(),
            "two identical extension windows cannot both claim one saved window"
        );
    }
    #[test]
    fn workspace_window_prefers_the_browser_window_with_more_saved_tabs() {
        let mut items = vec![item("1", "Example - Google Chrome", 10)];
        items[0].browser = Some(Browser {
            kind: BrowserKind::Chromium,
            tabs: vec![
                Tab {
                    url: "https://one.test".into(),
                    title: String::new(),
                },
                Tab {
                    url: "https://two.test".into(),
                    title: String::new(),
                },
            ],
            active_tab: 1,
            ..Default::default()
        });
        let mut s = snapshot();
        s.windows[0].tabs = items[0].browser.as_ref().unwrap().tabs.clone();
        let mut other = s.windows[0].clone();
        other.id = 2;
        other.tabs.pop();
        s.windows.push(other);
        assert_eq!(match_snapshot(&items, &s), vec![(0, 0)]);
    }
    #[test]
    fn old_connection_config_defaults_to_no_live_sharing_and_tracks_each_desktop() {
        let mut config: Config =
            serde_json::from_str(r#"{"enabled":true,"port":1234,"token":"old"}"#).unwrap();
        assert!(!config.live);
        let active = |id: &str| Active {
            id: id.into(),
            targets: vec![],
            saved: vec![],
        };
        config.active.insert("desktop-one".into(), active("work"));
        config.active.insert("desktop-two".into(), active("home"));
        let restored: Config =
            serde_json::from_slice(&serde_json::to_vec(&config).unwrap()).unwrap();
        assert_eq!(restored.active["desktop-one"].id, "work");
        assert_eq!(restored.active["desktop-two"].id, "home");
    }
    #[test]
    fn prepared_extensions_refresh_only_owned_older_files_and_keep_their_identity() {
        let root =
            std::env::temp_dir().join(format!("warp-extension-update-{}", uuid::Uuid::new_v4()));
        let folder = root.join("chromium");
        assert!(sync_extension(&folder, "chromium", false)
            .unwrap()
            .is_none());
        assert!(!folder.exists());
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("manifest.json"),
            r#"{"name":"Window Warp","version":"0.1.0"}"#,
        )
        .unwrap();
        let first = sync_extension(&folder, "chromium", false).unwrap().unwrap();
        let expected: serde_json::Value =
            serde_json::from_str(extension_manifest("chromium").unwrap()).unwrap();
        assert_eq!(first.version, expected["version"].as_str().unwrap());
        assert!(folder.join("background.js").is_file());
        fs::write(folder.join("popup.js"), "local change").unwrap();
        let same = sync_extension(&folder, "chromium", false).unwrap().unwrap();
        assert_eq!(first.installation_id, same.installation_id);
        assert_eq!(
            fs::read_to_string(folder.join("popup.js")).unwrap(),
            "local change",
            "same-version files are not overwritten"
        );
        fs::write(
            folder.join("manifest.json"),
            r#"{"name":"Window Warp","version":"9.0"}"#,
        )
        .unwrap();
        assert!(
            sync_extension(&folder, "chromium", false)
                .unwrap()
                .is_none(),
            "a newer extension is never downgraded"
        );
        assert_eq!(
            fs::read_to_string(folder.join("popup.js")).unwrap(),
            "local change"
        );
        fs::write(
            folder.join("manifest.json"),
            r#"{"name":"Another extension","version":"0.1.0"}"#,
        )
        .unwrap();
        assert!(
            sync_extension(&folder, "chromium", false)
                .unwrap()
                .is_none(),
            "unrelated folders are not modified"
        );
        for name in [
            "manifest.json",
            "background.js",
            "popup.html",
            "popup.css",
            "popup.js",
            "icon.png",
            "warp-managed.json",
        ] {
            fs::remove_file(folder.join(name)).unwrap();
        }
        fs::remove_dir(folder).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn update_version_is_only_advertised_to_the_matching_prepared_extension() {
        let mut state = State::default();
        state.prepared.insert(
            "chromium".into(),
            PreparedExtension {
                installation_id: "owned".into(),
                version: "0.1.1".into(),
            },
        );
        let mut request: Request = serde_json::from_value(serde_json::json!({"token":"", "action":"poll", "browser":"chromium", "installationId":"owned"})).unwrap();
        assert_eq!(update_version(&state, &request), Some("0.1.1"));
        request.installation_id = "elsewhere".into();
        assert_eq!(update_version(&state, &request), None);
        request.installation_id = "owned".into();
        request.browser = BrowserKind::Firefox;
        assert_eq!(update_version(&state, &request), None);
    }
    #[test]
    fn snapshots_require_a_user_request_or_enabled_live_sharing() {
        let mut state = State::default();
        let mut request: Request = serde_json::from_value(serde_json::json!({"token":"", "action":"snapshot", "browser":"firefox", "clientId":"one", "live":true})).unwrap();
        assert!(!accepts_snapshot(&state, &request, "one"));
        state.config.live = true;
        assert!(accepts_snapshot(&state, &request, "one"));
        state.config.live = false;
        state.request_id = "requested".into();
        state.awaiting.insert("one".into());
        request.live = false;
        request.request_id = "requested".into();
        assert!(accepts_snapshot(&state, &request, "one"));
        assert!(!accepts_snapshot(&state, &request, "another"));
        state.request_id.clear();
        assert!(!accepts_snapshot(&state, &request, "one"));
        request.explicit = true;
        assert!(accepts_snapshot(&state, &request, "one"));
    }
    #[test]
    fn live_sharing_can_be_changed_for_one_browser_without_enabling_another() {
        let mut state = State::default();
        let request: Request = serde_json::from_value(
            serde_json::json!({"token":"", "action":"snapshot", "browser":"firefox", "live":true}),
        )
        .unwrap();
        state.config.live_clients.insert("one".into(), true);
        assert!(accepts_snapshot(&state, &request, "one"));
        assert!(!accepts_snapshot(&state, &request, "two"));
        state.config.live = true; // Preserve the old global opt-in until a client overrides it.
        state.config.live_clients.insert("one".into(), false);
        assert!(!accepts_snapshot(&state, &request, "one"));
        assert!(accepts_snapshot(&state, &request, "two"));
    }
    #[test]
    fn requesting_current_tabs_discards_stale_snapshots_when_no_extension_is_connected() {
        let bridge = Bridge::default();
        {
            let mut state = bridge.state.lock().unwrap();
            state.running = Some(Arc::new(AtomicBool::new(true)));
            state.snapshots.push(snapshot());
        }
        bridge.request_snapshots(Duration::from_millis(200), false);
        assert!(bridge.state.lock().unwrap().snapshots.is_empty());
    }
    #[test]
    fn explicit_saved_updates_wait_for_a_prepared_or_recent_extension() {
        let mut state = State::default();
        assert_eq!(snapshot_wait(&state, true), Duration::from_secs(8));
        state.prepared.insert(
            "firefox".into(),
            PreparedExtension {
                installation_id: "fixture".into(),
                version: "1".into(),
            },
        );
        assert_eq!(snapshot_wait(&state, true), IDLE_EXTENSION_WAIT);
        assert_eq!(
            snapshot_wait(&state, false),
            Duration::from_secs(8),
            "ordinary captures stay responsive"
        );
        state.prepared.clear();
        state.connections.push(Connection {
            client_id: "fixture".into(),
            session_id: String::new(),
            browser: BrowserKind::Firefox,
            updated: Instant::now(),
            supports_focus: false,
        });
        assert_eq!(snapshot_wait(&state, true), IDLE_EXTENSION_WAIT);
        state.connections[0].updated = Instant::now() - Duration::from_secs(91);
        assert_eq!(snapshot_wait(&state, true), Duration::from_secs(8));
    }
    #[test]
    fn an_explicit_update_accepts_a_browser_that_wakes_after_the_request() {
        let bridge = Arc::new(Bridge::default());
        {
            let mut state = bridge.state.lock().unwrap();
            state.running = Some(Arc::new(AtomicBool::new(true)));
            state.connections.push(Connection {
                client_id: "late-browser".into(),
                session_id: String::new(),
                browser: BrowserKind::Firefox,
                updated: Instant::now(),
                supports_focus: false,
            });
        }
        let waiting = bridge.clone();
        let (done, completed) = std::sync::mpsc::channel();
        let request = std::thread::spawn(move || {
            waiting.request_snapshots(Duration::from_secs(3), true);
            done.send(()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let request_id = loop {
            let mut state = bridge.state.lock().unwrap();
            if !state.request_id.is_empty() {
                break pending_snapshot_request(&mut state, "late-browser");
            }
            drop(state);
            assert!(Instant::now() < deadline, "request did not begin");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(!request_id.is_empty());
        let snapshot_request: Request = serde_json::from_value(serde_json::json!({"token":"", "action":"snapshot", "browser":"firefox", "clientId":"late-browser", "requestId":request_id})).unwrap();
        {
            let mut state = bridge.state.lock().unwrap();
            assert!(accepts_snapshot(&state, &snapshot_request, "late-browser"));
            state.snapshots.push(snapshot());
            state.awaiting.remove("late-browser");
            assert!(
                pending_snapshot_request(&mut state, "late-browser").is_empty(),
                "one browser answers only once"
            );
        }
        completed
            .recv_timeout(Duration::from_secs(1))
            .expect("return promptly after a late browser responds");
        request.join().unwrap();
        let mut state = bridge.state.lock().unwrap();
        assert_eq!(state.snapshots.len(), 1);
        assert!(
            pending_snapshot_request(&mut state, "unrequested").is_empty(),
            "no snapshot is requested at rest"
        );
    }
    #[test]
    fn discovery_allows_a_second_browser_profile_to_respond() {
        let bridge = Arc::new(Bridge::default());
        bridge.state.lock().unwrap().running = Some(Arc::new(AtomicBool::new(true)));
        let waiting = bridge.clone();
        let (done, completed) = std::sync::mpsc::channel();
        let request = std::thread::spawn(move || {
            waiting.request_snapshots(Duration::from_millis(500), true);
            done.send(()).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let mut state = bridge.state.lock().unwrap();
            if !state.request_id.is_empty() {
                assert!(!pending_snapshot_request(&mut state, "first").is_empty());
                state.snapshots.push(snapshot());
                state.awaiting.remove("first");
                break;
            }
            drop(state);
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            completed.recv_timeout(Duration::from_millis(100)).is_err(),
            "discovery should allow another profile to wake"
        );
        {
            let mut state = bridge.state.lock().unwrap();
            assert!(!pending_snapshot_request(&mut state, "second").is_empty());
            state.snapshots.push(snapshot());
            state.awaiting.remove("second");
        }
        completed.recv_timeout(Duration::from_secs(1)).unwrap();
        request.join().unwrap();
        assert_eq!(bridge.state.lock().unwrap().snapshots.len(), 2);
    }
    #[test]
    fn overlapping_capture_requests_keep_their_own_tab_snapshots() {
        let bridge = Arc::new(Bridge::default());
        {
            let mut state = bridge.state.lock().unwrap();
            state.running = Some(Arc::new(AtomicBool::new(true)));
            state.connections.push(Connection {
                client_id: "fixture".into(),
                session_id: String::new(),
                browser: BrowserKind::Chromium,
                updated: Instant::now(),
                supports_focus: false,
            });
        }
        let wait_for_request = |previous: &str| {
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let state = bridge.state.lock().unwrap();
                if !state.request_id.is_empty()
                    && state.request_id != previous
                    && state.awaiting.contains("fixture")
                {
                    return state.request_id.clone();
                }
                drop(state);
                assert!(Instant::now() < deadline, "browser request did not start");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let first_bridge = bridge.clone();
        let first = std::thread::spawn(move || first_bridge.capture_snapshots());
        let first_id = wait_for_request("");
        let second_bridge = bridge.clone();
        let second = std::thread::spawn(move || second_bridge.capture_snapshots());
        {
            let mut state = bridge.state.lock().unwrap();
            state.snapshots.push(snapshot());
            state.awaiting.remove("fixture");
        }
        let first_snapshots = first.join().unwrap();
        wait_for_request(&first_id);
        {
            let mut newer = snapshot();
            newer.windows[0].tabs[0].url = "https://newer.test/".into();
            let mut state = bridge.state.lock().unwrap();
            state.snapshots.push(newer);
            state.awaiting.remove("fixture");
        }
        let second_snapshots = second.join().unwrap();
        let mut first_item = vec![item("1", "Example - Google Chrome", 10)];
        let mut second_item = first_item.clone();
        first_snapshots.enrich(&mut first_item);
        second_snapshots.enrich(&mut second_item);
        assert_eq!(
            first_item[0].browser.as_ref().unwrap().tabs[0].url,
            "https://example.test/"
        );
        assert_eq!(
            second_item[0].browser.as_ref().unwrap().tabs[0].url,
            "https://newer.test/"
        );
    }
    #[test]
    fn recognizes_common_kde_chromium_desktop_ids() {
        for app_id in [
            "google-chrome",
            "google-chrome.desktop",
            "chromium-browser",
            "org.chromium.Chromium",
            "microsoft-edge",
            "brave-browser",
        ] {
            let mut window = item("1", "Example - Browser", 0);
            window.window.app_id = app_id.into();
            assert!(app_is_browser(&window, BrowserKind::Chromium), "{app_id}");
        }
    }
    #[test]
    fn imported_browser_without_a_window_id_can_still_be_chosen_manually() {
        let window = item("", "Browser", 0);
        assert!(is_browser_kind(&window, BrowserKind::Chromium));
        assert!(!app_is_browser(&window, BrowserKind::Chromium));
    }
    #[test]
    fn known_different_profile_is_never_overwritten() {
        let mut items = vec![item("1", "Example - Google Chrome", 10)];
        items[0].browser = Some(Browser {
            kind: BrowserKind::Chromium,
            profile_path: "/profiles/one".into(),
            active_tab: 1,
            ..Default::default()
        });
        let mut s = snapshot();
        s.profile_path = "/profiles/two".into();
        assert!(apply_snapshot(&mut items, &s).is_empty());
        assert_eq!(
            items[0].browser.as_ref().unwrap().profile_path,
            "/profiles/one"
        );
    }
    #[test]
    fn request_parser_requires_a_browser_extension_origin() {
        fn parse(origin: &str) -> Result<(Option<String>, Vec<u8>), String> {
            let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let origin = origin.to_string();
            let worker = std::thread::spawn(move || {
                let mut stream = TcpStream::connect(address).unwrap();
                write!(
                    stream,
                    "POST /bridge HTTP/1.1\r\nOrigin: {origin}\r\nContent-Length: 2\r\n\r\n{{}}"
                )
                .unwrap();
            });
            let (mut stream, _) = listener.accept().unwrap();
            let result = read_request(&mut stream);
            worker.join().unwrap();
            result
        }
        assert!(parse("chrome-extension://abc123").is_ok());
        assert!(parse("moz-extension://abc-123").is_ok());
        assert!(parse("https://example.test").is_err());
    }
}

#[cfg(test)]
mod request_deadline_tests {
    use super::*;

    fn trickle_request(prefix: &[u8]) -> (Result<(Option<String>, Vec<u8>), String>, Duration) {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let prefix = prefix.to_vec();
        let finished = Arc::new(AtomicBool::new(false));
        let sender_finished = finished.clone();
        let mut client = TcpStream::connect(address).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let sender = std::thread::spawn(move || {
            client.write_all(&prefix).unwrap();
            while !sender_finished.load(Ordering::SeqCst) {
                if client.write_all(b"x").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let started = Instant::now();
        let result = read_request_until(&mut stream, started + Duration::from_millis(150));
        let elapsed = started.elapsed();
        finished.store(true, Ordering::SeqCst);
        sender.join().unwrap();
        (result, elapsed)
    }

    #[test]
    fn a_trickling_header_or_body_cannot_extend_the_deadline() {
        for prefix in [
            &b"POST /bridge HTTP/1.1\r\nOrigin: chrome-extension://fixture"[..],
            &b"POST /bridge HTTP/1.1\r\nOrigin: chrome-extension://fixture\r\nContent-Length: 2048\r\n\r\n"[..],
        ] {
            let (result, elapsed) = trickle_request(prefix);
            assert_eq!(result.unwrap_err(), "Browser request timed out.");
            assert!(elapsed < Duration::from_secs(2), "read took {elapsed:?}");
        }
    }

    #[test]
    fn maximum_sized_request_can_arrive_before_the_deadline() {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(address).unwrap();
        let (mut stream, _) = listener.accept().unwrap();
        let sender = std::thread::spawn(move || {
            write!(client, "POST /bridge HTTP/1.1\r\nOrigin: moz-extension://fixture\r\nContent-Length: {MAX_REQUEST}\r\n\r\n").unwrap();
            client.write_all(&vec![b'x'; MAX_REQUEST]).unwrap();
        });
        let (origin, body) = read_request(&mut stream).unwrap();
        sender.join().unwrap();
        assert_eq!(origin.as_deref(), Some("moz-extension://fixture"));
        assert_eq!(body.len(), MAX_REQUEST);
        assert!(body.iter().all(|byte| *byte == b'x'));
    }
}
