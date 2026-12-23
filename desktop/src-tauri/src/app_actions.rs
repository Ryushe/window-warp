//! Application-level shortcuts, separate from per-platform window operations.
use serde_json::json;
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex,
};
use tauri::{AppHandle, Emitter, Manager};

fn app_label(window: &crate::workspaces::WindowInfo) -> String {
    if !window.app_id.is_empty() {
        return window.app_id.clone();
    }
    if !window.path.is_empty() {
        return window
            .path
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(window.path.as_str())
            .to_string();
    }
    window.desktop_id.clone()
}

/// The popup and the shortcut that pulls an app must name the same binding.
pub(crate) fn app_binding_index(
    config: &crate::config::Config,
    window: &crate::workspaces::WindowInfo,
) -> Option<usize> {
    config.bindings.iter().position(|binding| {
        matches!(binding.action.as_str(), "pull-app" | "focus-app")
            && crate::window_match::matches(binding, window)
    })
}

fn focused_window(app: &AppHandle) -> Result<Option<crate::workspaces::WindowInfo>, String> {
    let windows = crate::platform::snapshot(app)?;
    if let Some(id) = crate::platform::editor_foreground() {
        if let Some(window) = windows.iter().find(|window| window.id == id).cloned() {
            return Ok(Some(window));
        }
    }
    Ok(windows.into_iter().find(|window| window.active))
}

pub fn is_control(action: &str) -> bool {
    matches!(
        action,
        "toggle-pause"
            | "open-editor"
            | "open-workspaces"
            | "update-workspace"
            | "sync-browser"
            | "sync-gesture"
    )
}

// Preserve editor presses while its popup opens and a browser sync requested
// while another control action is still running.
#[derive(Default)]
struct ControlQueue {
    editor_active: bool,
    pending_editor: usize,
    pending_browser_sync: bool,
}

impl ControlQueue {
    fn start(&mut self, busy: &AtomicBool, editor: bool, browser_sync: bool) -> bool {
        if busy.swap(true, Ordering::SeqCst) {
            if editor && self.editor_active {
                self.pending_editor = self.pending_editor.saturating_add(1);
            }
            if browser_sync {
                self.pending_browser_sync = true;
            }
            return false;
        }
        self.editor_active = editor;
        true
    }

    fn next_editor(&mut self) -> bool {
        if self.pending_editor == 0 {
            return false;
        }
        self.pending_editor -= 1;
        true
    }

    fn next_browser_sync(&mut self) -> bool {
        if !self.pending_browser_sync {
            return false;
        }
        self.pending_browser_sync = false;
        self.editor_active = false;
        true
    }

    fn clear(&mut self, busy: &AtomicBool) {
        self.editor_active = false;
        self.pending_editor = 0;
        self.pending_browser_sync = false;
        busy.store(false, Ordering::SeqCst);
    }
}

static CONTROL_QUEUE: Mutex<ControlQueue> = Mutex::new(ControlQueue {
    editor_active: false,
    pending_editor: 0,
    pending_browser_sync: false,
});
static WORKSPACE_CAPTURE_SEQUENCE: AtomicU64 = AtomicU64::new(0);
static WORKSPACE_DISPATCH: Mutex<()> = Mutex::new(());
static WORKSPACE_ENRICHMENT: Mutex<()> = Mutex::new(());

fn publish_workspace(
    app: &AppHandle,
    sequence: u64,
    request: serde_json::Value,
    show: bool,
) -> Result<(), String> {
    let runtime = app.state::<crate::Runtime>();
    let mut pending = runtime.control_request.lock().map_err(|e| e.to_string())?;
    if WORKSPACE_CAPTURE_SEQUENCE.load(Ordering::SeqCst) != sequence {
        return Ok(());
    }
    pending.push_back(request);
    drop(pending);
    if show {
        crate::show(app);
    }
    app.emit("warp-control", ()).map_err(|e| e.to_string())
}

