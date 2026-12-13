//! Self-update from the signed GitHub releases (`latest.json`).

use crate::model::Model;
use crate::{panel_visible, set_notice};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

/// Set while a check or download runs, so the periodic check and the button never install twice.
static UPDATING: AtomicBool = AtomicBool::new(false);

/// Development builds (0.0.0) and the demo never replace themselves with a release.
pub fn enabled(app: &AppHandle) -> bool {
    !app.state::<Mutex<Model>>().lock().unwrap().demo && app.package_info().version.to_string() != "0.0.0"
}

/// Installs a newer signed build and restarts once the panel is closed, so it never vanishes
/// under the user's cursor. Windows' installer closes the app itself.
/// Once an update is found the panel shows its progress; `manual` (the button) also reports the check itself.
pub fn check(app: &AppHandle, manual: bool) {
    if UPDATING.swap(true, Ordering::SeqCst) {
        return if manual { set_notice(app, Some("Already checking for updates".into())) };
    }
    let say = |text: String| if manual { set_notice(app, Some(text)) };
    let done = |text: String| {
        UPDATING.store(false, Ordering::SeqCst);
        say(text);
    };
    let Ok(updater) = app.updater() else { return done("Updates are unavailable".into()) };
    say("Checking for updates…".into());
    let update = match tauri::async_runtime::block_on(updater.check()) {
        Ok(Some(update)) => update,
        Ok(None) => return done(format!("v{} is the latest version", app.package_info().version)),
        Err(e) => {
            eprintln!("update check failed: {e}");
            return done("Could not check for updates".into());
        }
    };
    set_notice(app, Some(format!("Downloading v{}…", update.version)));
    let model = app.state::<Mutex<Model>>();
    let remember_from = |from: Option<String>| {
        let mut model = model.lock().unwrap();
        model.state.updated_from = from;
        model.save_state();
    };
    remember_from(Some(app.package_info().version.to_string()));
    if let Err(e) = tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {})) {
        eprintln!("update to {} failed: {e}", update.version);
        remember_from(None);
        UPDATING.store(false, Ordering::SeqCst);
        return set_notice(app, Some(format!("Could not install v{}", update.version)));
    }
    model.lock().unwrap().restart_ready = true;
    set_notice(app, Some(format!("v{} installed, restarts when the panel closes", update.version)));
    // Open now: close_panel restarts when it closes.
    if !panel_visible(app) {
        app.restart();
    }
}
