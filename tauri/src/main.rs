// No console window behind the tray app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
// Windows and Linux only: macOS shows the text title instead of an icon.
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod tray_icon;
mod usage;

use accounts::Store;
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
#[cfg(not(target_os = "macos"))]
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, RunEvent, State, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;
use tauri_plugin_positioner::{Position, WindowExt};
use usage::{UsageRow, AlertLevel};

const TRAY: &str = "main";
const PANEL: &str = "panel";
const REFRESH_EVERY: Duration = Duration::from_secs(300);
const UPDATE_EVERY: Duration = Duration::from_secs(6 * 3600);
/// Opening the panel reuses a reading younger than this instead of calling the API again.
const PANEL_FRESH: Duration = Duration::from_secs(60);

/// When the usage API may be called: it rate-limits per account, and opening the panel a few times
/// in a row used to call it each time and hit the limit.
#[derive(Default)]
struct Throttle {
    last_fetch: Option<Instant>,
    blocked_until: Option<Instant>,
    retry_scheduled: bool,
    /// One fetch at a time: the button, Cmd+R repeat, the menu and the timer would each call the API.
    in_flight: bool,
}

impl Throttle {
    fn may_fetch(&self, now: Instant) -> bool {
        self.blocked_until.is_none_or(|t| now >= t)
    }

    /// Claims the next fetch; false while one runs or a 429 is being waited out.
    fn start(&mut self, now: Instant) -> bool {
        if self.in_flight || !self.may_fetch(now) {
            return false;
        }
        self.in_flight = true;
        self.last_fetch = Some(now);
        true
    }

    fn is_stale(&self, now: Instant) -> bool {
        self.last_fetch.is_none_or(|t| now.duration_since(t) >= PANEL_FRESH)
    }

    /// Records a 429; true when the caller should schedule the one retry.
    fn rate_limited(&mut self, now: Instant, wait: Duration) -> bool {
        self.blocked_until = Some(now + wait);
        !std::mem::replace(&mut self.retry_scheduled, true)
    }
}

/// What the app remembers between runs, in its data folder as state.json.
/// `default`: a field added in a later version reads as empty instead of resetting the whole file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct AppState {
    did_set_up_login_item: bool,
    // shortcut: keys are never pruned; a few per week, fine for years.
    sent_alerts: BTreeSet<String>,
    saved_accounts: Vec<String>,
    /// Version that installed an update, so the next launch can say it was updated.
    updated_from: Option<String>,
}

/// The last reading of a saved account that is not the active one.
#[derive(Default, Clone)]
struct Other {
    rows: Vec<UsageRow>,
    error: Option<String>,
}

/// Held while a saved login is read, renewed and written back, and while accounts switch: a
/// renewal rotates the refresh token, so a switch in the middle would hand Claude Code a dead one.
/// Always taken before the model's lock, never while holding it.
static ACCOUNTS_IO: Mutex<()> = Mutex::new(());

struct Model {
    rows: Vec<UsageRow>,
    /// Saved accounts other than the active one, by e-mail.
    others: BTreeMap<String, Other>,
    error: Option<String>,
    updated_at: Option<DateTime<Utc>>,
    active: Option<String>,
    throttle: Throttle,
    /// Shown in the panel, so screenshots and bug reports say which build they come from.
    version: String,
    /// One-line message for the panel, such as "Updated to v1.2.0".
    notice: Option<String>,
    /// An update is installed and waits for a restart; the panel offers "Restart now".
    restart_ready: bool,
    /// `--demo`: sample data, no credentials, no network, for screenshots without real accounts.
    demo: bool,
    state: AppState,
    state_path: PathBuf,
    store: Store,
}

impl Model {
    fn save_state(&self) {
        // The demo's sample accounts must never reach the real state file.
        if self.demo {
            return;
        }
        if let Ok(data) = serde_json::to_string(&self.state) {
            let _ = accounts::write_private(&self.state_path, &data);
        }
    }

    fn alert_level(&self) -> AlertLevel {
        let now = Utc::now();
        self.rows.iter().map(|r| usage::alert_level(r, now)).max().unwrap_or(AlertLevel::None)
    }

