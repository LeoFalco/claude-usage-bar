// No console window behind the tray app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod codex;
mod http;
mod login_item;
mod model;
mod panel;
mod private_file;
// Windows and Linux only: macOS shows the text title instead of an icon.
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod tray_icon;
mod update;
mod usage;
mod worker;

use accounts::Store;
use model::Model;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, RunEvent, State, WindowEvent};
use worker::Jobs;

fn open_panel(app: &AppHandle) {
    panel::show(app);
    // A second launch can arrive before setup has started the worker.
    if let Some(jobs) = app.try_state::<Jobs>() {
        jobs.opened();
    }
}

#[tauri::command]
fn get_view(app: AppHandle) -> serde_json::Value {
    panel::view(&app)
}

#[tauri::command]
fn refresh_now(jobs: State<Jobs>) {
    jobs.refresh();
}

#[tauri::command]
fn check_updates(app: AppHandle) {
    update::check_now(&app);
}

#[tauri::command]
fn restart_now(app: AppHandle) {
    app.restart();
}

#[tauri::command]
fn switch_account(jobs: State<Jobs>, email: String) {
    jobs.switch(email);
}

#[tauri::command]
fn dismiss_notice(app: AppHandle) {
    panel::set_notice(&app, None);
}

#[tauri::command]
fn forget_account(jobs: State<Jobs>, email: String) {
    jobs.forget(email);
}

#[tauri::command]
fn set_open_at_login(app: AppHandle, on: bool) {
    match login_item::set(&app, on) {
        Ok(()) => panel::publish(&app),
        Err(e) => panel::set_notice(&app, Some(format!("Open at login: {e}"))),
    }
}

#[tauri::command]
fn resize_panel(app: AppHandle, width: f64, height: f64) {
    panel::fit(&app, width, height);
}

#[tauri::command]
fn hide_panel(app: AppHandle) {
    panel::close(&app);
}

#[tauri::command]
fn quit(app: AppHandle) {
    app.exit(0);
}

fn main() {
    let demo = std::env::args().any(|a| a == "--demo");
    let app = tauri::Builder::default()
        // A second launch opens the panel of the first instead of adding another icon.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| open_panel(app)))
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(tauri_plugin_autostart::MacosLauncher::LaunchAgent, None))
        .plugin(tauri_plugin_positioner::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .invoke_handler(tauri::generate_handler![
            get_view, refresh_now, check_updates, restart_now, switch_account, dismiss_notice, forget_account, set_open_at_login, resize_panel, hide_panel, quit
        ])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            panel::set_up(app.handle());

            let data_dir = app.path().app_data_dir()?;
            let version = app.package_info().version.to_string();
            let model = if demo { Model::demo(version) } else { Model::load(data_dir.join("state.json"), version) };
            let look = model.tray();
            app.manage(Mutex::new(model));
            update::announce(app.handle());
            login_item::set_up(app.handle());

            let open = MenuItem::with_id(app, "open", "Open panel", true, None::<&str>)?;
            let refresh_item = MenuItem::with_id(app, "refresh", "Refresh", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &refresh_item, &PredefinedMenuItem::separator(app)?, &quit_item])?;
            let builder = TrayIconBuilder::with_id(panel::TRAY)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "open" => open_panel(app),
                    "refresh" => app.state::<Jobs>().refresh(),
                    "quit" => app.exit(0),
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    let app = tray.app_handle();
                    tauri_plugin_positioner::on_tray_event(app, &event);
                    if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                        if panel::is_visible(app) {
                            panel::close(app);
                        } else if !panel::just_blurred() {
                            open_panel(app);
                        }
                    }
                });
            // The tray needs an icon to be created where it shows one.
            #[cfg(not(target_os = "macos"))]
            let builder = builder.icon(tray_icon::image(look.top, look.failed));
            panel::dress(&builder.build(app)?, &look);

            let jobs = if demo {
                worker::start_demo(app.handle())
            } else {
                let store = Store::new(std::env::var("CLAUDE_CONFIG_DIR").ok().as_deref(), &app.path().home_dir()?, data_dir);
                worker::start(app.handle(), store)
            };
            app.manage(jobs);
            update::check_periodically(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::Focused(false) = event {
                panel::blurred(window.app_handle());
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
