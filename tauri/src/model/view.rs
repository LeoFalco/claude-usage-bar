//! What the model looks like on screen: the tray's text and icon, and the panel's `view`,
//! already formatted so the page only lays it out.

use super::{Model, Reading};
use crate::usage::{self, level, round, AlertLevel, Projection, UsageRow};
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};

pub struct TrayLook {
    pub text: String,
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub top: Option<i64>,
    /// The last reading failed with nothing to show.
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    pub failed: bool,
}

impl Model {
    pub fn tray(&self) -> TrayLook {
        let rows = &self.reading.rows;
        let failed = self.reading.error.is_some() && rows.is_empty();
        let text = if rows.is_empty() {
            if failed { "⚠︎".into() } else { "✳︎ …".into() }
        } else {
            let now = Utc::now();
            let level = rows.iter().map(|r| usage::alert_level(r, now)).max().unwrap_or(AlertLevel::None);
            let mark = if level == AlertLevel::None { "✳︎" } else { "⚠︎" };
            // A dot says another account is nearly used up; the panel says which.
            let other_full = self.other_emails().iter().filter_map(|e| self.others.get(e)).any(|o| o.current_top(now).is_some_and(|p| p >= usage::HIGH));
            format!("{mark} {}{}", menu_bar_title(rows), if other_full { " •" } else { "" })
        };
        TrayLook { text, top: rows.iter().map(|r| round(r.percent)).max(), failed }
    }

    pub fn view(&self, opens_at_login: bool) -> Value {
        let now = Utc::now();
        let emails = self.other_emails();
        let readings: Vec<Reading> = emails.iter().map(|e| self.others.get(e).cloned().unwrap_or_default()).collect();
        let summaries: Vec<_> = readings.iter().map(|o| summary(&o.rows, now)).collect();
        let tops: Vec<Option<f64>> = readings.iter().map(|o| o.current_top(now)).collect();
        let room = most_room(&tops, self.reading.current_top(now));
        let others: Vec<Value> = emails
            .iter()
            .zip(readings.iter().zip(summaries))
            .enumerate()
            .map(|(i, (email, (other, summary)))| {
                json!({
                    "email": email,
                    "percent": summary.as_ref().map(|(p, _)| round(*p)),
                    // Coloured by the percent it shows, so number and bar always agree.
                    "level": summary.as_ref().and_then(|(p, _)| level(*p)),
                    "caption": other.error.clone().or(summary.map(|(_, text)| text)).unwrap_or_else(|| "Not read yet".into()),
                    "mostRoom": room == Some(i),
                    "error": other.error,
                    "groups": panel_groups(&other.rows, now),
                })
            })
            .collect();
        json!({
            "groups": panel_groups(&self.reading.rows, now),
            "codex": {
                "groups": panel_groups(&self.codex.rows, now),
                "error": self.codex.error,
            },
            "others": others,
            "error": self.reading.error,
            "notice": self.notice,
            "restartReady": self.restart_ready,
            "version": self.version,
            "updated": self.reading.updated_at.map(|d| updated_ago(d, now)),
            "accounts": self.state.saved_accounts,
            "active": self.active,
            "opensAtLogin": opens_at_login,
        })
    }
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

/// The highest usage per limit group, e.g. "23% · 41%".
fn menu_bar_title(rows: &[UsageRow]) -> String {
    by_group(rows)
        .iter()
        .map(|(_, list)| format!("{}%", round(list.iter().map(|r| r.percent).fold(f64::MIN, f64::max))))
        .collect::<Vec<_>>()
        .join(" · ")
}

/// "Updated just now", "Updated 4 min ago", or the time once it is over an hour old.
fn updated_ago(updated: DateTime<Utc>, now: DateTime<Utc>) -> String {
    match (now - updated).num_minutes() {
        m if m < 1 => "Updated just now".into(),
        m if m < 60 => format!("Updated {m} min ago"),
        _ => format!("Updated at {}", updated.with_timezone(&Local).format("%H:%M")),
    }
}

/// The panel's sections: one per limit group, with the reset shown once when the group's rows
/// share it. Rows lose the group name they repeat ("Weekly · Fable" -> "Fable").
/// `tooEarly` is said when no row of the group can be projected yet because its window just started.
fn panel_groups(rows: &[UsageRow], now: DateTime<Utc>) -> Value {
    let reset_text = |d: DateTime<Utc>| format!("{} · {}", usage::reset_description(d, now), usage::when(d));
    by_group(rows)
        .into_iter()
        .map(|(group, list)| {
            let title = usage::title_case(group);
            let shared = list.iter().all(|r| r.resets_at == list[0].resets_at);
            let projections: Vec<_> = list.iter().map(|row| usage::projection(row, now)).collect();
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
                        Some(Projection::Lasts(p)) => json!({"kind": "lasts", "text": format!("At this pace: lasts, about {}% at reset", round(*p))}),
                        Some(Projection::RunsOut(d)) => json!({"kind": "runsOut", "text": format!("At this pace: runs out {}", usage::when(*d))}),
                        _ => Value::Null,
                    };
                    json!({
                        "title": label,
                        "percent": round(row.percent),
                        "level": level(row.percent),
                        "reset": if shared { None } else { row.resets_at.map(reset_text) },
                        "projection": projection,
                    })
                })
                .collect();
            let projected = projections.iter().any(|p| matches!(p, Some(Projection::Lasts(_) | Projection::RunsOut(_))));
            json!({
                "title": title,
                "reset": if shared { list[0].resets_at.map(reset_text) } else { None },
                "tooEarly": (!projected && projections.contains(&Some(Projection::TooEarly))).then_some("Too early in the window to project the pace"),
                "rows": rows,
            })
        })
        .collect()
}

