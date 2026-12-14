//! Reads Codex account rate limits through its local app-server.

use crate::usage::UsageRow;
use chrono::{TimeZone, Utc};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

pub fn fetch() -> Result<Vec<UsageRow>, String> {
    let executable = ["/opt/homebrew/bin/codex", "/usr/local/bin/codex"]
        .into_iter().find(|path| std::path::Path::new(path).is_file()).unwrap_or("codex");
    let mut child = Command::new(executable)
        .args(["app-server", "--listen", "stdio://"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start Codex app-server: {e}"))?;

    let result = (|| {
        let mut input = child.stdin.take().ok_or("Could not open Codex app-server input")?;
        let output = BufReader::new(child.stdout.take().ok_or("Could not open Codex app-server output")?);
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in output.lines() {
                if sender.send(line.map_err(|e| e.to_string())).is_err() { break; }
            }
        });
        let initialize = json!({"method":"initialize","id":0,"params":{"clientInfo":{"name":"claude_usage_bar","title":"Claude Usage Bar","version":env!("CARGO_PKG_VERSION")}}});
        writeln!(input, "{initialize}").map_err(|e| format!("Could not initialize Codex app-server: {e}"))?;
        response(&lines, 0)?;
        writeln!(input, "{{\"method\":\"initialized\",\"params\":{{}}}}").map_err(|e| e.to_string())?;
        writeln!(input, "{{\"method\":\"account/rateLimits/read\",\"id\":1}}").map_err(|e| e.to_string())?;
        let answer = response(&lines, 1)?;
        parse_limits(&answer)
    })();
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn response(lines: &Receiver<Result<String, String>>, id: u64) -> Result<Value, String> {
    loop {
        let line = lines.recv_timeout(Duration::from_secs(10)).map_err(|_| "Codex app-server timed out".to_string())?
            .map_err(|e| format!("Could not read Codex app-server: {e}"))?;
        let message: Value = serde_json::from_str(&line).map_err(|e| format!("Invalid Codex app-server response: {e}"))?;
        if message["id"].as_u64() != Some(id) {
            continue;
        }
        if let Some(error) = message.get("error") {
            return Err(error["message"].as_str().unwrap_or("Codex app-server request failed").into());
        }
        return message.get("result").cloned().ok_or_else(|| "Codex app-server response had no result".into());
    }
}

fn parse_limits(answer: &Value) -> Result<Vec<UsageRow>, String> {
    let limits: Vec<&Value> = match answer.get("rateLimitsByLimitId").and_then(Value::as_object) {
        Some(limits) => limits.values().collect(),
        None => vec![answer.get("rateLimits").filter(|v| v.is_object()).ok_or("Codex did not return rate limits")?],
    };
    let mut rows = Vec::new();
    for limit in limits {
        for (window, label) in [("primary", "Primary"), ("secondary", "Secondary")] {
            let Some(bucket) = limit.get(window).filter(|v| !v.is_null()) else { continue };
            let Some(percent) = bucket.get("usedPercent").and_then(Value::as_f64).filter(|p| (0.0..=100.0).contains(p)) else { continue };
            let mins = bucket.get("windowDurationMins").and_then(Value::as_i64).unwrap_or_default();
            let title = if mins >= 1440 && mins % 1440 == 0 { format!("{}-day", mins / 1440) }
                else if mins >= 60 && mins % 60 == 0 { format!("{}-hour", mins / 60) }
                else if mins > 0 { format!("{mins}-min") } else { label.into() };
            let reset = bucket.get("resetsAt").and_then(Value::as_i64).and_then(|s| Utc.timestamp_opt(s, 0).single());
            rows.push(UsageRow::new("codex", &title, percent, reset));
        }
    }
    if rows.is_empty() { Err("No Codex rate limits are available for this account".into()) } else { Ok(rows) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codex_limit_windows() {
        let data = json!({"rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":42.0,"windowDurationMins":300,"resetsAt":1800000000},"secondary":{"usedPercent":67.0,"windowDurationMins":10080,"resetsAt":1800003600}}}});
        let rows = parse_limits(&data).unwrap();
        assert_eq!(rows.iter().map(|r| (r.title.as_str(), r.percent)).collect::<Vec<_>>(), [("5-hour", 42.0), ("7-day", 67.0)]);
    }

    #[test]
    fn parses_the_single_limit_response_too() {
        let data = json!({"rateLimits":{"primary":{"usedPercent":25.0,"windowDurationMins":300}}});
        let rows = parse_limits(&data).unwrap();
        assert_eq!((rows[0].title.as_str(), rows[0].percent), ("5-hour", 25.0));
    }
}
