use std::collections::HashSet;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::Deserialize;

use super::tail::JsonlTailer;
use crate::model::*;

/// teveus: `~/.config/teveus/usage.jsonl`, one line per billed model response,
/// written by teveus itself (`internal/agent/usage.go`). `TEVEUS_CONFIG` moves
/// the whole config directory, so it moves the ledger too.
#[derive(Default)]
pub struct Teveus {
    tailer: JsonlTailer,
    seen: HashSet<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Line {
    time: Option<String>,
    id: Option<String>,
    session: Option<String>,
    model: Option<String>,
    project: Option<String>,
    cwd: Option<String>,
    #[serde(default)]
    input: u64,
    #[serde(default)]
    output: u64,
    #[serde(default)]
    cache_read: u64,
    #[serde(default)]
    cache_write: u64,
    cost: Option<f64>,
}

impl Teveus {
    fn config_dir() -> PathBuf {
        env_path("TEVEUS_CONFIG").unwrap_or_else(|| home().join(".config").join("teveus"))
    }
}

impl Provider for Teveus {
    fn watch_paths(&self) -> Vec<PathBuf> {
        vec![Self::config_dir()]
    }

    fn scan(&mut self, cutoff: DateTime<Utc>, out: &mut ScanOutput) {
        let roots = self.watch_paths();
        let seen = &mut self.seen;
        self.tailer.scan(&roots, cutoff, is_jsonl, |path, line| {
            let fallback = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if let Some(event) = parse(line, &fallback) {
                if event.date >= cutoff && seen.insert(event.key.clone()) {
                    out.events.push(event);
                }
            }
        });
    }
}

fn is_jsonl(path: &std::path::Path) -> bool {
    path.extension().is_some_and(|e| e == "jsonl") && path.file_name().is_some_and(|n| n == "usage.jsonl")
}

pub fn parse(line: &[u8], fallback_project: &str) -> Option<UsageEvent> {
    let entry: Line = serde_json::from_slice(line).ok()?;
    let date = parse_timestamp(entry.time.as_deref()?)?;
    let model = entry.model.filter(|m| !m.is_empty())?;
    if entry.input == 0 && entry.output == 0 && entry.cache_read == 0 && entry.cache_write == 0 {
        return None;
    }

    // teveus writes one line per response, so the id is already unique; the
    // timestamp and session keep lines distinct if an id is ever missing.
    let key = match entry.id {
        Some(id) if !id.is_empty() => id,
        _ => format!("{date}:{model}:{}", entry.session.unwrap_or_default()),
    };

    let project = entry
        .project
        .filter(|p| !p.is_empty())
        .or_else(|| entry.cwd.map(|c| dir_name(&c)))
        .filter(|p| !p.is_empty());

    Some(UsageEvent {
        key,
        date,
        tool: Tool::Teveus,
        // "anthropic/claude-sonnet-5" -> "claude-sonnet-5", so Pricing matches it.
        model: model.rsplit('/').next().unwrap_or(&model).to_string(),
        project: project.unwrap_or_else(|| fallback_project.to_string()),
        input: entry.input,
        output: entry.output,
        cache_write: entry.cache_write,
        cache_read: entry.cache_read,
        cost: entry.cost.filter(|c| *c > 0.0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ledger_line() {
        let line = br#"{"time":"2026-10-31T09:12:44.855Z","id":"20261031091244.855000000-api-abc123","session":"api-abc123","provider":"anthropic","model":"claude-sonnet-5","project":"app","cwd":"/Users/me/app","input":12,"output":340,"cacheRead":29570,"cacheWrite":9140,"cost":0.0342,"subagent":false}"#;
        let e = parse(line, "fallback").unwrap();
        assert_eq!(e.tool, Tool::Teveus);
        assert_eq!(e.project, "app");
        assert_eq!(e.model, "claude-sonnet-5");
        assert_eq!((e.input, e.output, e.cache_write, e.cache_read), (12, 340, 9140, 29570));
        assert_eq!(e.cost, Some(0.0342));
    }

    #[test]
    fn strips_provider_prefix_and_keeps_zero_cost_unknown() {
        let line = br#"{"time":"2026-10-31T09:12:44Z","id":"x","model":"openai/gpt-5.4-mini","input":5,"output":1,"cost":0}"#;
        let e = parse(line, "p").unwrap();
        assert_eq!(e.model, "gpt-5.4-mini");
        assert_eq!(e.cost, None);
        assert_eq!(e.project, "p");
    }

    #[test]
    fn skips_empty_and_malformed_lines() {
        assert!(parse(br#"{"time":"2026-10-31T09:12:44Z","model":"m","input":0,"output":0}"#, "p").is_none());
        assert!(parse(br#"{"model":"m","input":5}"#, "p").is_none());
        assert!(parse(b"not json", "p").is_none());
    }
}
