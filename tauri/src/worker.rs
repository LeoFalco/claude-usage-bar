//! The one thread that reads usage and changes accounts. Nothing else touches Claude Code's
//! logins, so no two of those ever overlap: a renewal rotates a refresh token, and a switch in
//! the middle of one would hand Claude Code a dead token.

use crate::accounts::{self, Store};
use crate::codex;
use crate::model::Model;
use crate::panel;
use crate::usage::{self, FetchError, UsageAlert, UsageRow};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tauri_plugin_notification::NotificationExt;

/// Opening the panel reuses a reading younger than this instead of calling the API again.
const PANEL_FRESH: Duration = Duration::from_secs(60);
const REFRESH_EVERY: Duration = Duration::from_secs(300);

/// When the usage API may be called: it rate-limits per account, and opening the panel a few times
/// in a row used to call it each time and hit the limit.
#[derive(Default)]
pub struct Throttle {
    fetched_at: Option<Instant>,
    blocked_until: Option<Instant>,
}

impl Throttle {
    /// A refresh asked before the last fetch finished: that fetch answered it.
    fn answered(&self, asked: Instant) -> bool {
        self.fetched_at.is_some_and(|t| asked < t)
    }

    /// While a 429 is waited out.
    fn blocked(&self, now: Instant) -> bool {
        self.blocked_until.is_some_and(|t| now < t)
    }

    /// `retry_after`: the server's answer to a 429, waited out with a second to spare.
    pub fn fetched(&mut self, now: Instant, retry_after: Option<Duration>) {
        self.fetched_at = Some(now);
        self.blocked_until = retry_after.map(|wait| now + wait + Duration::from_secs(1));
    }

    pub fn is_stale(&self, now: Instant) -> bool {
        self.fetched_at.is_none_or(|t| now.duration_since(t) >= PANEL_FRESH)
    }

    /// Until the next scheduled fetch: the end of a 429, otherwise REFRESH_EVERY after the last one.
    pub fn next_due(&self, now: Instant) -> Duration {
        let due = self.blocked_until.or(self.fetched_at.map(|t| t + REFRESH_EVERY));
        due.map_or(Duration::ZERO, |t| t.saturating_duration_since(now))
    }
}

enum Job {
    /// When it was asked: a fetch that finished since has answered it.
    Refresh(Instant),
    /// The panel opened: a reading older than PANEL_FRESH is refreshed.
    Opened,
    Switch(String),
    Forget(String),
}

/// Where the rest of the app asks the worker for something; it answers by publishing the model.
pub struct Jobs(Sender<Job>);

impl Jobs {
    pub fn refresh(&self) {
        let _ = self.0.send(Job::Refresh(Instant::now()));
    }

    pub fn opened(&self) {
        let _ = self.0.send(Job::Opened);
    }

    pub fn switch(&self, email: String) {
        let _ = self.0.send(Job::Switch(email));
    }

    pub fn forget(&self, email: String) {
        let _ = self.0.send(Job::Forget(email));
    }
}

struct Worker {
    app: AppHandle,
    store: Store,
    throttle: Throttle,
    jobs: Receiver<Job>,
    /// A switch or forget that came in during a refresh, handled before anything else.
    cut_in: Option<Job>,
}

pub fn start(app: &AppHandle, store: Store) -> Jobs {
    let (sender, jobs) = mpsc::channel();
    let mut worker = Worker { app: app.clone(), store, throttle: Throttle::default(), jobs, cut_in: None };
    std::thread::spawn(move || loop {
        let wait = worker.throttle.next_due(Instant::now());
        let job = match worker.cut_in.take().map_or_else(|| worker.jobs.recv_timeout(wait), Ok) {
            Ok(job) => job,
            Err(RecvTimeoutError::Timeout) => Job::Refresh(Instant::now()),
            Err(RecvTimeoutError::Disconnected) => return,
        };
        match job {
            Job::Refresh(asked) => worker.refresh(asked),
            Job::Opened if worker.throttle.is_stale(Instant::now()) => worker.refresh(Instant::now()),
            Job::Opened => {}
            Job::Switch(email) => {
                worker.switch(&email);
                worker.refresh(Instant::now());
            }
            Job::Forget(email) => worker.forget(&email),
        }
    });
    Jobs(sender)
}

