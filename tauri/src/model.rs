//! What the app knows: the last reading of each account and the state it keeps between runs.

mod view;

use crate::private_file::write_private;
use crate::usage::{self, UsageAlert, UsageRow};
use chrono::{DateTime, TimeDelta, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use tauri::{AppHandle, Manager};

pub use view::TrayLook;

/// In the app's data folder as state.json.
/// `default`: a field added in a later version reads as empty instead of resetting the whole file.
#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AppState {
    did_set_up_login_item: bool,
    // shortcut: keys are never pruned; a few per week, fine for years.
    sent_alerts: BTreeSet<String>,
    saved_accounts: Vec<String>,
    /// Version that installed an update, so the next launch can say it was updated.
    updated_from: Option<String>,
}

#[derive(Default, Clone)]
pub struct Reading {
    rows: Vec<UsageRow>,
    error: Option<String>,
    updated_at: Option<DateTime<Utc>>,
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

pub struct Model {
    /// The active account's reading; kept apart because the active e-mail can be unknown.
    reading: Reading,
    codex: Reading,
    /// Saved accounts other than the active one, by e-mail.
    others: BTreeMap<String, Reading>,
    pub active: Option<String>,
    /// Shown in the panel, so screenshots and bug reports say which build they come from.
    version: String,
    /// One-line message for the panel, such as "Updated to v1.2.0".
    pub notice: Option<String>,
    /// An update is installed and waits for the panel to close to restart.
    pub restart_ready: bool,
    /// `--demo`: sample data, no credentials, no network, for screenshots without real accounts.
    pub demo: bool,
    state: AppState,
    state_path: PathBuf,
}

impl Model {
    /// The app's one model, locked.
    pub fn of(app: &AppHandle) -> MutexGuard<'_, Model> {
        app.state::<Mutex<Model>>().inner().lock().unwrap()
    }

