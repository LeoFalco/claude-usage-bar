//! What the app knows and shows: readings of each account, the saved state, and the panel's view.

use crate::accounts::{self, Store};
use crate::usage::{self, AlertLevel, UsageAlert, UsageRow};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Opening the panel reuses a reading younger than this instead of calling the API again.
const PANEL_FRESH: Duration = Duration::from_secs(60);

/// When the usage API may be called: it rate-limits per account, and opening the panel a few times
/// in a row used to call it each time and hit the limit.
#[derive(Default)]
pub struct Throttle {
    last_fetch: Option<Instant>,
    blocked_until: Option<Instant>,
    retry_scheduled: bool,
    /// One fetch at a time: the button, Cmd+R repeat, the menu and the timer would each call the API.
    in_flight: bool,
}

impl Throttle {
    /// Claims the next fetch; false while one runs or a 429 is being waited out.
    pub fn start(&mut self, now: Instant) -> bool {
        if self.in_flight || self.blocked_until.is_some_and(|t| now < t) {
            return false;
        }
        self.in_flight = true;
        self.last_fetch = Some(now);
        true
    }

    pub fn finish(&mut self) {
        self.in_flight = false;
    }

    pub fn is_stale(&self, now: Instant) -> bool {
        self.last_fetch.is_none_or(|t| now.duration_since(t) >= PANEL_FRESH)
    }

    /// Records a 429; true when the caller should schedule the one retry.
    pub fn rate_limited(&mut self, now: Instant, wait: Duration) -> bool {
        self.blocked_until = Some(now + wait);
        !std::mem::replace(&mut self.retry_scheduled, true)
    }

    pub fn retry_done(&mut self) {
        self.retry_scheduled = false;
    }

    /// The limit is per account: a newly active one starts clean.
    fn new_account(&mut self) {
        self.last_fetch = None;
        self.blocked_until = None;
    }
}

/// What the app remembers between runs, in its data folder as state.json.
/// `default`: a field added in a later version reads as empty instead of resetting the whole file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppState {
    pub did_set_up_login_item: bool,
    // shortcut: keys are never pruned; a few per week, fine for years.
    sent_alerts: BTreeSet<String>,
    pub saved_accounts: Vec<String>,
    /// Version that installed an update, so the next launch can say it was updated.
    pub updated_from: Option<String>,
}

/// The last reading of one account.
#[derive(Default, Clone)]
pub struct Reading {
    pub rows: Vec<UsageRow>,
    pub error: Option<String>,
}

impl Reading {
    /// The fullest limit still in its window, while the last reading worked.
    fn current_top(&self, now: DateTime<Utc>) -> Option<f64> {
        if self.error.is_some() {
            return None;
        }
        self.rows.iter().filter(|r| r.resets_at.is_none_or(|t| t > now)).map(|r| r.percent).reduce(f64::max)
    }
}

/// What the tray shows: the menu bar text, and for the icon the highest usage or a failure.
pub struct TrayLook {
    pub text: String,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub top: Option<i64>,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub failed: bool,
}

pub struct Model {
    /// The active account's reading; kept apart because the active e-mail can be unknown.
    pub reading: Reading,
    /// Saved accounts other than the active one, by e-mail.
    others: BTreeMap<String, Reading>,
    pub updated_at: Option<DateTime<Utc>>,
    pub active: Option<String>,
    pub throttle: Throttle,
    /// Shown in the panel, so screenshots and bug reports say which build they come from.
    version: String,
    /// One-line message for the panel, such as "Updated to v1.2.0".
    pub notice: Option<String>,
    /// An update is installed and waits for the panel to close to restart.
    pub restart_ready: bool,
    /// `--demo`: sample data, no credentials, no network, for screenshots without real accounts.
    pub demo: bool,
    pub state: AppState,
    state_path: PathBuf,
    pub store: Store,
}

