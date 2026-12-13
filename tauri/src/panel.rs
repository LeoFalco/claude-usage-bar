//! The panel window and the tray: keeping them in step with the model, and how the panel opens and closes.

use crate::login_item;
use crate::model::{Model, TrayLook};
use serde_json::Value;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::tray::TrayIcon;
use tauri::{AppHandle, Emitter, LogicalSize, Manager};
use tauri_plugin_positioner::{Position, WindowExt};

pub const TRAY: &str = "main";
const PANEL: &str = "panel";

/// Only on the main thread: the tray handle counts its references without atomics (Rc inside
/// tray-icon), and a copy dropped elsewhere raced the main thread and crashed the app.
pub fn dress(tray: &TrayIcon, look: &TrayLook) {
    let _ = tray.set_tooltip(Some(&look.text));
    // macOS shows the title in the menu bar; AppIndicator hosts (Ubuntu) next to the icon.
    #[cfg(not(target_os = "windows"))]
    let _ = tray.set_title(Some(&look.text));
    #[cfg(not(target_os = "macos"))]
    let _ = tray.set_icon(Some(crate::tray_icon::image(look.top, look.failed)));
}

/// What the page lays out.
pub fn view(app: &AppHandle) -> Value {
    let opens = login_item::is_on(app);
    Model::of(app).view(opens)
}

/// Changes the model, then shows the result in the panel and the tray. The lock is let go first:
/// the tray and the page wait for the main thread, which can itself be waiting for this lock in a
/// command (a deadlock otherwise).
pub fn change<R>(app: &AppHandle, f: impl FnOnce(&mut Model) -> R) -> R {
    let result = f(&mut Model::of(app));
    publish(app);
    result
}

pub fn publish(app: &AppHandle) {
    let look = Model::of(app).tray();
    let _ = app.emit("view", view(app));
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = handle.tray_by_id(TRAY) {
            dress(&tray, &look);
        }
    });
}

/// The translucent material and corner radius of native popovers.
#[cfg_attr(not(target_os = "macos"), allow(unused_variables))]
pub fn set_up(app: &AppHandle) {
    #[cfg(target_os = "macos")]
    if let Some(window) = app.get_webview_window(PANEL) {
        use tauri::window::{Effect, EffectState, EffectsBuilder};
        let _ = window.set_effects(EffectsBuilder::new().effect(Effect::Popover).state(EffectState::Active).radius(12.0).build());
    }
}

pub fn set_notice(app: &AppHandle, text: Option<String>) {
    change(app, |model| model.notice = text);
}

pub fn is_visible(app: &AppHandle) -> bool {
    app.get_webview_window(PANEL).and_then(|w| w.is_visible().ok()).unwrap_or(false)
}

pub fn show(app: &AppHandle) {
    let Some(window) = app.get_webview_window(PANEL) else { return };
    // Linux trays do not report where the icon is. On Windows the plugin puts it above the icon,
    // below only when the taskbar is at the top.
    #[cfg(not(target_os = "linux"))]
    let placed = window.move_window(Position::TrayCenter).is_ok();
    #[cfg(target_os = "linux")]
    let placed = false;
    if !placed {
        let _ = window.move_window(Position::TopRight);
    }
    // Native menus hang a few points below the menu bar (the top of the work area).
    #[cfg(target_os = "macos")]
    if let (Ok(at), Ok(scale)) = (window.outer_position(), window.scale_factor()) {
        let top = window.current_monitor().ok().flatten().map_or(at.y, |m| m.work_area().position.y);
        let _ = window.set_position(tauri::PhysicalPosition::new(at.x, top + (6.0 * scale) as i32));
    }
    // Recomputes "Updated 3 min ago" for the panel about to show.
    publish(app);
    let _ = window.show();
    let _ = window.set_focus();
}

/// Every way the panel closes; an installed update waits for this to restart.
pub fn close(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.hide();
    }
    if Model::of(app).restart_ready {
        app.restart();
    }
}

/// When the panel last closed by losing focus. A click on the tray icon first takes the focus away
/// (closing the panel) and only then arrives as a click; without this it reopened the panel.
static CLOSED_BY_BLUR: Mutex<Option<Instant>> = Mutex::new(None);

/// The panel behaves like a menu: it goes away when it loses focus.
pub fn blurred(app: &AppHandle) {
    *CLOSED_BY_BLUR.lock().unwrap() = Some(Instant::now());
    close(app);
}

/// For a tray click: true when that same click has just closed the panel, so it must not reopen it.
pub fn just_blurred() -> bool {
    CLOSED_BY_BLUR.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(300))
}

/// The page measures its content and the window follows, so the panel has no scroll bar.
pub fn fit(app: &AppHandle, width: f64, height: f64) {
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.set_size(LogicalSize::new(width, height.clamp(80.0, 800.0)));
    }
}