    fn menu_bar_text(&self) -> String {
        if self.rows.is_empty() {
            return if self.error.is_some() { "⚠︎".into() } else { "✳︎ …".into() };
        }
        let mark = if self.alert_level() == AlertLevel::None { "✳︎" } else { "⚠︎" };
        // A dot says another account is at 90% or more; the panel says which.
        let now = Utc::now();
        let other_full = self.others.values().filter(|o| o.error.is_none()).any(|o| o.rows.iter().any(|r| r.percent >= 90.0 && r.resets_at.is_none_or(|t| t > now)));
        format!("{mark} {}{}", usage::menu_bar_title(&self.rows), if other_full { " •" } else { "" })
    }

    /// The saved accounts that are not active, in the order the gear lists them.
    fn other_emails(&self) -> Vec<String> {
        self.state.saved_accounts.iter().filter(|e| Some(*e) != self.active.as_ref()).cloned().collect()
    }

    /// Whether `email` is a saved account other than the active one. Never true while the active
    /// account is unknown: any saved one could then be Claude Code's own login.
    fn is_other(&self, email: &str) -> bool {
        self.active.is_some() && self.other_emails().iter().any(|e| e == email)
    }

    /// Everything the panel shows, already formatted: the page only lays it out.
    fn view(&self, opens_at_login: bool) -> Value {
        let now = Utc::now();
        let emails = self.other_emails();
        let tops: Vec<Option<f64>> = emails
            .iter()
            .map(|e| self.others.get(e).filter(|o| o.error.is_none()).and_then(|o| usage::summary(&o.rows, now)).map(|(p, _)| p))
            .collect();
        let room = usage::most_room(&tops, usage::summary(&self.rows, now).map(|(p, _)| p));
        let others: Vec<Value> = emails
            .iter()
            .enumerate()
            .map(|(i, email)| {
                let other = self.others.get(email).cloned().unwrap_or_default();
                let summary = usage::summary(&other.rows, now);
                json!({
                    "email": email,
                    "percent": summary.as_ref().map(|(p, _)| usage::round(*p)),
                    "summary": summary.map(|(_, text)| text),
                    "mostRoom": room == Some(i),
                    "error": other.error,
                    "groups": usage::panel_groups(&other.rows, now),
                })
            })
            .collect();
        json!({
            "groups": usage::panel_groups(&self.rows, now),
            "others": others,
            "error": self.error,
            "notice": self.notice,
            "restartReady": self.restart_ready,
            "version": self.version,
            "updated": self.updated_at.map(|d| usage::updated_ago(d, now)),
            "accounts": self.state.saved_accounts,
            "active": self.active,
            "opensAtLogin": opens_at_login,
            "menuBar": self.menu_bar_text(),
        })
    }
}

fn demo_rows() -> Vec<UsageRow> {
    let now = Utc::now();
    let at = |hours: f64| Some(now + TimeDelta::seconds((hours * 3600.0) as i64));
    vec![
        UsageRow::new("session", "Session", 34.0, at(2.5)),
        UsageRow::new("weekly", "Weekly", 58.0, at(88.0)),
        UsageRow::new("weekly", "Weekly · Fable", 12.0, at(88.0)),
    ]
}

fn demo_others() -> BTreeMap<String, Other> {
    let now = Utc::now();
    let at = |hours: f64| Some(now + TimeDelta::seconds((hours * 3600.0) as i64));
    let other = |weekly: f64, hours: f64| Other { rows: vec![UsageRow::new("weekly", "Weekly", weekly, at(hours))], error: None };
    BTreeMap::from([("leo@example.com".into(), other(91.0, 52.0)), ("bia@example.com".into(), other(12.0, 121.0))])
}