impl Model {
    pub fn new(state: AppState, state_path: PathBuf, store: Store, version: String, demo: bool) -> Model {
        let mut model = Model {
            reading: Reading::default(),
            others: BTreeMap::new(),
            updated_at: None,
            active: None,
            throttle: Throttle::default(),
            version,
            notice: None,
            restart_ready: false,
            demo,
            state,
            state_path,
            store,
        };
        if demo {
            let now = Utc::now();
            let at = |hours: f64| Some(now + TimeDelta::seconds((hours * 3600.0) as i64));
            let weekly = |percent: f64, hours: f64| Reading { rows: vec![UsageRow::new("weekly", "Weekly", percent, at(hours))], error: None };
            model.reading.rows = vec![
                UsageRow::new("session", "Session", 34.0, at(2.5)),
                UsageRow::new("weekly", "Weekly", 58.0, at(88.0)),
                UsageRow::new("weekly", "Weekly · Fable", 12.0, at(88.0)),
            ];
            model.others = BTreeMap::from([("leo@example.com".into(), weekly(91.0, 52.0)), ("bia@example.com".into(), weekly(12.0, 121.0))]);
            model.state = AppState { saved_accounts: vec!["ana@example.com".into(), "bia@example.com".into(), "leo@example.com".into()], ..Default::default() };
            model.active = Some("ana@example.com".into());
            model.updated_at = Some(now);
        }
        model
    }

    pub fn save_state(&self) {
        // The demo's sample accounts must never reach the real state file.
        if self.demo {
            return;
        }
        if let Ok(data) = serde_json::to_string(&self.state) {
            let _ = accounts::write_private(&self.state_path, &data);
        }
    }

    pub fn remember(&mut self, email: String) {
        if !self.state.saved_accounts.contains(&email) {
            self.state.saved_accounts.push(email);
            self.state.saved_accounts.sort();
        }
    }

    /// The saved accounts that are not active, in the order the gear lists them. None while the
    /// active account is unknown: any saved one could then be Claude Code's own login.
    pub fn other_emails(&self) -> Vec<String> {
        let Some(active) = &self.active else { return Vec::new() };
        self.state.saved_accounts.iter().filter(|e| *e != active).cloned().collect()
    }

    pub fn is_other(&self, email: &str) -> bool {
        self.other_emails().iter().any(|e| e == email)
    }

    /// Stores a reading of `email` (None: the active account while its e-mail is unknown) and
    /// returns the alerts it raises for the first time.
    pub fn record(&mut self, email: Option<&str>, result: Result<Vec<UsageRow>, String>) -> Vec<UsageAlert> {
        let now = Utc::now();
        let is_active = email == self.active.as_deref();
        let reading = match email {
            Some(e) if !is_active => self.others.entry(e.to_string()).or_default(),
            _ => &mut self.reading,
        };
        let mut alerts = Vec::new();
        match result {
            Ok(rows) => {
                alerts = usage::alerts(&rows, now);
                *reading = Reading { rows, error: None };
                if is_active {
                    self.updated_at = Some(now);
                }
            }
            Err(message) => reading.error = Some(message),
        }
        alerts.retain(|a| self.state.sent_alerts.insert(alert_key(email, &a.key)));
        if !alerts.is_empty() {
            self.save_state();
        }
        if let (Some(email), false) = (email, is_active) {
            for alert in &mut alerts {
                alert.title = format!("{email} · {}", alert.title);
            }
        }
        alerts
    }

    /// The new active account shows its last reading right away, and the old one joins the others.
    pub fn switched_to(&mut self, email: &str) {
        let incoming = self.others.remove(email).unwrap_or_default();
        let outgoing = std::mem::replace(&mut self.reading, incoming);
        if let Some(previous) = self.active.replace(email.to_string()) {
            self.others.insert(previous, outgoing);
        }
        self.throttle.new_account();
        // Said only right after a switch, when it matters, instead of always under the account list.
        self.notice = Some(format!("Switched to {email}. Restart open Claude Code sessions to use it."));
    }

