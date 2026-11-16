//! Short, non-focusing feedback for sync shortcuts.
use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, WebviewWindowBuilder};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    id: u64,
    revision: u64,
    phase: String,
    message: String,
}

#[derive(Default)]
struct NoticeState {
    next: u64,
    revision: u64,
    current: Option<Notice>,
    visible: bool,
}
impl NoticeState {
    fn start(&mut self, message: &str) -> Notice {
        self.next = self.next.wrapping_add(1);
        self.revision = self.revision.wrapping_add(1);
        let notice = Notice {
            id: self.next,
            revision: self.revision,
            phase: "progress".into(),
            message: message.into(),
        };
        self.current = Some(notice.clone());
        self.visible = true;
        notice
    }
    fn finish(&mut self, id: u64, phase: &str, message: &str) -> Option<Notice> {
        if !self.current.as_ref().is_some_and(|notice| {
            notice.id == id
                && (notice.phase == "progress"
                    || (notice.phase == "review" && (phase == "success" || phase == "error"))
                    || (notice.phase == "error" && phase == "success"))
        }) {
            return None;
        }
        self.revision = self.revision.wrapping_add(1);
        let notice = Notice {
            id,
            revision: self.revision,
            phase: phase.into(),
            message: message.into(),
        };
        self.current = Some(notice.clone());
        self.visible = true;
        Some(notice)
    }
}
static STATE: Mutex<NoticeState> = Mutex::new(NoticeState {
    next: 0,
    revision: 0,
    current: None,
    visible: false,
});

pub fn install(app: &AppHandle) -> Result<(), String> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "sync-status")
        .ok_or("The sync feedback window is unavailable.")?;
    // Share WebView settings with the configured windows, but keep feedback
    // optional so a platform failure cannot prevent Window Warp from starting.
    let window = WebviewWindowBuilder::from_config(app, config)
        .and_then(|builder| builder.build())
        .map_err(|error| error.to_string())?;
    #[cfg(windows)]
    let _ = window.set_ignore_cursor_events(true);
    #[cfg(not(windows))]
    let _ = window;
    Ok(())
}

fn show(app: &AppHandle, notice: &Notice) {
    let Some(window) = app.get_webview_window("sync-status") else {
        return;
    };
    let _ = window.emit("warp-sync-notice", notice);
    let pointer = app.cursor_position().ok();
    let monitors = app.available_monitors().unwrap_or_default();
    let monitor = pointer
        .and_then(|pointer| {
            monitors.iter().find(|monitor| {
                let area = monitor.work_area();
                pointer.x >= f64::from(area.position.x)
                    && pointer.y >= f64::from(area.position.y)
                    && pointer.x < f64::from(area.position.x) + f64::from(area.size.width)
                    && pointer.y < f64::from(area.position.y) + f64::from(area.size.height)
            })
        })
        .or_else(|| monitors.first());
    if let Some(monitor) = monitor {
        let area = monitor.work_area();
        let size = window.outer_size().unwrap_or_else(|_| {
            tauri::PhysicalSize::new(
                (380.0 * monitor.scale_factor()) as u32,
                (86.0 * monitor.scale_factor()) as u32,
            )
        });
        let x =
            i64::from(area.position.x) + i64::from(area.size.width) - i64::from(size.width) - 20;
        let y = i64::from(area.position.y) + 20;
        let _ = window.set_position(tauri::PhysicalPosition::new(
            x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        ));
    }
    #[cfg(windows)]
    if let Ok(hwnd) = window.hwnd() {
        let _ = crate::platform::move_own_window_to_current_desktop(hwnd.0 as isize);
    }
    if window.show().is_ok() {
        // GTK realizes the hidden window when it is first shown. Applying the
        // click-through region before that can access an unrealized surface.
        #[cfg(target_os = "linux")]
        let _ = window.set_ignore_cursor_events(true);
    }
}

