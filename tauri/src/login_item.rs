//! Opening the app at login. The demo never touches the real login item and shows it on.

use crate::model::Model;
use tauri::{AppHandle, State};
use tauri_plugin_autostart::{AutoLaunchManager, ManagerExt};

fn manager(app: &AppHandle) -> Option<State<'_, AutoLaunchManager>> {
    let demo = Model::of(app).demo;
    (!demo).then(|| app.autolaunch())
}

pub fn is_on(app: &AppHandle) -> bool {
    manager(app).is_none_or(|m| m.is_enabled().unwrap_or(false))
}

pub fn set(app: &AppHandle, on: bool) -> Result<(), String> {
    let Some(manager) = manager(app) else { return Ok(()) };
    if on { manager.enable() } else { manager.disable() }.map_err(|e| e.to_string())
}

/// Opts in on the first run; afterwards the toggle decides. An item that is on is pointed again
/// at this copy, in case an update or a reinstall moved it.
pub fn set_up(app: &AppHandle) {
    let Some(manager) = manager(app) else { return };
    let first = Model::of(app).first_login_item_setup();
    if first || manager.is_enabled().unwrap_or(false) {
        let _ = manager.enable();
    }
}