/// Renews a saved login when its access token is about to run out, the same request Claude Code makes.
fn renew(credentials: &str) -> Result<String, String> {
    let body = accounts::refresh_request(credentials).ok_or("Saved login has no refresh token: run claude, then /login as this account")?;
    let response = ureq::post(accounts::TOKEN_URL)
        .header("Content-Type", "application/json")
        .config()
        .timeout_global(Some(Duration::from_secs(30)))
        .build()
        .send(body.to_string());
    match response {
        Ok(mut response) => {
            let text = response.body_mut().read_to_string().map_err(|e| e.to_string())?;
            accounts::with_refreshed(credentials, &text, Utc::now().timestamp_millis())
        }
        Err(ureq::Error::StatusCode(400 | 401)) => Err(LOGIN_EXPIRED.into()),
        Err(ureq::Error::StatusCode(code)) => Err(format!("Could not renew the login: HTTP {code}")),
        Err(e) => Err(format!("Could not renew the login: {e}")),
    }
}

/// Reads an inactive account's usage with its saved login, renewing the login when it runs out
/// soon or the server turns it down. None when the account is no longer an inactive one.
fn fetch_other(state: &Mutex<Model>, store: &Store, email: &str) -> Option<Result<Vec<UsageRow>, String>> {
    let credentials = match saved_login(state, store, email, false)? {
        Ok(c) => c,
        Err(e) => return Some(Err(e)),
    };
    let result = match fetch_usage(Some(credentials)) {
        Err((message, _)) if message == TOKEN_EXPIRED => match saved_login(state, store, email, true)? {
            Ok(c) => fetch_usage(Some(c)),
            Err(e) => return Some(Err(e)),
        },
        result => result,
    };
    Some(result.map_err(|(message, _)| if message == TOKEN_EXPIRED { LOGIN_EXPIRED.into() } else { message }))
}

/// An inactive account's saved login, renewed first when `force` or when it runs out soon. None
/// when the account became active or was forgotten: renewing Claude Code's own login signs it out.
fn saved_login(state: &Mutex<Model>, store: &Store, email: &str, force: bool) -> Option<Result<String, String>> {
    let _io = ACCOUNTS_IO.lock().unwrap();
    if !state.lock().unwrap().is_other(email) {
        return None;
    }
    let Some(saved) = store.saved(email) else { return Some(Err(format!("No saved login for {email}"))) };
    if !force && !accounts::expires_soon(&saved.credentials, Utc::now().timestamp_millis()) {
        return Some(Ok(saved.credentials));
    }
    // The e-mails can be wrong for a moment (a switch, a half-written .claude.json); the token cannot.
    let token = accounts::refresh_token(&saved.credentials);
    if token.is_some() && store.active_credentials().and_then(|c| accounts::refresh_token(&c)) == token {
        return None;
    }
    let renewed = match renew(&saved.credentials) {
        Ok(r) => r,
        Err(e) => return Some(Err(e)),
    };
    // The old refresh token is dead now: write the new one from what is in hand, with no read that could fail first.
    let account = accounts::SavedAccount { credentials: renewed.clone(), ..saved };
    Some(store.write_saved(email, &account).or_else(|_| store.write_saved(email, &account)).map(|()| renewed))
}

const TOKEN_EXPIRED: &str = "Token expired: open Claude Code once to refresh it";
const LOGIN_EXPIRED: &str = "Login expired: run claude, then /login as this account";

/// Err carries the message and, on HTTP 429, how long to wait before trying again.
fn fetch_usage(credentials: Option<String>) -> Result<Vec<UsageRow>, (String, Option<f64>)> {
    let token = credentials
        .and_then(|c| usage::access_token(&c))
        .ok_or(("Not logged in: run claude and /login".to_string(), None))?;
    let response = ureq::get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .config()
        .timeout_global(Some(Duration::from_secs(30)))
        // Keep error responses, so 429 can still read Retry-After.
        .http_status_as_error(false)
        .build()
        .call();
    match response {
        Ok(mut response) if response.status().is_success() => {
            let body = response.body_mut().read_to_string().map_err(|e| (e.to_string(), None))?;
            usage::decode(&body).map_err(|e| (format!("Unexpected response: {e}"), None))
        }
        // Claude Code renews the active account's login; fetch_other renews the inactive ones and retries.
        Ok(response) if response.status() == 401 => Err((TOKEN_EXPIRED.into(), None)),
        Ok(response) if response.status() == 429 => {
            let wait = response.headers().get("Retry-After").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|w| w.is_finite())
                // A huge value would panic Duration::from_secs_f64 with the model lock held.
                .unwrap_or(60.0)
                .clamp(0.0, 3600.0);
            Err((format!("Rate limited, retrying in {}s", wait as i64), Some(wait)))
        }
        Ok(response) => Err((format!("API returned HTTP {}", response.status().as_u16()), None)),
        Err(e) => Err((e.to_string(), None)),
    }
}

