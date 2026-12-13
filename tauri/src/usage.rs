//! Response of `GET https://api.anthropic.com/api/oauth/usage` (the endpoint behind Claude Code's
//! /usage) and what it means: rows, color levels, pace projection and alerts.

use chrono::{DateTime, Local, TimeDelta, Timelike, Utc};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::time::Duration;

/// From this percentage a limit counts as nearly used up, everywhere it is shown.
pub const HIGH: f64 = 90.0;
/// From this percentage a limit's bar turns orange.
pub const WARN: f64 = 70.0;

/// The color step of a usage bar or tray icon, when it has one.
#[derive(Serialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Warn,
    High,
}

pub fn level(percent: f64) -> Option<Level> {
    if percent >= HIGH {
        Some(Level::High)
    } else if percent >= WARN {
        Some(Level::Warn)
    } else {
        None
    }
}

/// One line of the panel: a plan limit and how much of it is used.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    pub group: String,
    pub title: String,
    /// 0-100.
    pub percent: f64,
    pub resets_at: Option<DateTime<Utc>>,
}

impl UsageRow {
    pub fn new(group: &str, title: &str, percent: f64, resets_at: Option<DateTime<Utc>>) -> Self {
        UsageRow { group: group.into(), title: title.into(), percent, resets_at }
    }
}

#[derive(Deserialize)]
struct Window {
    utilization: Option<f64>,
    #[serde(default, deserialize_with = "date")]
    resets_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize)]
struct Model {
    display_name: Option<String>,
}

#[derive(Deserialize)]
struct Scope {
    model: Option<Model>,
}

#[derive(Deserialize)]
struct Limit {
    kind: Option<String>,
    group: Option<String>,
    percent: Option<f64>,
    #[serde(default, deserialize_with = "date")]
    resets_at: Option<DateTime<Utc>>,
    scope: Option<Scope>,
}

#[derive(Deserialize)]
struct Raw {
    five_hour: Option<Window>,
    seven_day: Option<Window>,
    seven_day_opus: Option<Window>,
    seven_day_sonnet: Option<Window>,
    /// Newer, generic list of limits; preferred when present.
    limits: Option<Vec<Limit>>,
}

fn date<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
    match Option::<String>::deserialize(d)? {
        None => Ok(None),
        Some(raw) => parse_iso_date(&raw).map(Some).ok_or_else(|| serde::de::Error::custom(format!("Bad date: {raw}"))),
    }
}

/// The API sends microsecond precision ("2025-10-17T19:00:00.123456+00:00"); the fraction is
/// dropped so alert keys and the other apps that read the same data agree on the minute.
fn parse_iso_date(raw: &str) -> Option<DateTime<Utc>> {
    let date = DateTime::parse_from_rfc3339(raw).ok()?.with_timezone(&Utc);
    date.with_nanosecond(0)
}

/// "weekly_all" -> "Weekly All".
pub fn title_case(group: &str) -> String {
    group
        .split(['_', ' '])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map(|c| c.to_uppercase().chain(chars.flat_map(char::to_lowercase)).collect()).unwrap_or_default()
        })
        .collect::<Vec<String>>()
        .join(" ")
}

fn decode(json: &str) -> Result<Vec<UsageRow>, serde_json::Error> {
    let raw: Raw = serde_json::from_str(json)?;
    if let Some(limits) = raw.limits.filter(|l| !l.is_empty()) {
        return Ok(limits
            .into_iter()
            .filter_map(|limit| {
                let percent = limit.percent?;
                let group = limit.group.or(limit.kind).unwrap_or_else(|| "limit".into());
                let model = limit.scope.and_then(|s| s.model).and_then(|m| m.display_name);
                let title = title_case(&group) + &model.map(|m| format!(" · {m}")).unwrap_or_default();
                Some(UsageRow { group, title, percent, resets_at: limit.resets_at })
            })
            .collect());
    }
    let legacy = [
        ("session", "Session 5h", raw.five_hour),
        ("weekly", "Weekly", raw.seven_day),
        ("weekly", "Weekly · Opus", raw.seven_day_opus),
        ("weekly", "Weekly · Sonnet", raw.seven_day_sonnet),
    ];
    Ok(legacy
        .into_iter()
        .filter_map(|(group, title, window)| {
            let window = window?;
            Some(UsageRow::new(group, title, window.utilization?, window.resets_at))
        })
        .collect())
}