/// The fullest limit of an account, for its one-line entry: (percent, "Weekly · Fable 71% · resets in 2d 4h").
fn summary(rows: &[UsageRow], now: DateTime<Utc>) -> Option<(f64, String)> {
    let top = rows.iter().max_by(|a, b| a.percent.total_cmp(&b.percent))?;
    let reset = top.resets_at.map(|d| format!(" · {}", usage::reset_description(d, now))).unwrap_or_default();
    Some((top.percent, format!("{} {}%{reset}", top.title, round(top.percent))))
}

/// Which of the other accounts has the most room: the lowest fullest limit, only when it is below the active one's.
fn most_room(others: &[Option<f64>], active: Option<f64>) -> Option<usize> {
    let (index, top) = others.iter().enumerate().filter_map(|(i, t)| t.map(|t| (i, t))).min_by(|a, b| a.1.total_cmp(&b.1))?;
    active.is_none_or(|a| top < a).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::super::tests::model;
    use super::*;
    use chrono::{TimeDelta, TimeZone};
    use std::collections::BTreeSet;

    fn at(seconds: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(seconds, 0).unwrap()
    }

    #[test]
    fn menu_bar_shows_the_top_of_each_group() {
        let rows = [UsageRow::new("session", "Session", 23.4, None), UsageRow::new("weekly", "Weekly", 3.0, None), UsageRow::new("weekly", "Weekly · Fable", 41.0, None)];
        assert_eq!(menu_bar_title(&rows), "23% · 41%");
    }

    #[test]
    fn dot_ignores_failed_readings_and_reset_windows() {
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        m.reading.rows = vec![UsageRow::new("g", "Session", 10.0, None)];
        let later = Some(Utc::now() + TimeDelta::hours(1));
        let past = Some(Utc::now() - TimeDelta::hours(1));
        let reading = |rows, error| Reading { rows, error, updated_at: None };
        let dot = |m: &Model| m.tray().text.ends_with(" •");
        m.others.insert("b@x.com".into(), reading(vec![UsageRow::new("g", "Weekly", 95.0, later)], None));
        assert!(dot(&m));
        m.others.get_mut("b@x.com").unwrap().error = Some("Login expired".into());
        assert!(!dot(&m), "a failed reading is not current");
        m.others.insert("b@x.com".into(), reading(vec![UsageRow::new("g", "Weekly", 95.0, past)], None));
        assert!(!dot(&m), "the window has reset since");
        // A stale reading kept for the account that is active now does not count as another's.
        m.others.insert("a@x.com".into(), reading(vec![UsageRow::new("g", "Weekly", 95.0, later)], None));
        assert!(!dot(&m));
    }

    #[test]
    fn tray_says_when_there_is_nothing_to_show() {
        let mut m = model(Some("a@x.com"), &["a@x.com"]);
        assert_eq!((m.tray().text.as_str(), m.tray().failed), ("✳︎ …", false));
        m.record(Some("a@x.com"), Err("Not logged in".into()));
        assert_eq!((m.tray().text.as_str(), m.tray().failed), ("⚠︎", true));
    }

    #[test]
    fn another_account_is_coloured_by_the_percent_it_shows() {
        let mut m = model(Some("a@x.com"), &["a@x.com", "b@x.com"]);
        let past = Some(Utc::now() - TimeDelta::hours(1));
        let later = Some(Utc::now() + TimeDelta::days(3));
        m.others.insert("b@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Weekly", 95.0, later)], error: Some("Login expired".into()), updated_at: None });
        let other = &m.view(false)["others"][0];
        assert_eq!((&other["percent"], &other["level"]), (&json!(95), &json!("high")), "a failed reading keeps its colour");
        m.others.insert("b@x.com".into(), Reading { rows: vec![UsageRow::new("g", "Session", 95.0, past), UsageRow::new("g", "Weekly", 75.0, later)], error: None, updated_at: None });
        let other = &m.view(false)["others"][0];
        assert_eq!((&other["percent"], &other["level"]), (&json!(95), &json!("high")));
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
        assert_eq!(groups[1]["rows"][1]["reset"], Value::Null);
        // Day 1 of 7: no projection yet, and the panel says why.
        assert!(groups[1]["tooEarly"].is_string());
        assert!(groups[0]["tooEarly"].is_null());
        // Different resets in one group: each row keeps its own.
        let split = [UsageRow::new("weekly", "Weekly", 1.0, weekly_reset), UsageRow::new("weekly", "Weekly · Opus", 2.0, None)];
        let groups = panel_groups(&split, now);
        assert_eq!(groups[0]["reset"], Value::Null);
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

    /// Every key path in a JSON value, array items merged.
    fn shape(value: &Value, path: &str, out: &mut BTreeSet<String>) {
        match value {
            Value::Object(map) => map.iter().for_each(|(k, v)| {
                let path = format!("{path}.{k}");
                out.insert(path.clone());
                shape(v, &path, out);
            }),
            Value::Array(items) => items.iter().for_each(|v| shape(v, &format!("{path}[]"), out)),
            _ => {}
        }
    }

    /// ui/sample.json is what screenshots show: it must keep up with the view the app really sends.
    #[test]
    fn sample_json_has_the_shape_of_the_view() {
        let sample: Value = serde_json::from_str(include_str!("../../../ui/sample.json")).unwrap();
        let (mut want, mut got) = (BTreeSet::new(), BTreeSet::new());
        shape(&Model::demo("1.0.0".into()).view(true), "", &mut want);
        shape(&sample, "", &mut got);
        assert_eq!(got, want);
    }
}