fn capture_workspace(app: &AppHandle, sequence: u64, notice_id: u64) -> Result<(), String> {
    if !*app
        .state::<crate::Runtime>()
        .enabled
        .lock()
        .map_err(|e| e.to_string())?
    {
        crate::sync_notice::finish(
            app,
            notice_id,
            "review",
            "Shortcuts are paused. Resume them to sync.",
        );
        return Ok(());
    }
    // Preserve the current desktop's windows before bringing Warp forward.
    let windows = crate::platform::snapshot_current(app)?;
    if WORKSPACE_CAPTURE_SEQUENCE.load(Ordering::SeqCst) != sequence {
        return Ok(());
    }
    let store = crate::workspaces::load(app)?;
    let suggested = crate::workspaces::best_match(&store.profiles, &windows);
    let mut profile = crate::workspaces::capture(windows, "New workspace".into());
    crate::terminal::enrich(&mut profile.items);
    publish_workspace(
        app,
        sequence,
        json!({"action":"update-workspace", "captureId":sequence, "noticeId":notice_id, "capturing":true, "capture":{"profile":&profile,"suggestedId":&suggested}}),
        app.get_webview_window("sync-status").is_none(),
    )?;
    // A later shortcut can show its own draft immediately, while only the
    // newest request is allowed to finish the slower browser enrichment.
    let _guard = WORKSPACE_ENRICHMENT.lock().map_err(|e| e.to_string())?;
    if WORKSPACE_CAPTURE_SEQUENCE.load(Ordering::SeqCst) != sequence {
        return Ok(());
    }
    crate::workspaces::enrich_capture(app, &mut profile)?;
    publish_workspace(
        app,
        sequence,
        json!({"action":"update-workspace", "captureId":sequence, "noticeId":notice_id, "capturing":false, "capture":{"profile":profile,"suggestedId":suggested}}),
        false,
    )
}

struct ControlGuard<'a> {
    busy: &'a AtomicBool,
    armed: bool,
}

impl Drop for ControlGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            CONTROL_QUEUE
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear(self.busy);
        }
    }
}

// A browser button is an explicit UI action and must also work while global
// shortcuts are paused. Keep any already-pending control request intact.
pub fn show_workspaces(app: &AppHandle) -> Result<(), String> {
    show_workspace_request(app, json!({"action":"open-workspaces"}))
}

pub fn edit_workspace_item(app: &AppHandle, id: &str, saved_browser: bool) -> Result<(), String> {
    show_workspace_request(
        app,
        json!({
            "action": if saved_browser { "edit-saved-browser" } else { "edit-workspace" },
            "id": id,
        }),
    )
}

fn show_workspace_request(app: &AppHandle, request: serde_json::Value) -> Result<(), String> {
    let runtime = app.state::<crate::Runtime>();
    let mut pending = runtime.control_request.lock().map_err(|e| e.to_string())?;
    if !pending.is_empty() {
        return Err("Window Warp is handling another request. Try again.".into());
    }
    pending.push_back(request);
    drop(pending);
    crate::show(app);
    app.emit("warp-control", ()).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn dispatch(app: &AppHandle, action: &str) {
    if !is_control(action) {
        return;
    }
    if action == "update-workspace" {
        if !app
            .state::<crate::Runtime>()
            .enabled
            .lock()
            .map(|enabled| *enabled)
            .unwrap_or(false)
        {
            return;
        }
        let _dispatch = WORKSPACE_DISPATCH
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let sequence = WORKSPACE_CAPTURE_SEQUENCE.fetch_add(1, Ordering::SeqCst) + 1;
        let notice_id = crate::sync_notice::begin(app, "Syncing workspace…");
        let app = app.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if let Err(error) = capture_workspace(&app, sequence, notice_id) {
                crate::sync_notice::finish(
                    &app,
                    notice_id,
                    "error",
                    "Workspace sync failed. Open Window Warp for details.",
                );
                let _ = publish_workspace(
                    &app,
                    sequence,
                    json!({"action":"workspace-capture-failed", "captureId":sequence, "noticeId":notice_id, "error":error}),
                    true,
                );
            }
        });
        return;
    }
    let runtime = app.state::<crate::Runtime>();
    let needs_capture_slot = action != "toggle-pause";
    if needs_capture_slot {
        let mut queue = CONTROL_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
        if !queue.start(
            &runtime.control_busy,
            action == "open-editor",
            action == "sync-browser",
        ) {
            return;
        }
    }
    let app = app.clone();
    let mut action = action.to_string();
    tauri::async_runtime::spawn_blocking(move || {
        let runtime = app.state::<crate::Runtime>();
        let mut guard = ControlGuard {
            busy: &runtime.control_busy,
            armed: needs_capture_slot,
        };
        loop {
            if let Err(error) = run(&app, &action) {
                let _ = app.emit("warp-error", error);
                crate::show(&app);
                // Do not replay editor presses after a failed popup, but keep
                // an independent browser sync requested in the meantime.
                if needs_capture_slot {
                    let mut queue = CONTROL_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                    queue.pending_editor = 0;
                    if queue.next_browser_sync() {
                        action = "sync-browser".to_string();
                        continue;
                    }
                }
                break;
            }
            if !needs_capture_slot {
                break;
            }
            let mut queue = CONTROL_QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            if queue.next_editor() {
                action = "open-editor".to_string();
            } else if queue.next_browser_sync() {
                action = "sync-browser".to_string();
            } else {
                // Disarm under the lock: a new dispatch must not have its
                // busy flag cleared by this worker's Drop implementation.
                guard.armed = false;
                queue.clear(&runtime.control_busy);
                break;
            }
        }
    });
}