pub fn begin(app: &AppHandle, message: &str) -> u64 {
    let notice = STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .start(message);
    queue_show(app, notice.clone());
    notice.id
}

pub fn finish(app: &AppHandle, id: u64, phase: &str, message: &str) -> bool {
    let notice = STATE
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .finish(id, phase, message);
    if let Some(notice) = notice {
        queue_show(app, notice);
        true
    } else {
        false
    }
}

fn queue_show(app: &AppHandle, notice: Notice) {
    let app = app.clone();
    std::thread::spawn(move || {
        let allowed = STATE.lock().ok().is_some_and(|state| {
            state.visible
                && state
                    .current
                    .as_ref()
                    .is_some_and(|current| current.revision == notice.revision)
        });
        if !allowed {
            return;
        }
        show(&app, &notice);
        let (visible, latest) = STATE
            .lock()
            .map(|state| (state.visible, state.current.clone()))
            .unwrap_or_default();
        if visible {
            if let Some(current) = latest.filter(|current| current.revision != notice.revision) {
                queue_show(&app, current);
            }
        } else {
            if let Some(window) = app.get_webview_window("sync-status") {
                let _ = window.hide();
            }
            let current = STATE
                .lock()
                .ok()
                .and_then(|state| state.visible.then(|| state.current.clone()).flatten());
            if let Some(current) = current {
                queue_show(&app, current);
            }
        }
    });
}

pub fn needs_review(id: u64) -> bool {
    STATE.lock().ok().is_some_and(|state| {
        state.current.as_ref().is_some_and(|notice| {
            notice.id == id && (notice.phase == "review" || notice.phase == "error")
        })
    })
}

#[tauri::command]
pub fn current_sync_notice() -> Option<Notice> {
    STATE
        .lock()
        .ok()
        .and_then(|state| state.visible.then(|| state.current.clone()).flatten())
}

#[tauri::command]
pub fn finish_sync_notice(
    app: AppHandle,
    id: u64,
    phase: String,
    message: String,
) -> Result<bool, String> {
    if !["success", "review", "error"].contains(&phase.as_str())
        || message.trim().is_empty()
        || message.chars().count() > 240
    {
        return Err("Invalid sync feedback.".into());
    }
    let accepted = finish(&app, id, &phase, &message);
    if accepted && (phase == "review" || phase == "error") {
        crate::show_sync_review(&app, id);
    }
    Ok(accepted)
}

#[tauri::command]
pub fn hide_sync_notice(app: AppHandle, id: u64, revision: u64) {
    let hide = {
        let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
        let matches = state.current.as_ref().is_some_and(|notice| {
            notice.id == id && notice.revision == revision && notice.phase != "progress"
        });
        if matches {
            state.visible = false;
        }
        matches
    };
    if !hide {
        return;
    }
    if let Some(window) = app.get_webview_window("sync-status") {
        let _ = window.hide();
    }
    let current = STATE
        .lock()
        .ok()
        .and_then(|state| state.visible.then(|| state.current.clone()).flatten());
    if let Some(current) = current {
        queue_show(&app, current);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn older_completions_cannot_replace_a_newer_sync_notice() {
        let mut state = NoticeState::default();
        let first = state.start("Syncing workspace…");
        let second = state.start("Syncing browser…");
        assert!(state.finish(first.id, "success", "Old success").is_none());
        let done = state
            .finish(second.id, "success", "Browser synced")
            .unwrap();
        assert!(done.revision > second.revision);
        assert!(state.finish(second.id, "error", "Late error").is_none());
        assert_eq!(state.current.unwrap().message, "Browser synced");
    }

    #[test]
    fn review_can_finish_after_the_user_saves() {
        let mut state = NoticeState::default();
        let started = state.start("Syncing workspace…");
        assert!(state
            .finish(started.id, "review", "Review needed")
            .is_some());
        assert!(state
            .finish(started.id, "success", "Workspace synced")
            .is_some());
    }
}
