//! Response of `GET https://api.anthropic.com/api/oauth/usage` (the endpoint behind Claude Code's
//! /usage) and what the app derives from it: rows, menu bar title, pace projection and alerts.

use chrono::{DateTime, Local, TimeDelta, Timelike, Utc};
use serde::{Deserialize, Deserializer};
use std::fmt;
use std::time::Duration;

/// From this percentage a limit counts as nearly used up, everywhere it is shown.
pub const HIGH: f64 = 90.0;
/// From this percentage a limit's bar turns orange.
pub const WARN: f64 = 70.0;

/// The color step of a usage bar: "high", "warn" or none.
pub fn level(percent: f64) -> Option<&'static str> {
    if percent >= HIGH {
        Some("high")
    } else if percent >= WARN {
        Some("warn")
    } else {
        None
    }
}

/// One line of the panel: a plan limit and how much of it is used.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRow {
    pub group: String,
    pub title: String,
    /// Percentage used (0-100).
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
fn title_case(group: &str) -> String {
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

/// Reads one account's usage with its OAuth access token.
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

/// Rows by limit group, groups in API order.
fn by_group(rows: &[UsageRow]) -> Vec<(&str, Vec<&UsageRow>)> {
    let mut groups: Vec<(&str, Vec<&UsageRow>)> = Vec::new();
    for row in rows {
        match groups.iter_mut().find(|(g, _)| *g == row.group) {
            Some((_, list)) => list.push(row),
            None => groups.push((&row.group, vec![row])),
        }
    }
    groups
}

/// Menu bar title: the highest usage per limit group, in API order, e.g. "23% · 41%".
pub fn menu_bar_title(rows: &[UsageRow]) -> String {
    by_group(rows)
        .iter()
        .map(|(_, list)| format!("{}%", round(list.iter().map(|r| r.percent).fold(f64::MIN, f64::max))))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// "resets in 2h 14m" style countdown.
fn reset_description(date: DateTime<Utc>, now: DateTime<Utc>) -> String {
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
fn when(date: DateTime<Utc>) -> String {
    date.with_timezone(&Local).format("%a, %-d %b at %H:%M").to_string()
}

/// Where a limit ends up if usage keeps the pace it has had since the window started.
#[derive(Debug, Clone, PartialEq)]
enum Projection {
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

/// Linear projection from the average pace since the window started. None for unknown windows.
fn projection(row: &UsageRow, now: DateTime<Utc>) -> Option<Projection> {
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

/// "Updated just now", "Updated 4 min ago", or the time once it is over an hour old.
pub fn updated_ago(updated: DateTime<Utc>, now: DateTime<Utc>) -> String {
    match (now - updated).num_minutes() {
        m if m < 1 => "Updated just now".into(),
        m if m < 60 => format!("Updated {m} min ago"),
        _ => format!("Updated at {}", updated.with_timezone(&Local).format("%H:%M")),
    }
}

/// The panel's sections: one per limit group, in API order, with the reset shown once when the
/// group's rows share it. Rows lose the group name they repeat ("Weekly · Fable" -> "Fable").
/// `tooEarly` is said when no row of the group can be projected yet because its window just started.
pub fn panel_groups(rows: &[UsageRow], now: DateTime<Utc>) -> serde_json::Value {
    let reset_text = |d: DateTime<Utc>| format!("{} · {}", reset_description(d, now), when(d));
    by_group(rows)
        .into_iter()
        .map(|(group, list)| {
            let title = title_case(group);
            let shared = list.iter().all(|r| r.resets_at == list[0].resets_at);
            let projections: Vec<_> = list.iter().map(|row| projection(row, now)).collect();
            let rows: Vec<_> = list
                .iter()
                .zip(&projections)
                .map(|(row, projection)| {
                    let label = match row.title.strip_prefix(&title) {
                        Some("") => "All models",
                        Some(rest) => rest.strip_prefix(" · ").unwrap_or(&row.title),
                        None => &row.title,
                    };
                    let projection = match projection {
                        Some(Projection::Lasts(p)) => serde_json::json!({"kind": "lasts", "text": format!("At this pace: lasts, about {}% at reset", round(*p))}),
                        Some(Projection::RunsOut(d)) => serde_json::json!({"kind": "runsOut", "text": format!("At this pace: runs out {}", when(*d))}),
                        _ => serde_json::Value::Null,
                    };
                    serde_json::json!({
                        "title": label,
                        "percent": round(row.percent),
                        "level": level(row.percent),
                        "reset": if shared { None } else { row.resets_at.map(reset_text) },
                        "projection": projection,
                    })
                })
                .collect();
            let projected = projections.iter().any(|p| matches!(p, Some(Projection::Lasts(_) | Projection::RunsOut(_))));
            serde_json::json!({
                "title": title,
                "reset": if shared { list[0].resets_at.map(reset_text) } else { None },
                "tooEarly": (!projected && projections.contains(&Some(Projection::TooEarly))).then_some("Too early in the window to project the pace"),
                "rows": rows,
            })
        })
        .collect()
}

/// The fullest limit of an account, for its one-line entry: (percent, "Weekly · Fable 71% · resets in 2d 4h").
pub fn summary(rows: &[UsageRow], now: DateTime<Utc>) -> Option<(f64, String)> {
    let top = rows.iter().max_by(|a, b| a.percent.total_cmp(&b.percent))?;
    let reset = top.resets_at.map(|d| format!(" · {}", reset_description(d, now))).unwrap_or_default();
    Some((top.percent, format!("{} {}%{reset}", top.title, round(top.percent))))
}

/// Which of the other accounts has the most room: the lowest fullest limit, only when it is below the active one's.
pub fn most_room(others: &[Option<f64>], active: Option<f64>) -> Option<usize> {
    let (index, top) = others.iter().enumerate().filter_map(|(i, t)| t.map(|t| (i, t))).min_by(|a, b| a.1.total_cmp(&b.1))?;
    active.is_none_or(|a| top < a).then_some(index)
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
        assert_eq!(rows[1].resets_at, parse_iso_date("2026-11-28T06:00:00Z"));
        assert_eq!(menu_bar_title(&rows), "23% · 41%");
    }

    #[test]
    fn falls_back_to_legacy_windows() {
        let json = r#"{"five_hour": {"utilization": 23.4, "resets_at": "2025-10-17T19:00:00.123456+00:00"},
          "seven_day": {"utilization": 41.0, "resets_at": "2025-10-20T08:00:00+00:00"}, "seven_day_opus": null}"#;
        let rows = decode(json).unwrap();
        assert_eq!(rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["Session 5h", "Weekly"]);
        assert_eq!(menu_bar_title(&rows), "23% · 41%");
    }

    #[test]
    fn skips_limit_without_percent_and_titles_groups() {
        let json = r#"{"limits": [{"kind": "weekly_all", "group": "weekly", "percent": null}, {"kind": "x", "group": "weekly", "percent": 7}]}"#;
        assert_eq!(menu_bar_title(&decode(json).unwrap()), "7%");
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

    #[test]
    fn groups_share_the_reset_and_drop_the_repeated_name() {
        let now = at(1_000_000);
        let weekly_reset = Some(now + TimeDelta::days(6) + TimeDelta::hours(16));
        let rows = [
            UsageRow::new("session", "Session", 92.0, Some(now + TimeDelta::hours(1))),
            UsageRow::new("weekly", "Weekly", 24.0, weekly_reset),
            UsageRow::new("weekly", "Weekly · Fable", 36.0, weekly_reset),
        ];
        let groups = panel_groups(&rows, now);
        assert_eq!(groups[0]["title"], "Session");
        assert_eq!(groups[0]["rows"][0]["level"], "high");
        assert_eq!(groups[1]["title"], "Weekly");
        assert!(groups[1]["reset"].as_str().unwrap().starts_with("resets in 6d 16h · "));
        assert_eq!(groups[1]["rows"][0]["title"], "All models");
        assert_eq!(groups[1]["rows"][1]["title"], "Fable");
        assert_eq!(groups[1]["rows"][1]["reset"], serde_json::Value::Null);
        // Day 1 of 7: no projection yet, and the panel says why.
        assert!(groups[1]["tooEarly"].is_string());
        assert!(groups[0]["tooEarly"].is_null());
        // Different resets in one group: each row keeps its own.
        let split = [UsageRow::new("weekly", "Weekly", 1.0, weekly_reset), UsageRow::new("weekly", "Weekly · Opus", 2.0, None)];
        let groups = panel_groups(&split, now);
        assert_eq!(groups[0]["reset"], serde_json::Value::Null);
        assert!(groups[0]["rows"][0]["reset"].is_string());
        // One row already has a pace to show: the group is not "too early".
        let mixed = [UsageRow::new("weekly", "Weekly", 1.0, weekly_reset), UsageRow::new("weekly", "Weekly · Opus", 20.0, Some(now + TimeDelta::days(5)))];
        assert!(panel_groups(&mixed, now)[0]["tooEarly"].is_null());
    }

    #[test]
    fn summary_and_most_room() {
        let now = at(1_000_000);
        let rows = [UsageRow::new("weekly", "Weekly", 20.0, None), UsageRow::new("weekly", "Weekly · Fable", 71.0, Some(now + TimeDelta::hours(52)))];
        assert_eq!(summary(&rows, now), Some((71.0, "Weekly · Fable 71% · resets in 2d 4h".into())));
        assert_eq!(summary(&[], now), None);
        assert_eq!(most_room(&[Some(91.0), Some(12.0)], Some(36.0)), Some(1));
        // Not better than the active account, or nothing read yet: no tag.
        assert_eq!(most_room(&[Some(50.0)], Some(36.0)), None);
        assert_eq!(most_room(&[None, Some(50.0)], None), Some(1));
        assert_eq!(most_room(&[None], Some(1.0)), None);
    }

    #[test]
    fn updated_ago_wording() {
        let now = at(1_000_000);
        assert_eq!(updated_ago(now - TimeDelta::seconds(20), now), "Updated just now");
        assert_eq!(updated_ago(now - TimeDelta::minutes(4), now), "Updated 4 min ago");
        assert!(updated_ago(now - TimeDelta::minutes(90), now).starts_with("Updated at "));
    }
}
