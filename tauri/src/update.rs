//! Self-update from the signed GitHub releases (`latest.json`).

use crate::model::Model;
use crate::panel::{self, set_notice};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_updater::UpdaterExt;

const CHECK_EVERY: Duration = Duration::from_secs(6 * 3600);

/// Set while a check or download runs, so the periodic check and the button never install twice.
static UPDATING: AtomicBool = AtomicBool::new(false);

/// Development builds (0.0.0) and the demo never replace themselves with a release.
fn enabled(app: &AppHandle) -> bool {
    !Model::of(app).demo && app.package_info().version.to_string() != "0.0.0"
}

/// Says once, on the first launch after an update, which version now runs.
pub fn announce(app: &AppHandle) {
    let version = app.package_info().version.to_string();
    let mut model = Model::of(app);
    let Some(from) = model.take_updated_from() else { return };
    if from != version {
        let text = format!("Updated to v{version}");
        let _ = app.notification().builder().title("Claude Usage Bar").body(&text).show();
        model.notice = Some(text);
    }
}

pub fn check_periodically(app: &AppHandle) {
    if !enabled(app) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(10));
        check(&app, false);
        std::thread::sleep(CHECK_EVERY);
    });
}

/// The button: says how the check went.
pub fn check_now(app: &AppHandle) {
    if !enabled(app) {
        return set_notice(app, Some("Development builds do not update".into()));
    }
    let app = app.clone();
    std::thread::spawn(move || check(&app, true));
}

/// Installs a newer signed build and restarts once the panel is closed, so it never vanishes
/// under the user's cursor. Windows' installer closes the app itself.
/// Once an update is found the panel shows its progress; `manual` also reports the check itself.
fn check(app: &AppHandle, manual: bool) {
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
    Model::of(app).set_updated_from(Some(app.package_info().version.to_string()));
    if let Err(e) = tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {})) {
        eprintln!("update to {} failed: {e}", update.version);
        Model::of(app).set_updated_from(None);
        UPDATING.store(false, Ordering::SeqCst);
        return set_notice(app, Some(format!("Could not install v{}", update.version)));
    }
    Model::of(app).restart_ready = true;
    set_notice(app, Some(format!("v{} installed, restarts when the panel closes", update.version)));
    // Open now: panel::close restarts when it closes.
    if !panel::is_visible(app) {
        app.restart();
    }
}
