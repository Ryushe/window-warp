//! Animations outside a page: windows moving across the desktop, and progress
//! for pages that show a workspace opening. Settings owns the on/off choice and
//! the main page reports it here, already combined with the system's own
//! reduce-motion setting.
use crate::{geometry::Rect, workspaces::Workspace};
use serde::Serialize;
use tauri::{AppHandle, Emitter};

#[tauri::command]
pub async fn set_motion(app: AppHandle, on: bool) {
    // Off the main thread: KDE answers over D-Bus.
    let _ =
        tauri::async_runtime::spawn_blocking(move || crate::platform::set_motion(&app, on)).await;
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Piece {
    label: String,
    rect: Rect,
    work_area: Rect,
}
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase", tag = "step")]
enum Progress<'a> {
    Start {
        id: &'a str,
        items: Vec<Piece>,
    },
    Item {
        id: &'a str,
        index: usize,
        restored: bool,
    },
    End {
        id: &'a str,
    },
}

/// A workspace that is opening. Dropping it closes the portal.
pub struct Opening<'a> {
    app: &'a AppHandle,
    id: &'a str,
    _portal: crate::platform::WorkspaceMotion,
}
impl<'a> Opening<'a> {
    pub fn start(app: &'a AppHandle, workspace: &'a Workspace) -> Self {
        let id = workspace.id.as_str();
        let items = workspace
            .items
            .iter()
            .map(|item| Piece {
                label: item.label.clone(),
                rect: item.window.rect,
                work_area: item.window.work_area,
            })
            .collect();
        let _ = app.emit("workspace-progress", Progress::Start { id, items });
        Self {
            app,
            id,
            _portal: crate::platform::workspace_motion(
                app,
                &workspace
                    .items
                    .iter()
                    .map(|item| &item.window)
                    .collect::<Vec<_>>(),
            ),
        }
    }
    pub fn item(&self, index: usize, restored: bool) {
        let id = self.id;
        let _ = self.app.emit(
            "workspace-progress",
            Progress::Item {
                id,
                index,
                restored,
            },
        );
    }
}
impl Drop for Opening<'_> {
    fn drop(&mut self) {
        let _ = self
            .app
            .emit("workspace-progress", Progress::End { id: self.id });
    }
}