#[derive(Debug, PartialEq)]
pub enum FetchError {
    /// The access token was turned down: it needs a renewal.
    Unauthorized,
    /// HTTP 429, with how long the server asks to wait.
    RateLimited(Duration),
    Failed(String),
}

impl fmt::Display for FetchError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            FetchError::Unauthorized => f.write_str("Token expired: open Claude Code once to refresh it"),
            FetchError::RateLimited(wait) => write!(f, "Rate limited, retrying in {}s", wait.as_secs()),
            FetchError::Failed(message) => f.write_str(message),
        }
    }
}

pub fn fetch(access_token: Option<String>) -> Result<Vec<UsageRow>, FetchError> {
    let token = access_token.ok_or(FetchError::Failed("Not logged in: run claude and /login".into()))?;
    let response = crate::http::agent()
        .get("https://api.anthropic.com/api/oauth/usage")
        .header("Authorization", &format!("Bearer {token}"))
        .header("anthropic-beta", "oauth-2025-04-20")
        .call();
    let mut response = response.map_err(|e| FetchError::Failed(e.to_string()))?;
    match response.status().as_u16() {
        200..=299 => {
            let body = response.body_mut().read_to_string().map_err(|e| FetchError::Failed(e.to_string()))?;
            decode(&body).map_err(|e| FetchError::Failed(format!("Unexpected response: {e}")))
        }
        401 => Err(FetchError::Unauthorized),
        429 => {
            let wait = response.headers().get("Retry-After").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse::<f64>().ok());
            // A huge value would panic Duration::from_secs_f64.
            Err(FetchError::RateLimited(Duration::from_secs_f64(wait.filter(|w| w.is_finite()).unwrap_or(60.0).clamp(0.0, 3600.0))))
        }
        code => Err(FetchError::Failed(format!("API returned HTTP {code}"))),
    }
}

pub fn round(value: f64) -> i64 {
    value.round() as i64
}

/// "resets in 2h 14m" style countdown.
pub fn reset_description(date: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let minutes = ((date - now).num_seconds() / 60).max(0);
    let (d, h, m) = (minutes / 1440, minutes % 1440 / 60, minutes % 60);
    if d > 0 {
        format!("resets in {d}d {h}h")
    } else if h > 0 {
        format!("resets in {h}h {m}m")
    } else {
        format!("resets in {m}m")
    }
}

/// "Mon, 30 Nov at 12:24" in local time.
pub fn when(date: DateTime<Utc>) -> String {
    date.with_timezone(&Local).format("%a, %-d %b at %H:%M").to_string()
}

/// Where a limit ends up if usage keeps the pace it has had since the window started.
#[derive(Debug, Clone, PartialEq)]
pub enum Projection {
    /// Too little of the window has passed to tell the pace.
    TooEarly,
    /// The limit lasts until reset, ending near this percentage.
    Lasts(f64),
    /// The limit hits 100% at this date, before the reset.
    RunsOut(DateTime<Utc>),
}

fn window_length(group: &str) -> Option<f64> {
    match group {
        "session" => Some(5.0 * 3600.0),
        "weekly" => Some(7.0 * 86400.0),
        _ => None,
    }
}