fn opens_at_login(app: &AppHandle) -> bool {
    app.autolaunch().is_enabled().unwrap_or(false)
}

fn publish(app: &AppHandle) {
    let opens = opens_at_login(app);
    // Read the model, then let go of the lock before touching the tray or the page: those calls wait
    // for the main thread, which can itself be waiting for this lock in a command (a deadlock otherwise).
    let (view, text, _icon) = {
        let model = app.state::<Mutex<Model>>();
        let model = model.lock().unwrap();
        let failed = model.error.is_some() && model.rows.is_empty();
        let top = model.rows.iter().map(|r| usage::round(r.percent)).max();
        (model.view(model.demo || opens), model.menu_bar_text(), (top, failed))
    };
    let _ = app.emit("view", view);
    // The tray handle counts its references without atomics (Rc inside tray-icon), so it is only
    // ever touched on the main thread; a copy dropped here raced the main thread and crashed the app.
    let handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let Some(tray) = handle.tray_by_id(TRAY) else { return };
        let _ = tray.set_tooltip(Some(&text));
        #[cfg(target_os = "macos")]
        let _ = tray.set_title(Some(&text));
        #[cfg(not(target_os = "macos"))]
        {
            let (top, failed) = _icon;
            let digits = match (failed, top) {
                (true, _) => "!".to_string(),
                (_, Some(p)) => p.min(999).to_string(),
                (_, None) => "-".to_string(),
            };
            let pixels = tray_icon::render(&digits, tray_icon::color(top, failed));
            let _ = tray.set_icon(Some(Image::new_owned(pixels, tray_icon::SIZE, tray_icon::SIZE)));
            // Shown next to the icon by AppIndicator hosts (Ubuntu); ignored elsewhere.
            #[cfg(target_os = "linux")]
            let _ = tray.set_title(Some(&text));
        }
    });
}

