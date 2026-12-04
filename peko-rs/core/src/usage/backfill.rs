//! ADR-141 D6: use from before the record, read once from session logs.
//!
//! A session log keeps each step's time, model and usage
//! (`RoleMetadata::Assistant`). The first time an engine runs with the
//! record, it reads every loaded peko's logs and writes the steps from
//! before recording began as record lines into `<YYYY-MM>.sessions.jsonl`
//! beside the live month files. They carry no acting-for record (a log
//! doesn't keep one) and are priced at today's prices. Calls made outside
//! a session (the reviewer, the memory tidy-up) aren't in any log, so
//! they are missing.
//!
//! Each month file is written whole (temp file, then rename) and a marker
//! is written last, so a read cut short is simply done again.

use std::collections::BTreeMap;
use std::io::BufRead as _;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use peko_message::TokenUsage;
use peko_providers::catalog::ModelConfig;

use super::{UsageLine, LINE_VERSION};

/// The marker written once the logs have been read.
pub const DONE_FILE: &str = "from-sessions";

/// The file a month's lines read from session logs go to.
#[must_use]
pub fn sessions_file(month: &str) -> String {
    format!("{month}.sessions.jsonl")
}

/// One peko whose logs are read.
#[derive(Debug, Clone)]
pub struct PekoLogs {
    /// The peko's local id, as the record names it.
    pub peko: String,
    /// Its `local/sessions` folder.
    pub sessions_dir: PathBuf,
}