pub fn projection(row: &UsageRow, now: DateTime<Utc>) -> Option<Projection> {
    let length = window_length(&row.group)?;
    let elapsed = length - (row.resets_at? - now).num_milliseconds() as f64 / 1000.0;
    if !(0.0..=length).contains(&elapsed) {
        return None;
    }
    // shortcut: linear average since window start, ignores daily rhythm; upgrade to a recent-window rate if it misleads.
    if elapsed < length * 0.05 {
        return Some(Projection::TooEarly);
    }
    if row.percent >= 100.0 {
        return Some(Projection::RunsOut(now));
    }
    let projected = row.percent * length / elapsed;
    if projected <= 100.0 {
        return Some(Projection::Lasts(projected));
    }
    let seconds = (100.0 - row.percent) * elapsed / row.percent;
    Some(Projection::RunsOut(now + TimeDelta::milliseconds((seconds * 1000.0) as i64)))
}

/// How worrying a limit is. Higher is worse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AlertLevel {
    None = 0,
    Pace = 1,
    High = 2,
}

/// `High` from HIGH% used; `Pace` when the current pace runs out before the reset.
pub fn alert_level(row: &UsageRow, now: DateTime<Utc>) -> AlertLevel {
    if row.percent >= HIGH {
        AlertLevel::High
    } else if matches!(projection(row, now), Some(Projection::RunsOut(_))) {
        AlertLevel::Pace
    } else {
        AlertLevel::None
    }
}

/// One notification-worthy event. `key` is stable for a limit, its window and the level,
/// so the same alert is sent once per window.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageAlert {
    pub key: String,
    pub title: String,
    pub body: String,
}

