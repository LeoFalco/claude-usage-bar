// No console window behind the tray app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod http;
mod model;
// Windows and Linux only: macOS shows the text title instead of an icon.
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod tray_icon;
mod update;
mod usage;

use accounts::Store;
use chrono::Utc;
use model::{AppState, Model, TrayLook};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_positioner::{Position, WindowExt};
use usage::{FetchError, UsageAlert, UsageRow};

const TRAY: &str = "main";
const PANEL: &str = "panel";
const REFRESH_EVERY: Duration = Duration::from_secs(300);
const UPDATE_EVERY: Duration = Duration::from_secs(6 * 3600);

/// Held while a saved login is read, renewed and written back, and while accounts switch: a
/// renewal rotates the refresh token, so a switch in the middle would hand Claude Code a dead one.
/// Always taken before the model's lock, never while holding it.
static ACCOUNTS_IO: Mutex<()> = Mutex::new(());

/// Reads an inactive account's usage with its saved login, renewing the login when it runs out
/// soon or the server turns it down. None when the account is no longer an inactive one.
fn read_other(state: &Mutex<Model>, store: &Store, email: &str) -> Option<Result<Vec<UsageRow>, String>> {
    let read = |force| saved_login(state, store, email, force).map(|login| login.map(|c| usage::fetch(accounts::access_token(&c))));
    let result = match read(false)? {
        Ok(Err(FetchError::Unauthorized)) => read(true)?,
        result => result,
    };
    Some(match result {
        Ok(Ok(rows)) => Ok(rows),
        Ok(Err(FetchError::Unauthorized)) => Err(accounts::LOGIN_EXPIRED.into()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(e) => Err(e),
    })
}

/// An inactive account's saved login. None when the account became active or was forgotten.
fn saved_login(state: &Mutex<Model>, store: &Store, email: &str, force: bool) -> Option<Result<String, String>> {
    let _io = ACCOUNTS_IO.lock().unwrap();
    if !state.lock().unwrap().is_other(email) {
        return None;
    }
    store.usable_login(email, force)
}

fn opens_at_login(app: &AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

fn notify(app: &AppHandle, alerts: &[UsageAlert]) {
    for alert in alerts {
        let _ = app.notification().builder().title(&alert.title).body(&alert.body).show();
    }
}

/// Only on the main thread: the tray handle counts its references without atomics (Rc inside
/// tray-icon), and a copy dropped elsewhere raced the main thread and crashed the app.
fn dress(tray: &TrayIcon, look: &TrayLook) {
    let _ = tray.set_tooltip(Some(&look.text));
    // macOS shows the title in the menu bar; AppIndicator hosts (Ubuntu) next to the icon.
    #[cfg(not(target_os = "windows"))]
    let _ = tray.set_title(Some(&look.text));
    #[cfg(not(target_os = "macos"))]
    let _ = tray.set_icon(Some(tray_icon::image(look.top, look.failed)));
}

fn publish(app: &AppHandle) {
    let opens = opens_at_login(app);
    // Let go of the lock before touching the tray or the page: those calls wait for the main
    // thread, which can itself be waiting for this lock in a command (a deadlock otherwise).
    let (view, look) = {
        let model = app.state::<Mutex<Model>>();
        let model = model.lock().unwrap();
        (model.view(opens), model.tray())
    };
    let _ = app.emit("view", view);
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        if let Some(tray) = handle.tray_by_id(TRAY) {
            dress(&tray, &look);
        }
    });
}

