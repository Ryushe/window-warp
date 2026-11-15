//! Workspace launcher state and the ordered favorites used by the radial.
use serde::Serialize;
#[cfg(windows)]
use std::sync::atomic::AtomicBool;
use std::{
    collections::HashSet,
    fs,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};
use tauri::{AppHandle, Emitter, Manager};

pub type Radial = crate::radial::WorkspacePicker;
const MAX_FAVORITES: usize = 8;
struct LauncherState {
    generation: u64,
    selection: Option<String>,
}
impl LauncherState {
    fn accepts(&self, generation: Option<u64>) -> bool {
        generation.is_none_or(|generation| generation == self.generation)
    }
    fn take_selection(&mut self, generation: u64) -> Option<String> {
        if self.accepts(Some(generation)) {
            self.selection.take()
        } else {
            None
        }
    }
}
static STATE: Mutex<LauncherState> = Mutex::new(LauncherState {
    generation: 0,
    selection: None,
});
static FOCUS_EPOCH: AtomicU64 = AtomicU64::new(0);
#[cfg(windows)]
static SHOW_WITH_SUPER: AtomicBool = AtomicBool::new(false);
#[cfg(windows)]
static KEEP_AFTER_BLUR: AtomicBool = AtomicBool::new(false);

pub fn focus_changed(focused: bool) {
    if focused {
        FOCUS_EPOCH.fetch_add(1, Ordering::SeqCst);
    }
    #[cfg(windows)]
    if !focused {
        let super_release =
            crate::platform::super_key_down() || crate::platform::super_key_recently_released();
        KEEP_AFTER_BLUR.store(
            SHOW_WITH_SUPER.swap(false, Ordering::SeqCst)
                && super_release
                && !crate::platform::mouse_down(),
            Ordering::SeqCst,
        );
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherWorkspace {
    pub(crate) id: String,
    pub(crate) name: String,
    window_count: usize,
}
#[derive(Serialize)]
pub struct LauncherData {
    workspaces: Vec<LauncherWorkspace>,
    favorites: Vec<String>,
    generation: u64,
}

fn favorites_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    Ok(app
        .path()
        .app_config_dir()
        .map_err(|e| e.to_string())?
        .join("workspace-favorites.json"))
}
fn read_favorites(app: &AppHandle) -> Result<Vec<String>, String> {
    match fs::read_to_string(favorites_path(app)?) {
        Ok(text) => {
            let ids: Vec<String> = serde_json::from_str(&text).map_err(|e| {
                format!(
                    "Cannot read workspace favorites: {e}. The original file has been preserved."
                )
            })?;
            validate_favorites(&ids, None)?;
            Ok(ids)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("Cannot read workspace favorites: {e}")),
    }
}
fn validate_favorites(ids: &[String], valid: Option<&HashSet<&str>>) -> Result<(), String> {
    if ids.len() > MAX_FAVORITES {
        return Err("Choose at most eight favorite workspaces for the radial.".into());
    }
    let mut seen = HashSet::new();
    for id in ids {
        if id.is_empty() || !seen.insert(id) {
            return Err("Favorites must contain distinct workspaces.".into());
        }
        if valid.is_some_and(|workspaces| !workspaces.contains(id.as_str())) {
            return Err("A workspace was removed. Refresh the list and try again.".into());
        }
    }
    Ok(())
}
fn load_data(app: &AppHandle) -> Result<LauncherData, String> {
    let runtime = app.state::<crate::Runtime>();
    let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
    let store = crate::workspaces::load(app)?;
    let workspaces: Vec<_> = store
        .profiles
        .into_iter()
        .map(|workspace| LauncherWorkspace {
            id: workspace.id,
            name: workspace.name,
            window_count: workspace.items.len(),
        })
        .collect();
    let existing: HashSet<&str> = workspaces.iter().map(|w| w.id.as_str()).collect();
    let favorites = read_favorites(app)?
        .into_iter()
        .filter(|id| existing.contains(id.as_str()))
        .collect();
    Ok(LauncherData {
        workspaces,
        favorites,
        generation: STATE.lock().map_err(|e| e.to_string())?.generation,
    })
}

#[tauri::command]
pub fn workspace_launcher_data(app: AppHandle) -> Result<LauncherData, String> {
    load_data(&app)
}

pub fn favorite_workspaces(app: &AppHandle) -> Result<Vec<LauncherWorkspace>, String> {
    let data = load_data(app)?;
    Ok(data
        .favorites
        .iter()
        .filter_map(|id| data.workspaces.iter().find(|w| &w.id == id).cloned())
        .collect())
}

#[tauri::command]
pub fn set_workspace_favorites(app: AppHandle, ids: Vec<String>) -> Result<(), String> {
    let runtime = app.state::<crate::Runtime>();
    let _guard = runtime.workspace_io.lock().map_err(|e| e.to_string())?;
    let store = crate::workspaces::load(&app)?;
    let valid: HashSet<&str> = store.profiles.iter().map(|w| w.id.as_str()).collect();
    validate_favorites(&ids, Some(&valid))?;
    // Do not overwrite malformed preferences through an incidental save.
    read_favorites(&app)?;
    let path = favorites_path(&app)?;
    let directory = path.parent().ok_or("Cannot locate workspace favorites.")?;
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let temporary = directory.join("workspace-favorites.json.tmp");
    fs::write(
        &temporary,
        serde_json::to_vec_pretty(&ids).map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("Cannot save workspace favorites: {e}"))?;
    fs::rename(temporary, path).map_err(|e| format!("Cannot save workspace favorites: {e}"))
}

fn show_window(app: &AppHandle, selection: Option<String>) -> Result<(), String> {
    let window = app
        .get_webview_window("workspace-launcher")
        .ok_or("The workspace launcher is unavailable.")?;
    // Serialize the generation check with native show/hide so an old request
    // cannot close or consume the selection of a newer invocation.
    let mut state = STATE.lock().map_err(|e| e.to_string())?;
    state.generation = state.generation.wrapping_add(1);
    state.selection = selection;
    FOCUS_EPOCH.fetch_add(1, Ordering::SeqCst);
    #[cfg(windows)]
    SHOW_WITH_SUPER.store(
        crate::platform::super_key_down() || crate::platform::super_key_recently_released(),
        Ordering::SeqCst,
    );
    let result = (|| -> Result<(), String> {
        window.show().map_err(|e| e.to_string())?;
        window.set_focus().map_err(|e| e.to_string())?;
        window
            .emit("workspace-launcher-open", state.generation)
            .map_err(|e| e.to_string())
    })();
    if result.is_err() {
        state.selection = None;
    }
    result
}
pub fn show(app: &AppHandle) -> Result<(), String> {
    show_window(app, None)
}
pub fn show_selected(app: &AppHandle, id: String) -> Result<(), String> {
    show_window(app, Some(id))
}
#[tauri::command]
pub fn take_workspace_launcher_selection(generation: u64) -> Result<Option<String>, String> {
    let mut state = STATE.lock().map_err(|e| e.to_string())?;
    Ok(state.take_selection(generation))
}
#[tauri::command]
pub fn hide_workspace_launcher(app: AppHandle, generation: Option<u64>) -> Result<(), String> {
    let window = app
        .get_webview_window("workspace-launcher")
        .ok_or("The workspace launcher is unavailable.")?;
    let state = STATE.lock().map_err(|e| e.to_string())?;
    if !state.accepts(generation) {
        return Ok(());
    }
    window.hide().map_err(|e| e.to_string())?;
    FOCUS_EPOCH.fetch_add(1, Ordering::SeqCst);
    Ok(())
}

/// Windows may move focus to the taskbar when Win is released after the base
/// key. Preserve the launcher in that case, while still dismissing a later
/// click outside it. The hook supplies the Win-key state, not GetAsyncKeyState.
#[tauri::command]
pub fn dismiss_workspace_launcher_on_blur(
    app: AppHandle,
    event_epoch: u64,
) -> Result<bool, String> {
    #[cfg(not(windows))]
    let _ = event_epoch;
    let window = app
        .get_webview_window("workspace-launcher")
        .ok_or("The workspace launcher is unavailable.")?;
    if window.is_focused().map_err(|e| e.to_string())? {
        return Ok(false);
    }
    #[cfg(windows)]
    if KEEP_AFTER_BLUR.swap(false, Ordering::SeqCst) && !crate::platform::mouse_down() {
        let epoch = FOCUS_EPOCH.load(Ordering::SeqCst);
        std::thread::spawn(move || loop {
            if FOCUS_EPOCH.load(Ordering::SeqCst) != epoch
                || !window.is_visible().unwrap_or(false)
                || window.is_focused().unwrap_or(true)
            {
                break;
            }
            if crate::platform::mouse_down() {
                let outside = match (
                    window.outer_position(),
                    window.outer_size(),
                    crate::platform::pointer(&app),
                ) {
                    (Ok(position), Ok(size), Ok(point)) => {
                        let (x, y) = (i64::from(point.x), i64::from(point.y));
                        x < i64::from(position.x)
                            || y < i64::from(position.y)
                            || x >= i64::from(position.x) + i64::from(size.width)
                            || y >= i64::from(position.y) + i64::from(size.height)
                    }
                    _ => false,
                };
                if outside && FOCUS_EPOCH.load(Ordering::SeqCst) == epoch {
                    let _ = window.emit("workspace-launcher-dismiss-request", event_epoch);
                    while crate::platform::mouse_down()
                        && FOCUS_EPOCH.load(Ordering::SeqCst) == epoch
                    {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        });
        return Ok(false);
    }
    Ok(true)
}
#[tauri::command]
pub fn show_workspace_manager(app: AppHandle, generation: Option<u64>) -> Result<(), String> {
    crate::app_actions::show_workspaces(&app)?;
    hide_workspace_launcher(app, generation)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn favorites_are_ordered_unique_known_and_bounded() {
        let valid = HashSet::from(["first", "second"]);
        assert!(validate_favorites(&["second".into(), "first".into()], Some(&valid)).is_ok());
        assert!(validate_favorites(&["first".into(), "first".into()], Some(&valid)).is_err());
        assert!(validate_favorites(&["missing".into()], Some(&valid)).is_err());
        assert!(
            validate_favorites(&(0..9).map(|n| n.to_string()).collect::<Vec<_>>(), None).is_err()
        );
    }
    #[test]
    fn stale_requests_cannot_hide_or_consume_a_newer_launcher_selection() {
        let mut state = LauncherState {
            generation: 4,
            selection: Some("work".into()),
        };
        assert!(!state.accepts(Some(3)));
        assert_eq!(state.take_selection(3), None);
        assert!(state.accepts(Some(4)));
        assert_eq!(state.take_selection(4).as_deref(), Some("work"));
        assert_eq!(state.take_selection(4), None);
    }
}