pub fn alerts(rows: &[UsageRow], now: DateTime<Utc>) -> Vec<UsageAlert> {
    rows.iter()
        .filter_map(|row| {
            let level = alert_level(row, now);
            if level == AlertLevel::None {
                return None;
            }
            let window = row.resets_at.map(|d| (d.timestamp() / 60).to_string()).unwrap_or_else(|| "none".into());
            let percent = round(row.percent);
            let (title, body) = match (level, projection(row, now)) {
                (AlertLevel::Pace, Some(Projection::RunsOut(date))) => (
                    format!("{}: heavy usage", row.title),
                    format!("{percent}% used. At this pace it runs out {}.", when(date)),
                ),
                _ => (
                    format!("{}: {percent}% used", row.title),
                    row.resets_at.map(|d| format!("Resets {}.", when(d))).unwrap_or_default(),
                ),
            };
            Some(UsageAlert { key: format!("{}|{window}|{}", row.title, level as i32), title, body })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).unwrap()
    }

    #[test]
    fn prefers_limits_array() {
        let json = r#"{
          "five_hour": null,
          "seven_day": {"utilization": 3.0, "resets_at": "2026-11-28T06:00:00.366758+00:00"},
          "extra_usage": {"is_enabled": false},
          "limits": [
            {"kind": "session", "group": "session", "percent": 23, "resets_at": "2026-11-21T15:00:00+00:00", "scope": null, "is_active": true},
            {"kind": "weekly_all", "group": "weekly", "percent": 3, "resets_at": "2026-11-28T06:00:00.366758+00:00", "scope": null, "is_active": true},
            {"kind": "weekly_scoped", "group": "weekly", "percent": 41, "resets_at": "2026-11-28T06:00:00+00:00",
             "scope": {"model": {"id": null, "display_name": "Fable"}, "surface": null}, "is_active": false}
          ]
        }"#;
        let rows = decode(json).unwrap();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Session", "Weekly", "Weekly · Fable"]);
        assert_eq!(rows.iter().map(|r| r.percent).collect::<Vec<_>>(), [23.0, 3.0, 41.0]);
        assert_eq!(rows[1].resets_at, parse_iso_date("2026-11-28T06:00:00Z"));
    }

    #[test]
    fn falls_back_to_legacy_windows() {
        let json = r#"{"five_hour": {"utilization": 23.4, "resets_at": "2025-10-17T19:00:00.123456+00:00"},
          "seven_day": {"utilization": 41.0, "resets_at": "2025-10-20T08:00:00+00:00"}, "seven_day_opus": null}"#;
        let rows = decode(json).unwrap();
        assert_eq!(rows.iter().map(|r| (r.title.as_str(), r.percent)).collect::<Vec<_>>(), [("Session 5h", 23.4), ("Weekly", 41.0)]);
        assert_eq!(rows[0].resets_at, parse_iso_date("2025-10-17T19:00:00Z"));
    }

    #[test]
    fn skips_limit_without_percent_and_titles_groups() {
        let json = r#"{"limits": [{"kind": "weekly_all", "group": "weekly", "percent": null}, {"kind": "x", "group": "weekly", "percent": 7}]}"#;
        assert_eq!(decode(json).unwrap(), [UsageRow::new("weekly", "Weekly", 7.0, None)]);
        assert_eq!(title_case("weekly_all"), "Weekly All");
    }

    #[test]
    fn empty_response_and_bad_date() {
        assert_eq!(decode("{}").unwrap(), []);
        assert!(decode(r#"{"five_hour": {"utilization": 1, "resets_at": "soon"}}"#).is_err());
    }

    #[test]
    fn reset_countdown() {
        let now = at(1_000_000);
        assert_eq!(reset_description(now + TimeDelta::minutes(134), now), "resets in 2h 14m");
        assert_eq!(reset_description(now + TimeDelta::days(3) + TimeDelta::hours(5), now), "resets in 3d 5h");
        assert_eq!(reset_description(now - TimeDelta::seconds(60), now), "resets in 0m");
    }

    #[test]
    fn pace_projection() {
        let now = at(1_000_000);
        let weekly = |percent: f64, days_left: f64| {
            UsageRow::new("weekly", "Weekly", percent, Some(now + TimeDelta::seconds((days_left * 86400.0) as i64)))
        };
        // 2 of 7 days elapsed at 20%: ends near 70%.
        assert_eq!(projection(&weekly(20.0, 5.0), now), Some(Projection::Lasts(70.0)));
        // 2 days elapsed at 50%: 25% a day, hits 100% two days from now.
        assert_eq!(projection(&weekly(50.0, 5.0), now), Some(Projection::RunsOut(now + TimeDelta::days(2))));
        assert_eq!(projection(&weekly(100.0, 3.0), now), Some(Projection::RunsOut(now)));
        // Too early in the window, a window that has reset, unknown group, or no reset date: no guess.
        assert_eq!(projection(&weekly(5.0, 6.9), now), Some(Projection::TooEarly));
        assert_eq!(projection(&weekly(5.0, -1.0), now), None);
        assert_eq!(projection(&UsageRow::new("monthly", "M", 10.0, Some(now + TimeDelta::days(1))), now), None);
        assert_eq!(projection(&UsageRow::new("weekly", "W", 10.0, None), now), None);
        // Session window is 5h: 1h elapsed at 10% ends near 50%.
        let session = UsageRow::new("session", "Session", 10.0, Some(now + TimeDelta::hours(4)));
        assert_eq!(projection(&session, now), Some(Projection::Lasts(50.0)));
    }

    #[test]
    fn alert_levels_and_keys() {
        let now = at(1_000_000);
        let reset = Some(now + TimeDelta::days(5));
        let calm = UsageRow::new("weekly", "Weekly", 20.0, reset);
        let fast = UsageRow::new("weekly", "Weekly", 50.0, reset);
        let high = UsageRow::new("weekly", "Weekly", 92.0, reset);
        assert_eq!(alert_level(&calm, now), AlertLevel::None);
        assert_eq!(alert_level(&fast, now), AlertLevel::Pace);
        assert_eq!(alert_level(&high, now), AlertLevel::High);
        let titles: Vec<_> = alerts(&[calm, fast.clone(), high.clone()], now).into_iter().map(|a| a.title).collect();
        assert_eq!(titles, ["Weekly: heavy usage", "Weekly: 92% used"]);
        // Same limit, window and level give the same key; another level does not.
        assert_eq!(alerts(std::slice::from_ref(&fast), now)[0].key, alerts(std::slice::from_ref(&fast), now + TimeDelta::seconds(60))[0].key);
        assert_ne!(alerts(&[fast], now)[0].key, alerts(&[high], now)[0].key);
    }
}