fn refresh(app: &AppHandle) {
    let state = app.state::<Mutex<Model>>();
    let (fetching_for, store, others) = {
        let _io = ACCOUNTS_IO.lock().unwrap();
        let mut model = state.lock().unwrap();
        if model.demo {
            model.updated_at = Some(Utc::now());
            drop(model);
            return publish(app);
        }
        // Waiting out a 429: calling again only extends it. The scheduled retry fetches afterwards.
        if !model.throttle.start(Instant::now()) {
            return;
        }
        let active = model.store.save_active();
        if let Some(email) = &active {
            model.remember(email.clone());
        }
        model.active = active.clone();
        model.save_state();
        (active, model.store.clone(), model.other_emails())
    };
    let result = usage::fetch(store.active_credentials().and_then(|c| accounts::access_token(&c)));
    let mut retry_after = None;
    let alerts = {
        let mut model = state.lock().unwrap();
        model.throttle.finish();
        // A switch during the call: this reading belongs to the previous account, so fetch the new one.
        if model.active != fetching_for {
            drop(model);
            return refresh(app);
        }
        if let Err(FetchError::RateLimited(wait)) = result {
            let wait = wait + Duration::from_secs(1);
            if model.throttle.rate_limited(Instant::now(), wait) {
                retry_after = Some(wait);
            }
        }
        model.record(fetching_for.as_deref(), result.map_err(|e| e.to_string()))
    };
    notify(app, &alerts);
    publish(app);
    // The other accounts after the active one, so the menu bar never waits for them.
    for email in others {
        let Some(result) = read_other(&state, &store, &email) else { continue };
        let alerts = {
            let mut model = state.lock().unwrap();
            // Switched to or forgotten while its usage was read: the reading no longer has a place.
            if !model.is_other(&email) {
                continue;
            }
            model.record(Some(&email), result)
        };
        notify(app, &alerts);
    }
    publish(app);
    // The usage endpoint rate-limits per account; retry when it says so instead of waiting the full 5 min.
    if let Some(wait) = retry_after {
        let app = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            app.state::<Mutex<Model>>().lock().unwrap().throttle.retry_done();
            refresh(&app);
        });
    }
}

fn set_notice(app: &AppHandle, text: Option<String>) {
    app.state::<Mutex<Model>>().lock().unwrap().notice = text;
    publish(app);
}

fn refresh_in_background(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || refresh(&app));
}

fn panel_visible(app: &AppHandle) -> bool {
    app.get_webview_window(PANEL).and_then(|w| w.is_visible().ok()).unwrap_or(false)
}

fn show_panel(app: &AppHandle) {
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
    if app.state::<Mutex<Model>>().lock().unwrap().throttle.is_stale(Instant::now()) {
        refresh_in_background(app);
    }
}

/// Every way the panel closes; an installed update waits for this to restart.
fn close_panel(app: &AppHandle) {
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.hide();
    }
    if app.state::<Mutex<Model>>().lock().unwrap().restart_ready {
        app.restart();
    }
}

/// When the panel last closed by losing focus. A click on the tray icon first takes the focus away
/// (closing the panel) and only then arrives as a click; without this it reopened the panel.
static HIDDEN_BY_BLUR: Mutex<Option<Instant>> = Mutex::new(None);

fn toggle_panel(app: &AppHandle) {
    if panel_visible(app) {
        close_panel(app);
    } else if !HIDDEN_BY_BLUR.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(300)) {
        show_panel(app);
    }
}

#[tauri::command]
fn get_view(app: AppHandle, model: State<Mutex<Model>>) -> serde_json::Value {
    let opens = opens_at_login(&app);
    model.lock().unwrap().view(opens)
}

#[tauri::command]
fn refresh_now(app: AppHandle) {
    refresh_in_background(&app);
}

#[tauri::command]
fn check_updates(app: AppHandle) {
    if !update::enabled(&app) {
        return set_notice(&app, Some("Development builds do not update".into()));
    }
    std::thread::spawn(move || update::check(&app, true));
}

#[tauri::command]
fn restart_now(app: AppHandle) {
    app.restart();
}

#[tauri::command]
fn switch_account(app: AppHandle, email: String) {
    // Off the main thread: ACCOUNTS_IO can be held through a renewal's network call.
    std::thread::spawn(move || switch_to(&app, &email));
}

fn switch_to(app: &AppHandle, email: &str) {
    {
        let _io = ACCOUNTS_IO.lock().unwrap();
        let model = app.state::<Mutex<Model>>();
        let mut model = model.lock().unwrap();
        let result = if model.demo { Ok(()) } else { model.store.switch_to(email).map(|previous| model.remember(previous)) };
        match result {
            Ok(()) => model.switched_to(email),
            Err(e) => model.fail(e),
        }
        model.save_state();
    }
    publish(app);
    refresh_in_background(app);
}

#[tauri::command]
fn dismiss_notice(app: AppHandle) {
    set_notice(&app, None);
}

#[tauri::command]
fn forget_account(app: AppHandle, email: String) {
    // Off the main thread: ACCOUNTS_IO can be held through a renewal's network call.
    std::thread::spawn(move || forget(&app, &email));
}