fn refresh(app: &AppHandle) {
    let state = app.state::<Mutex<Model>>();
    if state.lock().unwrap().demo {
        state.lock().unwrap().updated_at = Some(Utc::now());
        return publish(app);
    }
    let (fetching_for, others) = {
        let _io = ACCOUNTS_IO.lock().unwrap();
        let mut model = state.lock().unwrap();
        // Waiting out a 429: calling again only extends it. The scheduled retry fetches afterwards.
        if !model.throttle.start(Instant::now()) {
            return;
        }
        let Model { store, state, .. } = &mut *model;
        let active = store.save_active(&mut state.saved_accounts);
        model.active = active.clone();
        model.save_state();
        // With no known active account, every saved one could be Claude Code's own: read none of them.
        let emails = if active.is_some() { model.other_emails() } else { Vec::new() };
        if active.is_some() {
            model.others.retain(|e, _| emails.contains(e));
        }
        (active, (model.store.clone(), emails))
    };
    // The network call runs without the lock, so the panel stays responsive.
    let credentials = state.lock().unwrap().store.active_credentials();
    let result = fetch_usage(credentials);
    let mut retry_after = None;
    let mut fresh = Vec::new();
    {
        let mut model = state.lock().unwrap();
        model.throttle.in_flight = false;
        // A switch during the call: this reading belongs to the previous account, so fetch the new one.
        if model.active != fetching_for {
            drop(model);
            return refresh(app);
        }
        match result {
            Ok(rows) => {
                model.rows = rows;
                model.error = None;
                model.updated_at = Some(Utc::now());
                fresh = usage::alerts(&model.rows, Utc::now());
                fresh.retain(|a| model.state.sent_alerts.insert(alert_key(fetching_for.as_deref(), &a.key)));
                if !fresh.is_empty() {
                    model.save_state();
                }
            }
            Err((message, wait)) => {
                model.error = Some(message);
                if let Some(wait) = wait {
                    let wait = Duration::from_secs_f64(wait.max(0.0) + 1.0);
                    if model.throttle.rate_limited(Instant::now(), wait) {
                        retry_after = Some(wait);
                    }
                }
            }
        }
    }
    for alert in &fresh {
        let _ = app.notification().builder().title(&alert.title).body(&alert.body).show();
    }
    publish(app);
    // The other accounts after the active one, so the menu bar never waits for them.
    let (store, emails) = others;
    for email in emails {
        let Some(result) = fetch_other(&state, &store, &email) else { continue };
        let mut alerts = Vec::new();
        {
            let mut model = state.lock().unwrap();
            // Switched to or forgotten while its usage was read: the reading no longer has a place.
            if !model.is_other(&email) {
                continue;
            }
            let other = model.others.entry(email.clone()).or_default();
            match result {
                Ok(rows) => {
                    other.rows = rows;
                    other.error = None;
                    alerts = usage::alerts(&other.rows, Utc::now());
                }
                Err(message) => other.error = Some(message),
            }
            alerts.retain(|a| model.state.sent_alerts.insert(alert_key(Some(&email), &a.key)));
            if !alerts.is_empty() {
                model.save_state();
            }
        }
        for alert in &alerts {
            let _ = app.notification().builder().title(format!("{email} · {}", alert.title)).body(&alert.body).show();
        }
    }
    publish(app);
    // The usage endpoint rate-limits per account; retry when it says so instead of waiting the full 5 min.
    if let Some(wait) = retry_after {
        let app = app.clone();
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            app.state::<Mutex<Model>>().lock().unwrap().throttle.retry_scheduled = false;
            refresh(&app);
        });
    }
}

/// The same limit, window and level give the same key whichever account is active, so a switch never repeats an alert.
fn alert_key(email: Option<&str>, key: &str) -> String {
    email.map_or_else(|| key.to_string(), |e| format!("{e}|{key}"))
}

/// Set while a check or download runs, so the periodic check and the button never install twice.
static UPDATING: AtomicBool = AtomicBool::new(false);

fn set_notice(app: &AppHandle, text: Option<String>) {
    app.state::<Mutex<Model>>().lock().unwrap().notice = text;
    publish(app);
}

/// Checks the GitHub release feed; installs a newer signed build and restarts once the panel is
/// closed, so it never vanishes under the user's cursor. Windows' installer closes the app itself.
/// Once an update is found the panel shows its progress; `manual` (the button) also reports the check itself.
fn update_if_available(app: &AppHandle, manual: bool) {
    use tauri_plugin_updater::UpdaterExt;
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
    let current = app.package_info().version.to_string();
    let model = app.state::<Mutex<Model>>();
    {
        let mut model = model.lock().unwrap();
        model.state.updated_from = Some(current);
        model.save_state();
    }
    if let Err(e) = tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {})) {
        eprintln!("update to {} failed: {e}", update.version);
        {
            let mut model = model.lock().unwrap();
            model.state.updated_from = None;
            model.save_state();
        }
        UPDATING.store(false, Ordering::SeqCst);
        return set_notice(app, Some(format!("Could not install v{}", update.version)));
    }
    app.state::<Mutex<Model>>().lock().unwrap().restart_ready = true;
    set_notice(app, Some(format!("v{} installed, restarts when the panel closes", update.version)));
    while app.get_webview_window(PANEL).and_then(|w| w.is_visible().ok()).unwrap_or(false) {
        std::thread::sleep(Duration::from_secs(1));
    }
    app.restart();
}

fn refresh_in_background(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || refresh(&app));
}