/// `--demo`: the same jobs on the sample model, without credentials or network.
pub fn start_demo(app: &AppHandle) -> Jobs {
    let (sender, jobs): (Sender<Job>, Receiver<Job>) = mpsc::channel();
    let app = app.clone();
    std::thread::spawn(move || {
        for job in jobs {
            panel::change(&app, |model| match job {
                Job::Refresh(_) => model.touch(),
                Job::Opened => {}
                Job::Switch(email) => {
                    model.switched_to(&email);
                    model.touch();
                }
                Job::Forget(email) => {
                    model.forget(&email);
                }
            });
        }
    });
    Jobs(sender)
}

impl Worker {
    fn notify(&self, alerts: &[UsageAlert]) {
        for alert in alerts {
            let _ = self.app.notification().builder().title(&alert.title).body(&alert.body).show();
        }
    }

    fn refresh(&mut self, asked: Instant) {
        if self.throttle.answered(asked) {
            return;
        }
        let saved = self.store.save_active();
        let (active, others) = {
            let mut model = Model::of(&self.app);
            if model.set_active(saved) {
                // The rate limit is per account.
                self.throttle = Throttle::default();
            }
            (model.active.clone(), model.other_emails())
        };
        if self.throttle.blocked(Instant::now()) {
            let codex = codex::fetch();
            panel::change(&self.app, |model| model.record_codex(codex));
            return;
        }
        let result = usage::fetch(self.store.active_token());
        let retry_after = match result {
            Err(FetchError::RateLimited(wait)) => Some(wait),
            _ => None,
        };
        self.throttle.fetched(Instant::now(), retry_after);
        // The other accounts after the active one, so the menu bar never waits for them.
        let alerts = panel::change(&self.app, |model| model.record(active.as_deref(), result.map_err(|e| e.to_string())));
        self.notify(&alerts);
        for email in others {
            // A switch goes ahead of the accounts not read yet: it waits for one account, not for all
            // of them. Refreshes asked meanwhile are answered by this one.
            match self.jobs.try_recv() {
                Ok(job @ Job::Switch(_)) => {
                    self.cut_in = Some(job);
                    return;
                }
                Ok(Job::Forget(forgotten)) => self.forget(&forgotten),
                _ => {}
            }
            if !Model::of(&self.app).other_emails().contains(&email) {
                continue;
            }
            let Some(result) = self.read_other(&email) else { continue };
            let alerts = panel::change(&self.app, |model| model.record(Some(&email), result));
            self.notify(&alerts);
        }
        let codex = codex::fetch();
        panel::change(&self.app, |model| model.record_codex(codex));
    }

    /// Reads an inactive account's usage with its saved login, renewing the login when it runs out
    /// soon or the server turns it down. None when the login turns out to be Claude Code's own.
    fn read_other(&self, email: &str) -> Option<Result<Vec<UsageRow>, String>> {
        let read = |force| self.store.usable_token(email, force).map(|token| token.map(|t| usage::fetch(Some(t))));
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

    fn switch(&mut self, email: &str) {
        let result = self.store.switch_to(email);
        if result.is_ok() {
            self.throttle = Throttle::default();
        }
        panel::change(&self.app, |model| match result {
            Ok(previous) => {
                model.remember(previous);
                model.switched_to(email);
            }
            Err(e) => model.notice = Some(e),
        });
    }

    fn forget(&self, email: &str) {
        if panel::change(&self.app, |model| model.forget(email)) {
            self.store.forget(email);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_reuses_a_fresh_reading_and_waits_out_a_429() {
        let now = Instant::now();
        let mut t = Throttle::default();
        assert!(t.is_stale(now));
        assert_eq!(t.next_due(now), Duration::ZERO, "the first fetch is due at once");
        assert!(!t.answered(now) && !t.blocked(now));
        t.fetched(now + Duration::from_secs(1), None);
        assert!(t.answered(now), "asked during the fetch: already answered");
        assert!(!t.answered(now + Duration::from_secs(2)));
        assert!(!t.is_stale(now + Duration::from_secs(10)), "a fresh reading is reused");
        assert!(t.is_stale(now + Duration::from_secs(1) + PANEL_FRESH));
        assert_eq!(t.next_due(now + Duration::from_secs(1)), REFRESH_EVERY);

        t.fetched(now, Some(Duration::from_secs(30)));
        let later = now + Duration::from_secs(10);
        assert!(t.blocked(later), "a 429 blocks a new fetch");
        assert_eq!(t.next_due(later), Duration::from_secs(21), "the retry comes when the 429 ends");
        assert!(!t.blocked(now + Duration::from_secs(31)));
    }
}