fn forget(app: &AppHandle, email: &str) {
    {
        let _io = ACCOUNTS_IO.lock().unwrap();
        let model = app.state::<Mutex<Model>>();
        let mut model = model.lock().unwrap();
        if model.active.as_deref() == Some(email) {
            return;
        }
        if !model.demo {
            model.store.forget(email);
        }
        model.forget(email);
    }
    publish(app);
}

#[tauri::command]
fn set_open_at_login(app: AppHandle, model: State<Mutex<Model>>, on: bool) {
    if !model.lock().unwrap().demo {
        let manager = app.autolaunch();
        let result = if on { manager.enable() } else { manager.disable() };
        if let Err(e) = result {
            model.lock().unwrap().fail(format!("Open at login: {e}"));
        }
    }
    publish(&app);
}

/// The page measures its content and the window follows, so the panel has no scroll bar.
#[tauri::command]
fn resize_panel(app: AppHandle, height: f64) {
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.set_size(LogicalSize::new(300.0, height.clamp(80.0, 800.0)));
    }
}

#[tauri::command]
fn hide_panel(app: AppHandle) {
    close_panel(&app);
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn main() {
    let demo = std::env::args().any(|a| a == "--demo");
    let app = tauri::Builder::default()
        // A second launch opens the panel of the first instead of adding another icon.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show_panel(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_view, refresh_now, check_updates, restart_now, switch_account, dismiss_notice, forget_account, set_open_at_login, resize_panel, hide_panel, quit
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            {
                use tauri::window::{Effect, EffectState, EffectsBuilder};
                app.set_activation_policy(tauri::ActivationPolicy::Accessory);
                // The translucent material and corner radius of native popovers.
                if let Some(panel) = app.get_webview_window(PANEL) {
                    let effects = EffectsBuilder::new().effect(Effect::Popover).state(EffectState::Active).radius(12.0).build();
                    let _ = panel.set_effects(effects);
                }
            }

            let data_dir = app.path().app_data_dir()?;
            let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok();
            let store = Store::new(config_dir.as_deref(), &app.path().home_dir()?, data_dir.clone());
            let state_path = data_dir.join("state.json");
            let mut state: AppState = std::fs::read_to_string(&state_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            if !demo && !state.did_set_up_login_item {
                // Opt in to launch at login on first run; afterwards the toggle decides.
                state.did_set_up_login_item = true;
                let _ = app.autolaunch().enable();
            }
            let version = app.package_info().version.to_string();
            let mut model = Model::new(state, state_path, store, version.clone(), demo);
            if let Some(from) = model.state.updated_from.take() {
                if from != version {
                    let text = format!("Updated to v{version}");
                    let _ = app.notification().builder().title("Claude Usage Bar").body(&text).show();
                    model.notice = Some(text);
                }
            }
            model.save_state();
            let look = model.tray();
            app.manage(Mutex::new(model));
            // Points an enabled login item at this copy, in case an update or a reinstall moved it.
            if !demo && opens_at_login(app.handle()) {
                let _ = app.autolaunch().enable();
            }

            let open = MenuItem::with_id(app, "open", "Open panel", true, None::<&str>)?;
            let refresh_item = MenuItem::with_id(app, "refresh", "Refresh", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &refresh_item, &PredefinedMenuItem::separator(app)?, &quit_item])?;
            let builder = TrayIconBuilder::with_id(TRAY)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => show_panel(app),
                    "refresh" => refresh_in_background(app),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    tauri_plugin_positioner::on_tray_event(tray.app_handle(), &event);
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        toggle_panel(tray.app_handle());
                    }
                });
            // The tray needs an icon to be created where it shows one.
            #[cfg(not(target_os = "macos"))]
            let builder = builder.icon(tray_icon::image(look.top, look.failed));
            dress(&builder.build(app)?, &look);

            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                refresh(&handle);
                std::thread::sleep(REFRESH_EVERY);
            });
            if update::enabled(app.handle()) {
                let handle = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(10));
                    update::check(&handle, false);
                    std::thread::sleep(UPDATE_EVERY);
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // The panel behaves like a menu: it goes away when it loses focus.
            if let WindowEvent::Focused(false) = event {
                *HIDDEN_BY_BLUR.lock().unwrap() = Some(Instant::now());
                close_panel(window.app_handle());
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building the app");
    app.run(|_, event| {
        // Hiding the panel must not quit a tray app; only Quit does.
        if let RunEvent::ExitRequested { api, code: None, .. } = event {
            api.prevent_exit();
        }
    });
}