fn show_panel(app: &AppHandle) {
    let Some(window) = app.get_webview_window(PANEL) else { return };
    #[cfg(target_os = "macos")]
    let placed = window.move_window(Position::TrayCenter);
    #[cfg(target_os = "windows")]
    // Above the icon; the plugin drops it below only when the taskbar is at the top.
    let placed = window.move_window(Position::TrayCenter);
    // Linux trays do not report where the icon is.
    #[cfg(target_os = "linux")]
    let placed: Result<(), ()> = Err(());
    if placed.is_err() {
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

/// When the panel last closed by losing focus. A click on the tray icon first takes the focus away
/// (closing the panel) and only then arrives as a click; without this it reopened the panel.
static HIDDEN_BY_BLUR: Mutex<Option<Instant>> = Mutex::new(None);

fn toggle_panel(app: &AppHandle) {
    match app.get_webview_window(PANEL) {
        Some(window) if window.is_visible().unwrap_or(false) => {
            let _ = window.hide();
        }
        _ if HIDDEN_BY_BLUR.lock().unwrap().is_some_and(|t| t.elapsed() < Duration::from_millis(300)) => {}
        _ => show_panel(app),
    }
}

#[tauri::command]
fn get_view(app: AppHandle, model: State<Mutex<Model>>) -> Value {
    let opens = opens_at_login(&app);
    let model = model.lock().unwrap();
    model.view(model.demo || opens)
}

#[tauri::command]
fn refresh_now(app: AppHandle) {
    refresh_in_background(&app);
}

#[tauri::command]
fn check_updates(app: AppHandle, model: State<Mutex<Model>>) {
    if model.lock().unwrap().demo || app.package_info().version.to_string() == "0.0.0" {
        return set_notice(&app, Some("Development builds do not update".into()));
    }
    std::thread::spawn(move || update_if_available(&app, true));
}

#[tauri::command]
fn restart_now(app: AppHandle) {
    app.restart();
}

#[tauri::command]
fn switch_account(app: AppHandle, email: String) {
    // Off the main thread: ACCOUNTS_IO can be held through a renewal's network call.
    std::thread::spawn(move || switch_to(&app, email));
}

fn switch_to(app: &AppHandle, email: String) {
    let model = app.state::<Mutex<Model>>();
    {
        let _io = ACCOUNTS_IO.lock().unwrap();
        let mut model = model.lock().unwrap();
        if model.demo {
            model.notice = Some(switched(&email));
            swap_readings(&mut model, &email);
            model.active = Some(email);
        } else {
            let Model { store, state, .. } = &mut *model;
            let result = store.switch_to(&email, &mut state.saved_accounts);
            model.save_state();
            match result {
                Ok(()) => {
                    swap_readings(&mut model, &email);
                    // The limit is per account: the new one starts clean.
                    model.throttle = Throttle { retry_scheduled: model.throttle.retry_scheduled, in_flight: model.throttle.in_flight, ..Default::default() };
                    model.notice = Some(switched(&email));
                    model.active = Some(email);
                }
                Err(e) => model.error = Some(e),
            }
        }
    }
    publish(app);
    refresh_in_background(app);
}

/// The new active account shows its last reading right away, and the old one joins the others.
fn swap_readings(model: &mut Model, email: &str) {
    let incoming = model.others.remove(email).map(|o| o.rows).unwrap_or_default();
    let outgoing = std::mem::replace(&mut model.rows, incoming);
    if let Some(previous) = model.active.clone() {
        model.others.insert(previous, Other { rows: outgoing, error: None });
    }
}

/// Said only right after a switch, when it matters, instead of always under the account list.
fn switched(email: &str) -> String {
    format!("Switched to {email}. Restart open Claude Code sessions to use it.")
}

#[tauri::command]
fn dismiss_notice(app: AppHandle) {
    set_notice(&app, None);
}

#[tauri::command]
fn forget_account(app: AppHandle, email: String) {
    // Off the main thread: ACCOUNTS_IO can be held through a renewal's network call.
    std::thread::spawn(move || forget(&app, email));
}

fn forget(app: &AppHandle, email: String) {
    let model = app.state::<Mutex<Model>>();
    {
        let _io = ACCOUNTS_IO.lock().unwrap();
        let mut model = model.lock().unwrap();
        if model.active.as_deref() == Some(email.as_str()) {
            return;
        }
        model.others.remove(&email);
        if model.demo {
            model.state.saved_accounts.retain(|e| *e != email);
        } else {
            let Model { store, state, .. } = &mut *model;
            store.forget(&email, &mut state.saved_accounts);
            model.save_state();
        }
    }
    publish(app);
}

#[tauri::command]
fn set_open_at_login(app: AppHandle, model: State<Mutex<Model>>, on: bool) {
    if !model.lock().unwrap().demo {
        let manager = app.autolaunch();
        let result = if on { manager.enable() } else { manager.disable() };
        if let Err(e) = result {
            model.lock().unwrap().error = Some(format!("Open at login: {e}"));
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
    if let Some(window) = app.get_webview_window(PANEL) {
        let _ = window.hide();
    }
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
            let home = app.path().home_dir()?;
            let config_dir = std::env::var("CLAUDE_CONFIG_DIR").ok().filter(|d| !d.is_empty());
            let claude_dir = usage::claude_dir(config_dir.as_deref(), &home);
            // Claude Code keeps .claude.json next to its folder, or inside CLAUDE_CONFIG_DIR when set.
            let claude_json = if config_dir.is_some() { claude_dir.join(".claude.json") } else { home.join(".claude.json") };
            let keychain_service = accounts::credentials_service(config_dir.as_deref());
            let state_path = data_dir.join("state.json");
            let mut state: AppState = std::fs::read_to_string(&state_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
            if demo {
                state = AppState { saved_accounts: vec!["ana@example.com".into(), "bia@example.com".into(), "leo@example.com".into()], ..Default::default() };
            } else if !state.did_set_up_login_item {
                // Opt in to launch at login on first run; afterwards the toggle decides.
                state.did_set_up_login_item = true;
                let _ = app.autolaunch().enable();
            }
            let version = app.package_info().version.to_string();
            let mut model = Model {
                rows: if demo { demo_rows() } else { Vec::new() },
                others: if demo { demo_others() } else { BTreeMap::new() },
                error: None,
                updated_at: demo.then(Utc::now),
                active: demo.then(|| "ana@example.com".to_string()),
                notice: None,
                restart_ready: false,
                throttle: Throttle::default(),
                version: version.clone(),
                demo,
                state,
                state_path,
                store: Store { data_dir, claude_dir, claude_json, keychain_service },
            };
            if let Some(from) = model.state.updated_from.take() {
                if from != version {
                    let text = format!("Updated to v{version}");
                    let _ = app.notification().builder().title("Claude Usage Bar").body(&text).show();
                    model.notice = Some(text);
                }
            }
            model.save_state();
            app.manage(Mutex::new(model));
            // Points an enabled login item at this copy, in case an update or a reinstall moved it.
            if !demo && app.autolaunch().is_enabled().unwrap_or(false) {
                let _ = app.autolaunch().enable();
            }

            let open = MenuItem::with_id(app, "open", "Open panel", true, None::<&str>)?;
            let refresh_item = MenuItem::with_id(app, "refresh", "Refresh", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&open, &refresh_item, &PredefinedMenuItem::separator(app)?, &quit_item])?;
            let builder = TrayIconBuilder::with_id(TRAY)
                .menu(&menu)
                .show_menu_on_left_click(false)
                .tooltip("Claude Usage Bar")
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
            #[cfg(target_os = "macos")]
            let builder = builder.title("✳︎ …");
            #[cfg(not(target_os = "macos"))]
            let builder = builder.icon(Image::new_owned(tray_icon::render("-", tray_icon::color(None, false)), tray_icon::SIZE, tray_icon::SIZE));
            builder.build(app)?;

            let handle = app.handle().clone();
            std::thread::spawn(move || loop {
                refresh(&handle);
                std::thread::sleep(REFRESH_EVERY);
            });
            // Development builds (0.0.0) and the demo never replace themselves with a release.
            if !demo && version != "0.0.0" {
                let handle = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(Duration::from_secs(10));
                    update_if_available(&handle, false);
                    std::thread::sleep(UPDATE_EVERY);
                });
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            // The panel behaves like a menu: it goes away when it loses focus.
            if let WindowEvent::Focused(false) = event {
                *HIDDEN_BY_BLUR.lock().unwrap() = Some(Instant::now());
                let _ = window.hide();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alert_keys_are_scoped_to_the_account() {
        assert_eq!(alert_key(None, "window|90"), "window|90");
        assert_eq!(alert_key(Some("a@x.com"), "window|90"), "a@x.com|window|90");
        assert_ne!(alert_key(Some("a@x.com"), "window|90"), alert_key(Some("b@x.com"), "window|90"));
    }

    #[test]
    fn panel_reuses_a_fresh_reading_and_429_blocks_with_one_retry() {
        let now = Instant::now();
        let mut t = Throttle::default();
        assert!(t.may_fetch(now) && t.is_stale(now));
        t.last_fetch = Some(now);
        assert!(!t.is_stale(now + Duration::from_secs(10)));
        assert!(t.is_stale(now + PANEL_FRESH));

        let wait = Duration::from_secs(300);
        assert!(t.rate_limited(now, wait), "first 429 schedules the retry");
        assert!(!t.rate_limited(now, wait), "a second 429 does not schedule another");
        assert!(!t.may_fetch(now + Duration::from_secs(299)));
        assert!(t.may_fetch(now + wait));

        let mut t = Throttle::default();
        assert!(t.start(now), "the first fetch starts");
        assert!(!t.start(now), "a second waits for the one in flight");
        t.in_flight = false;
        assert!(t.start(now));
        t.in_flight = false;
        t.rate_limited(now, wait);
        assert!(!t.start(now), "a 429 blocks a new fetch");
    }

    fn model(active: Option<&str>, saved: &[&str]) -> Model {
        let dir = std::env::temp_dir();
        Model {
            rows: Vec::new(),
            others: BTreeMap::new(),
            error: None,
            updated_at: None,
            active: active.map(String::from),
            notice: None,
            restart_ready: false,
            throttle: Throttle::default(),
            version: String::new(),
            demo: true,
            state: AppState { saved_accounts: saved.iter().map(|e| e.to_string()).collect(), ..Default::default() },
            state_path: dir.join("unused"),
            store: Store { data_dir: dir.clone(), claude_dir: dir.clone(), claude_json: dir, keychain_service: String::new() },
        }
    }

    #[test]
    fn other_accounts_exclude_the_active_one_and_need_one_known() {
        let m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        assert!(m.is_other("b@x.com"));
        assert!(!m.is_other("a@x.com"), "the active account is never renewed as an other");
        assert!(!m.is_other("c@x.com"), "a forgotten account is not read again");
        assert!(!model(None, &["a@x.com", "b@x.com"]).is_other("b@x.com"), "with no known active account, none counts as other");
    }

    #[test]
    fn dot_ignores_failed_readings_and_reset_windows() {
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        m.rows = vec![UsageRow::new("g", "Session", 10.0, None)];
        let later = Some(Utc::now() + chrono::TimeDelta::hours(1));
        let past = Some(Utc::now() - chrono::TimeDelta::hours(1));
        m.others.insert("b@x.com".into(), Other { rows: vec![UsageRow::new("g", "Weekly", 95.0, later)], error: None });
        assert!(m.menu_bar_text().ends_with(" •"));
        m.others.get_mut("b@x.com").unwrap().error = Some(LOGIN_EXPIRED.into());
        assert!(!m.menu_bar_text().ends_with(" •"), "a failed reading is not current");
        m.others.insert("b@x.com".into(), Other { rows: vec![UsageRow::new("g", "Weekly", 95.0, past)], error: None });
        assert!(!m.menu_bar_text().ends_with(" •"), "the window has reset since");
    }

    #[test]
    fn alert_keys_match_across_a_switch() {
        assert_eq!(alert_key(Some("b@x.com"), "Weekly|w|2"), "b@x.com|Weekly|w|2");
        assert_eq!(alert_key(None, "Weekly|w|2"), "Weekly|w|2");
    }
}