fn run(app: &AppHandle, action: &str) -> Result<(), String> {
    if action == "toggle-pause" {
        crate::toggle_enabled(app)?;
        return Ok(());
    }
    if !*app
        .state::<crate::Runtime>()
        .enabled
        .lock()
        .map_err(|e| e.to_string())?
    {
        return Ok(());
    }
    let request = match action {
        "open-workspaces" => return crate::workspace_launcher::show(app),
        "open-editor" => {
            let window = app
                .get_webview_window("quick")
                .ok_or("The shortcut popup is unavailable.")?;
            let runtime = app.state::<crate::Runtime>();
            if runtime
                .quick_open
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                #[cfg(windows)]
                crate::platform::stop_recording();
                #[cfg(target_os = "linux")]
                {
                    let _ = crate::linux_override::set_recording(false);
                }
                crate::show(app);
                let _ = window.hide();
                if let Ok(name) = runtime.quick_app.lock() {
                    if let Some(name) = name.clone().filter(|name| !name.is_empty()) {
                        let _ = app.emit("reveal-app", name);
                    }
                }
                return Ok(());
            }
            let active = focused_window(app)?;
            let name = active
                .as_ref()
                .map(app_label)
                .filter(|name| !name.is_empty());
            if let Ok(mut saved) = app.state::<crate::Runtime>().quick_app.lock() {
                *saved = name.clone();
            }
            let config = crate::get_config(app.clone()).ok();
            let index = config.as_ref().and_then(|config| {
                active
                    .as_ref()
                    .and_then(|window| app_binding_index(config, window))
            });
            let matched = index.and_then(|index| {
                config
                    .as_ref()
                    .and_then(|config| config.bindings.get(index))
            });
            let payload = json!({
                "window": active,
                "label": matched.map(|binding| binding.label.clone()).or(name.clone()),
                "shortcut": matched.map(|binding| binding.shortcut.clone()).unwrap_or_default(),
                "bindingIndex": index,
                "mainMonitorAction": matched.map(|binding| binding.main_monitor_action.clone()),
                "burnerLayout": matched.map(|binding| binding.burner_layout.clone()),
            });
            if let Ok(mut edit) = app.state::<crate::Runtime>().quick_edit.lock() {
                *edit = Some(payload.clone());
            }
            app.state::<crate::Runtime>()
                .quick_open
                .store(true, std::sync::atomic::Ordering::SeqCst);
            let _ = window.center();
            window.show().map_err(|e| e.to_string())?;
            let _ = window.set_focus();
            app.emit("quick-edit", payload).map_err(|e| e.to_string())?;
            return Ok(());
        }
        "sync-browser" => {
            let notice_id = crate::sync_notice::begin(app, "Syncing browser tabs…");
            json!({"action":action, "noticeId":notice_id})
        }
        _ => return Err("Unknown application shortcut.".into()),
    };
    let notice_id = request.get("noticeId").and_then(|value| value.as_u64());
    let result = (|| {
        app.state::<crate::Runtime>()
            .control_request
            .lock()
            .map_err(|e| e.to_string())?
            .push_back(request);
        if notice_id.is_none() || app.get_webview_window("sync-status").is_none() {
            crate::show(app);
        }
        app.emit("warp-control", ()).map_err(|e| e.to_string())
    })();
    if result.is_err() {
        if let Some(id) = notice_id {
            crate::sync_notice::finish(
                app,
                id,
                "error",
                "Browser sync failed. Open Window Warp for details.",
            );
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::{app_binding_index, ControlQueue};
    use crate::workspaces::WindowInfo;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn editor_presses_wait_for_the_popup_operation() {
        let busy = AtomicBool::new(false);
        let mut queue = ControlQueue::default();

        assert!(
            queue.start(&busy, true, false),
            "first press starts opening the popup"
        );
        assert!(
            !queue.start(&busy, true, false),
            "second press must wait until opening finishes"
        );
        assert!(
            !queue.start(&busy, true, false),
            "a third distinct press is also preserved"
        );
        assert!(
            queue.next_editor(),
            "second press opens the main editor after the popup"
        );
        assert!(queue.next_editor(), "third press runs after the second");
        assert!(!queue.next_editor());
        queue.clear(&busy);
        assert!(!busy.load(Ordering::SeqCst));
        assert!(
            queue.start(&busy, true, false),
            "later presses can start normally"
        );
    }

    #[test]
    fn unrelated_busy_actions_do_not_queue_editor_presses() {
        let busy = AtomicBool::new(false);
        let mut queue = ControlQueue::default();

        assert!(queue.start(&busy, false, false));
        assert!(!queue.start(&busy, true, false));
        assert!(!queue.next_editor());
        queue.clear(&busy);
        assert!(queue.start(&busy, true, false));
        assert!(!queue.start(&busy, false, false));
        assert!(
            !queue.next_editor(),
            "other controls keep their existing busy behavior"
        );
        queue.clear(&busy);
    }

    #[test]
    fn browser_sync_waits_for_a_busy_control_and_coalesces_repeats() {
        let busy = AtomicBool::new(false);
        let mut queue = ControlQueue::default();

        assert!(queue.start(&busy, true, false));
        assert!(!queue.start(&busy, false, true));
        assert!(!queue.start(&busy, false, true));
        assert!(!queue.start(&busy, true, false));
        assert!(queue.next_editor());
        assert!(!queue.next_editor());
        assert!(queue.next_browser_sync());
        assert!(!queue.next_browser_sync());
        assert!(!queue.start(&busy, true, false));
        assert!(
            !queue.next_editor(),
            "editor presses are not queued during browser sync"
        );
        queue.clear(&busy);
        assert!(queue.start(&busy, false, true));
    }

    fn window(app_id: &str, title: &str) -> WindowInfo {
        serde_json::from_value(serde_json::json!({
            "id": "10",
            "pid": 7,
            "title": title,
            "appId": app_id,
            "desktopId": "",
            "path": format!("C:\\Apps\\{app_id}"),
            "rect": {"x":0,"y":0,"width":800,"height":600},
            "workArea": {"x":0,"y":0,"width":1920,"height":1080},
            "monitor": 1,
            "monitorName": "main",
            "maximizedHorizontal": false,
            "maximizedVertical": false,
            "fullscreen": false,
            "minimized": false,
            "active": true
        }))
        .unwrap()
    }

    #[test]
    fn popup_uses_the_same_discord_binding_the_list_shows() {
        let config = crate::config::Config::default();
        let index =
            app_binding_index(&config, &window("discord.exe", "Friends - Discord")).unwrap();
        let binding = &config.bindings[index];
        assert_eq!(binding.label, "Discord");
        assert_eq!(binding.shortcut, "Super+D");
        assert!(
            app_binding_index(&config, &window("Code.exe", "Discord notes")).is_none()
                || config.bindings
                    [app_binding_index(&config, &window("Code.exe", "Discord notes")).unwrap()]
                .label
                    == "Code"
        );
        let code = app_binding_index(&config, &window("Code.exe", "Discord notes")).unwrap();
        assert_eq!(config.bindings[code].shortcut, "Super+F");
        assert_ne!(config.bindings[code].shortcut, "Super+D");
    }
}