    pub fn load(state_path: PathBuf, version: String) -> Model {
        let state = std::fs::read_to_string(&state_path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Model {
            reading: Reading::default(),
            codex: Reading::default(),
            others: BTreeMap::new(),
            active: None,
            version,
            notice: None,
            restart_ready: false,
            demo: false,
            state,
            state_path,
        }
    }

    pub fn demo(version: String) -> Model {
        let now = Utc::now();
        let at = |hours: f64| Some(now + TimeDelta::seconds((hours * 3600.0) as i64));
        let reading = |rows| Reading { rows, error: None, updated_at: Some(now) };
        let mut model = Model::load(PathBuf::new(), version);
        model.demo = true;
        model.reading = reading(vec![
            UsageRow::new("session", "Session", 34.0, at(2.5)),
            UsageRow::new("weekly", "Weekly", 58.0, at(88.0)),
            UsageRow::new("weekly", "Weekly · Fable", 12.0, at(88.0)),
        ]);
        model.codex = reading(vec![
            UsageRow::new("codex", "5-hour", 42.0, at(2.0)),
            UsageRow::new("codex", "Weekly", 67.0, at(42.0)),
        ]);
        model.others = BTreeMap::from([
            ("leo@example.com".into(), reading(vec![UsageRow::new("weekly", "Weekly", 91.0, at(52.0))])),
            ("bia@example.com".into(), reading(vec![UsageRow::new("weekly", "Weekly", 12.0, at(121.0))])),
        ]);
        model.state.saved_accounts = vec!["ana@example.com".into(), "bia@example.com".into(), "leo@example.com".into()];
        model.active = Some("ana@example.com".into());
        model
    }

    pub fn save_state(&self) {
        // The demo's sample accounts must never reach the real state file.
        if self.demo {
            return;
        }
        if let Ok(data) = serde_json::to_string(&self.state) {
            let _ = write_private(&self.state_path, &data);
        }
    }

    /// True the first time: the login item is set up once, then left to the toggle.
    pub fn first_login_item_setup(&mut self) -> bool {
        let first = !std::mem::replace(&mut self.state.did_set_up_login_item, true);
        if first {
            self.save_state();
        }
        first
    }

    pub fn set_updated_from(&mut self, version: Option<String>) {
        self.state.updated_from = version;
        self.save_state();
    }

    pub fn take_updated_from(&mut self) -> Option<String> {
        let from = self.state.updated_from.take()?;
        self.save_state();
        Some(from)
    }

    pub fn remember(&mut self, email: String) {
        if !self.state.saved_accounts.contains(&email) {
            self.state.saved_accounts.push(email);
            self.state.saved_accounts.sort();
            self.save_state();
        }
    }

    /// Claude Code's account changed, by a switch here or a `/login` in a terminal: the new one shows
    /// its last reading right away, and the old one joins the others. An account that cannot be read
    /// for a moment (None) is no change. True when one known account replaced another.
    pub fn set_active(&mut self, email: Option<String>) -> bool {
        let Some(email) = email else { return false };
        if self.active.as_ref() == Some(&email) {
            return false;
        }
        self.remember(email.clone());
        let Some(previous) = self.active.replace(email.clone()) else { return false };
        let incoming = self.others.remove(&email).unwrap_or_default();
        let outgoing = std::mem::replace(&mut self.reading, incoming);
        self.others.insert(previous, outgoing);
        true
    }

    pub fn switched_to(&mut self, email: &str) {
        self.set_active(Some(email.to_string()));
        // Said only right after a switch, when it matters, instead of always under the account list.
        self.notice = Some(format!("Switched to {email}. Restart open Claude Code sessions to use it."));
    }

    /// The saved accounts that are not active, in the order the gear lists them. None while the
    /// active account is unknown: any saved one could then be Claude Code's own login.
    pub fn other_emails(&self) -> Vec<String> {
        let Some(active) = &self.active else { return Vec::new() };
        self.state.saved_accounts.iter().filter(|e| *e != active).cloned().collect()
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
                *reading = Reading { rows, error: None, updated_at: Some(now) };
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

    /// Only the demo has no worker to call the API: a refresh there just marks the sample as current.
    pub fn touch(&mut self) {
        self.reading.updated_at = Some(Utc::now());
    }

    pub fn record_codex(&mut self, result: Result<Vec<UsageRow>, String>) {
        match result {
            Ok(rows) => self.codex = Reading { rows, error: None, updated_at: Some(Utc::now()) },
            Err(message) => self.codex.error = Some(message),
        }
    }

    /// False for the active account, which is never forgotten.
    pub fn forget(&mut self, email: &str) -> bool {
        if self.active.as_deref() == Some(email) {
            return false;
        }
        self.others.remove(email);
        self.state.saved_accounts.retain(|e| e != email);
        self.save_state();
        true
    }
}

/// The same limit, window and level give the same key whichever account is active, so a switch never repeats an alert.
fn alert_key(email: Option<&str>, key: &str) -> String {
    email.map_or_else(|| key.to_string(), |e| format!("{e}|{key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn model(active: Option<&str>, saved: &[&str]) -> Model {
        let mut m = Model::demo(String::new());
        m.reading = Reading::default();
        m.others.clear();
        m.active = active.map(String::from);
        m.state.saved_accounts = saved.iter().map(|e| e.to_string()).collect();
        m
    }

    #[test]
    fn other_accounts_exclude_the_active_one_and_need_one_known() {
        let m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        assert_eq!(m.other_emails(), ["b@x.com"]);
        assert_eq!(model(None, &["a@x.com", "b@x.com"]).other_emails(), Vec::<String>::new(), "with no known active account, none counts as other");
    }

    #[test]
    fn a_login_elsewhere_swaps_the_readings_like_a_switch() {
        let mut m = model(Some("a@x.com"), &["a@x.com"]);
        m.record(Some("a@x.com"), Ok(vec![UsageRow::new("g", "Weekly", 10.0, None)]));
        assert!(m.set_active(Some("c@x.com".into())));
        assert!(!m.set_active(Some("c@x.com".into())));
        assert_eq!(m.state.saved_accounts, ["a@x.com", "c@x.com"], "the new account is remembered");
        assert!(m.reading.rows.is_empty(), "the new account does not show the old one's usage");
        assert_eq!(m.others["a@x.com"].rows[0].percent, 10.0);
    }

    #[test]
    fn an_unreadable_login_keeps_the_reading() {
        let mut m = model(Some("a@x.com"), &["a@x.com"]);
        m.record(Some("a@x.com"), Ok(vec![UsageRow::new("g", "Weekly", 10.0, None)]));
        assert!(!m.set_active(None));
        assert_eq!(m.active.as_deref(), Some("a@x.com"));
        assert!(m.set_active(Some("b@x.com".into())), "the account after the gap still swaps the readings");
        assert_eq!(m.others["a@x.com"].rows[0].percent, 10.0);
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

    #[test]
    fn the_active_account_is_never_forgotten() {
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        assert!(!m.forget("a@x.com"));
        assert!(m.forget("b@x.com"));
        assert_eq!(m.state.saved_accounts, ["a@x.com"]);
    }
}