    pub fn fail(&mut self, message: String) {
        self.reading.error = Some(message);
    }

    pub fn forget(&mut self, email: &str) {
        self.others.remove(email);
        self.state.saved_accounts.retain(|e| e != email);
        self.save_state();
    }

    fn menu_bar_text(&self) -> String {
        let rows = &self.reading.rows;
        if rows.is_empty() {
            return if self.reading.error.is_some() { "⚠︎".into() } else { "✳︎ …".into() };
        }
        let now = Utc::now();
        let level = rows.iter().map(|r| usage::alert_level(r, now)).max().unwrap_or(AlertLevel::None);
        let mark = if level == AlertLevel::None { "✳︎" } else { "⚠︎" };
        // A dot says another account is nearly used up; the panel says which.
        let other_full = self.other_emails().iter().filter_map(|e| self.others.get(e)).any(|o| o.current_top(now).is_some_and(|p| p >= usage::HIGH));
        format!("{mark} {}{}", usage::menu_bar_title(rows), if other_full { " •" } else { "" })
    }

    pub fn tray(&self) -> TrayLook {
        TrayLook {
            text: self.menu_bar_text(),
            top: self.reading.rows.iter().map(|r| usage::round(r.percent)).max(),
            failed: self.reading.error.is_some() && self.reading.rows.is_empty(),
        }
    }

    /// Everything the panel shows, already formatted: the page only lays it out.
    pub fn view(&self, opens_at_login: bool) -> Value {
        let now = Utc::now();
        let emails = self.other_emails();
        let readings: Vec<Reading> = emails.iter().map(|e| self.others.get(e).cloned().unwrap_or_default()).collect();
        let summaries: Vec<_> = readings.iter().map(|o| usage::summary(&o.rows, now)).collect();
        let tops: Vec<Option<f64>> = readings.iter().map(|o| o.current_top(now)).collect();
        let room = usage::most_room(&tops, usage::summary(&self.reading.rows, now).map(|(p, _)| p));
        let others: Vec<Value> = emails
            .iter()
            .zip(readings.iter().zip(summaries))
            .enumerate()
            .map(|(i, (email, (other, summary)))| {
                json!({
                    "email": email,
                    "percent": summary.as_ref().map(|(p, _)| usage::round(*p)),
                    // Coloured by the percent it shows, so number and bar always agree.
                    "level": summary.as_ref().and_then(|(p, _)| usage::level(*p)),
                    "caption": other.error.clone().or(summary.map(|(_, text)| text)).unwrap_or_else(|| "Not read yet".into()),
                    "mostRoom": room == Some(i),
                    "error": other.error,
                    "groups": usage::panel_groups(&other.rows, now),
                })
            })
            .collect();
        json!({
            "groups": usage::panel_groups(&self.reading.rows, now),
            "others": others,
            "error": self.reading.error,
            "notice": self.notice,
            "restartReady": self.restart_ready,
            "version": self.version,
            "updated": self.updated_at.map(|d| usage::updated_ago(d, now)),
            "accounts": self.state.saved_accounts,
            "active": self.active,
            // The demo shows it on, for screenshots.
            "opensAtLogin": self.demo || opens_at_login,
        })
    }
}