/// Read the logs of `pekos` into `dir` once: every step before `before`.
/// Returns how many lines were written, or `None` when it was done
/// before.
pub fn backfill(
    dir: &Path,
    pekos: &[PekoLogs],
    catalog: &[ModelConfig],
    before: DateTime<Utc>,
) -> std::io::Result<Option<usize>> {
    if dir.join(DONE_FILE).exists() {
        return Ok(None);
    }
    let mut months: BTreeMap<String, Vec<UsageLine>> = BTreeMap::new();
    for peko in pekos {
        for line in steps(peko, catalog, before) {
            months
                .entry(line.at.format("%Y-%m").to_string())
                .or_default()
                .push(line);
        }
    }
    std::fs::create_dir_all(dir)?;
    let mut written = 0;
    for (month, mut lines) in months {
        lines.sort_by_key(|l| l.at);
        let mut text = String::new();
        for line in &lines {
            text.push_str(&serde_json::to_string(line).map_err(std::io::Error::other)?);
            text.push('\n');
        }
        let path = dir.join(sessions_file(&month));
        let tmp = path.with_extension("jsonl.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        written += lines.len();
    }
    std::fs::write(
        dir.join(DONE_FILE),
        format!("{} {written}\n", Utc::now().to_rfc3339()),
    )?;
    Ok(Some(written))
}

/// The steps one peko's logs hold from before `before`, as record lines.
fn steps(peko: &PekoLogs, catalog: &[ModelConfig], before: DateTime<Utc>) -> Vec<UsageLine> {
    let Ok(entries) = std::fs::read_dir(&peko.sessions_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        // `<id>.jsonl` and its pages `<id>.N.jsonl`.
        if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
            continue;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        for text in std::io::BufReader::new(file).lines().map_while(Result::ok) {
            if let Some(line) = step(&text, &peko.peko, catalog) {
                if line.at < before {
                    out.push(line);
                }
            }
        }
    }
    out
}

/// One log line as a record line, when it is a model's step.
fn step(text: &str, peko: &str, catalog: &[ModelConfig]) -> Option<UsageLine> {
    // Cheap test before parsing: most lines are not a model's step.
    if !text.contains("\"Assistant\"") {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let meta = value.get("role_metadata")?.get("Assistant")?;
    let usage: TokenUsage = serde_json::from_value(meta.get("usage")?.clone()).ok()?;
    if usage.input == 0 && usage.output == 0 {
        return None;
    }
    let at = value
        .get("timestamp")
        .or_else(|| value.get("ts"))
        .and_then(serde_json::Value::as_str)
        .and_then(|t| DateTime::parse_from_rfc3339(t).ok())?
        .with_timezone(&Utc);
    let wire = meta.get("model").and_then(serde_json::Value::as_str)?;
    // The configured model, when exactly one entry goes by that name.
    let entries: Vec<&ModelConfig> = catalog
        .iter()
        .filter(|c| c.model_id == wire || c.id == wire)
        .collect();
    let (model, pricing) = match entries.as_slice() {
        [entry] => (entry.id.clone(), entry.spec.and_then(|s| s.pricing)),
        _ => (wire.to_string(), None),
    };
    Some(UsageLine {
        v: LINE_VERSION,
        at,
        peko: peko.to_string(),
        model,
        usage,
        cost: pricing.map(|p| peko_engine::compute_usage_cost_usd(Some(p), &usage)),
        acting_for: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, wire: &str, priced: bool) -> ModelConfig {
        let mut config = ModelConfig::new(
            id,
            peko_providers::catalog::ApiFormat::AnthropicMessages,
            "https://api.anthropic.com",
            wire,
        );
        if priced {
            config.spec = Some(peko_providers::spec::ModelSpec {
                pricing: Some(peko_providers::spec::PricingHint {
                    input_per_million: Some(1.0),
                    output_per_million: Some(5.0),
                    ..Default::default()
                }),
                ..Default::default()
            });
        }
        config
    }

    fn assistant(at: &str, model: &str, input: u64) -> String {
        serde_json::json!({
            "type": "message.v2", "role": "assistant", "timestamp": at,
            "content": [{"type": "text", "text": "hi"}],
            "role_metadata": {"Assistant": {"provider": "anthropic", "model": model,
                "usage": {"input": input, "output": 10, "total": input + 10}}},
        })
        .to_string()
    }

    #[test]
    fn earlier_steps_become_lines_once_and_later_ones_are_left_to_the_record() {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        std::fs::create_dir_all(&sessions).unwrap();
        let user =
            serde_json::json!({"type": "message.v2", "role": "user", "content": []}).to_string();
        std::fs::write(
            sessions.join("s1.jsonl"),
            [
                user,
                assistant("2026-11-20T10:00:00Z", "claude-haiku-5-5", 1000),
                assistant("2026-12-03T10:00:00Z", "gpt-x", 2000),
                // After recording began: the record has it already.
                assistant("2026-12-04T12:00:00Z", "claude-haiku-5-5", 3000),
            ]
            .join("\n"),
        )
        .unwrap();
        // A second page of the same session.
        std::fs::write(
            sessions.join("s1.1.jsonl"),
            assistant("2026-11-21T10:00:00Z", "claude-haiku-5-5", 500),
        )
        .unwrap();
        std::fs::write(sessions.join("sessions.json"), "{}").unwrap();
        let catalog = [
            entry("haiku", "claude-haiku-5-5", true),
            entry("x-direct", "gpt-x", false),
            entry("x-router", "gpt-x", false),
        ];
        let usage_dir = home.path().join("usage");
        let before = DateTime::parse_from_rfc3339("2026-12-04T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let pekos = [PekoLogs {
            peko: "prin_1".into(),
            sessions_dir: sessions,
        }];
        assert_eq!(
            backfill(&usage_dir, &pekos, &catalog, before).unwrap(),
            Some(3)
        );
        let november: Vec<UsageLine> =
            std::fs::read_to_string(usage_dir.join(sessions_file("2026-11")))
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
        assert_eq!(november.len(), 2);
        assert_eq!(november[0].model, "haiku", "one entry has that name");
        assert_eq!(november[0].usage.input, 1000, "sorted by time");
        assert!(
            november[0].cost.is_some_and(|c| c > 0.0),
            "priced at today's price"
        );
        assert!(november[0].acting_for.is_none());
        let december = std::fs::read_to_string(usage_dir.join(sessions_file("2026-12"))).unwrap();
        // Two entries share the wire name: it stays the wire name, unpriced.
        assert!(december.contains("\"model\":\"gpt-x\"") && december.contains("\"cost\":null"));
        // Done once.
        assert_eq!(
            backfill(&usage_dir, &pekos, &catalog, before).unwrap(),
            None
        );
    }
}