/// The same limit, window and level give the same key whichever account is active, so a switch never repeats an alert.
fn alert_key(email: Option<&str>, key: &str) -> String {
    email.map_or_else(|| key.to_string(), |e| format!("{e}|{key}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn panel_reuses_a_fresh_reading_and_429_blocks_with_one_retry() {
        let now = Instant::now();
        let mut t = Throttle::default();
        assert!(t.is_stale(now));
        assert!(t.start(now), "the first fetch starts");
        assert!(!t.start(now), "a second waits for the one in flight");
        t.finish();
        assert!(!t.is_stale(now + Duration::from_secs(10)), "a fresh reading is reused");
        assert!(t.is_stale(now + PANEL_FRESH));

        let wait = Duration::from_secs(300);
        assert!(t.rate_limited(now, wait), "first 429 schedules the retry");
        assert!(!t.rate_limited(now, wait), "a second 429 does not schedule another");
        assert!(!t.start(now + Duration::from_secs(299)), "a 429 blocks a new fetch");
        assert!(t.start(now + wait));
        t.finish();
        t.rate_limited(now, wait);
        t.new_account();
        assert!(t.start(now), "another account is not blocked by the last one's 429");
    }

    fn model(active: Option<&str>, saved: &[&str]) -> Model {
        let mut m = Model::new(AppState::default(), PathBuf::new(), Store::new(None, Path::new(""), PathBuf::new()), String::new(), true);
        m.reading = Reading::default();
        m.others.clear();
        m.active = active.map(String::from);
        m.state.saved_accounts = saved.iter().map(|e| e.to_string()).collect();
        m
    }

    #[test]
    fn other_accounts_exclude_the_active_one_and_need_one_known() {
        let m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        assert!(m.is_other("b@x.com"));
        assert!(!m.is_other("a@x.com"), "the active account is never renewed as an other");
        assert!(!m.is_other("c@x.com"), "a forgotten account is not read again");
        let unknown = model(None, &["a@x.com", "b@x.com"]);
        assert!(!unknown.is_other("b@x.com"), "with no known active account, none counts as other");
        assert_eq!(unknown.view(false)["others"], json!([]));
    }

    #[test]
    fn dot_ignores_failed_readings_and_reset_windows() {
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        m.reading.rows = vec![UsageRow::new("g", "Session", 10.0, None)];
        let later = Some(Utc::now() + TimeDelta::hours(1));
        let past = Some(Utc::now() - TimeDelta::hours(1));
        m.others.insert("b@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Weekly", 95.0, later)], error: None });
        assert!(m.menu_bar_text().ends_with(" •"));
        m.others.get_mut("b@x.com").unwrap().error = Some("Login expired".into());
        assert!(!m.menu_bar_text().ends_with(" •"), "a failed reading is not current");
        m.others.insert("b@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Weekly", 95.0, past)], error: None });
        assert!(!m.menu_bar_text().ends_with(" •"), "the window has reset since");
        // A stale reading kept for the account that is active now does not count as another's.
        m.others.insert("a@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Weekly", 95.0, later)], error: None });
        assert!(!m.menu_bar_text().ends_with(" •"));
    }

    #[test]
    fn another_account_is_coloured_by_the_percent_it_shows() {
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        let past = Some(Utc::now() - TimeDelta::hours(1));
        let later = Some(Utc::now() + TimeDelta::days(3));
        m.others.insert("b@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Weekly", 95.0, later)], error: Some("Login expired".into()) });
        let other = &m.view(false)["others"][0];
        assert_eq!((&other["percent"], &other["level"]), (&json!(95), &json!("high")), "a failed reading keeps its colour");
        m.others.insert("b@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Session", 95.0, past), UsageRow::new("g", "Weekly", 75.0, later)], error: None });
        let other = &m.view(false)["others"][0];
        assert_eq!((&other["percent"], &other["level"]), (&json!(95), &json!("high")));
    }

    #[test]
    fn alerts_are_sent_once_per_account_and_survive_a_switch() {
        let full = || Ok(vec![UsageRow::new("weekly", "Weekly", 95.0, Some(Utc::now() + TimeDelta::days(3)))]);
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        assert_eq!(m.record(Some("a@x.com"), full()).len(), 1);
        assert_eq!(m.record(Some("a@x.com"), full()), [], "already sent");
        let other = m.record(Some("b@x.com"), full());
        assert_eq!(other[0].title, "b@x.com · Weekly: 95% used", "another account's alert says whose");
        m.switched_to("b@x.com");
        assert_eq!(m.record(Some("b@x.com"), full()), [], "a switch does not repeat it");
        assert_eq!(m.reading.rows[0].percent, 95.0);
    }
}
