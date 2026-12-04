//! ADR-141: a computer keeps a record of its model use.
//!
//! Every model call a peko makes is charged to its quota meter; the
//! meter hands the call to this runtime's [`UsageLog`] (through the
//! per-peko sink [`UsageLog::sink_for`] gives it), which appends one
//! line to `<PEKO_HOME>/runtime/usage/<YYYY-MM>.jsonl`, named by the
//! call's UTC month. The line holds only what the charge point had: the
//! time, the peko, the configured model, the call's `TokenUsage`, the
//! cost (`null` for a model with no price) and the run's acting-for
//! record (`null` where the call served no run). No content.
//!
//! [`report`] reads the month files back and sums them for
//! `usage_report` and `peko usage`.

pub mod backfill;
pub mod budget;
pub mod report;

use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use peko_message::TokenUsage;
use peko_quota::{UsageCall, UsageSink};
use serde::{Deserialize, Serialize};

/// The version every line carries.
pub const LINE_VERSION: u32 = 1;

/// The file in the usage folder that holds when recording began.
pub const STARTED_FILE: &str = "started";

/// One line of the record (ADR-141 D1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageLine {
    pub v: u32,
    pub at: DateTime<Utc>,
    /// The peko's local id.
    pub peko: String,
    /// The configured model (catalog entry id), else the wire model id.
    pub model: String,
    pub usage: TokenUsage,
    /// US dollars at the model's price when the call was made; `None`
    /// when the model has no price.
    pub cost: Option<f64>,
    /// The run's acting-for record as the tool ledger writes it, or
    /// `None` where the call served no run.
    pub acting_for: Option<serde_json::Value>,
}

/// This runtime's usage record: a folder of month files. One per
/// runtime, shared by every peko's sink; appends are serialized.
#[derive(Debug)]
pub struct UsageLog {
    dir: PathBuf,
    write: Mutex<()>,
    /// Visitors' spend per budget period (ADR-141 D8).
    budgets: budget::SpendBook,
    /// Where budget periods are cut: this computer's timezone.
    tz: chrono_tz::Tz,
}

impl UsageLog {
    /// The record kept in `dir` (`<PEKO_HOME>/runtime/usage`). Nothing is
    /// written until the first call.
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            write: Mutex::new(()),
            budgets: budget::SpendBook::default(),
            tz: local_timezone()
                .and_then(|tz| tz.parse().ok())
                .unwrap_or(chrono_tz::Tz::UTC),
        }
    }

    /// Cut budget periods in `tz` instead of this computer's timezone.
    #[must_use]
    pub fn with_timezone(mut self, tz: chrono_tz::Tz) -> Self {
        self.tz = tz;
        self
    }

    /// The folder the month files live in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// The sink a peko's meter hands its calls to.
    #[must_use]
    pub fn sink_for(self: &Arc<Self>, peko: &str) -> Arc<dyn UsageSink> {
        Arc::new(PekoSink {
            log: Arc::clone(self),
            peko: peko.to_string(),
        })
    }

    /// When recording began on this computer, writing now if it hadn't:
    /// the engine marks it at start, so steps in session logs before then
    /// are the ones read from them (D6) and none is counted twice.
    pub fn started_or_now(&self) -> std::io::Result<DateTime<Utc>> {
        if let Some(started) = self.started() {
            return Ok(started);
        }
        let _guard = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::fs::create_dir_all(&self.dir)?;
        let now = Utc::now();
        std::fs::write(self.dir.join(STARTED_FILE), now.to_rfc3339())?;
        Ok(now)
    }

    /// Read the session logs of `pekos` into the record once (D6).
    pub fn backfill(
        &self,
        pekos: &[backfill::PekoLogs],
        catalog: &[peko_providers::catalog::ModelConfig],
    ) -> std::io::Result<Option<usize>> {
        let before = self.started_or_now()?;
        backfill::backfill(&self.dir, pekos, catalog, before)
    }

    /// When recording began on this computer, if it has.
    #[must_use]
    pub fn started(&self) -> Option<DateTime<Utc>> {
        let text = std::fs::read_to_string(self.dir.join(STARTED_FILE)).ok()?;
        DateTime::parse_from_rfc3339(text.trim())
            .ok()
            .map(|t| t.with_timezone(&Utc))
    }

    /// Append `line` to its month's file. A failure is logged, never
    /// raised: the call it records has already been made.
    pub fn append(&self, line: &UsageLine) {
        self.budgets.add(line);
        if let Err(e) = self.try_append(line) {
            tracing::warn!(
                "usage record: couldn't write a line to {}: {e}",
                self.dir.display()
            );
        }
    }

    fn try_append(&self, line: &UsageLine) -> std::io::Result<()> {
        let mut text = serde_json::to_string(line).map_err(std::io::Error::other)?;
        text.push('\n');
        let _guard = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        std::fs::create_dir_all(&self.dir)?;
        let started = self.dir.join(STARTED_FILE);
        if !started.exists() {
            std::fs::write(&started, line.at.to_rfc3339())?;
        }
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.dir.join(month_file(line.at)))?;
        file.write_all(text.as_bytes())
    }
}

/// This machine's IANA timezone, when it is known and `chrono-tz` can
/// read it; reports default to it on the command line.
#[must_use]
pub fn local_timezone() -> Option<String> {
    iana_time_zone::get_timezone()
        .ok()
        .filter(|tz| tz.parse::<chrono_tz::Tz>().is_ok())
}

/// Today's date in the IANA timezone `tz` (UTC when absent or unknown).
#[must_use]
pub fn today_in(tz: Option<&str>) -> chrono::NaiveDate {
    match tz.and_then(|t| t.parse::<chrono_tz::Tz>().ok()) {
        Some(zone) => Utc::now().with_timezone(&zone).date_naive(),
        None => Utc::now().date_naive(),
    }
}

/// The month file a call at `at` belongs to: `YYYY-MM.jsonl`, UTC.
#[must_use]
pub fn month_file(at: DateTime<Utc>) -> String {
    format!("{}.jsonl", at.format("%Y-%m"))
}

/// One peko's view of the runtime's log.
struct PekoSink {
    log: Arc<UsageLog>,
    peko: String,
}

impl UsageSink for PekoSink {
    fn record(&self, call: UsageCall<'_>) {
        self.log.append(&UsageLine {
            v: LINE_VERSION,
            at: Utc::now(),
            peko: self.peko.clone(),
            model: call.model.to_string(),
            usage: *call.usage,
            cost: call.cost_usd,
            acting_for: call.acting_for.cloned(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_call_is_one_line_in_its_month_and_marks_the_start() {
        let dir = tempfile::tempdir().unwrap();
        let log = Arc::new(UsageLog::new(dir.path().join("usage")));
        assert!(log.started().is_none());
        let sink = log.sink_for("peko-1");
        let usage = TokenUsage {
            input: 100,
            output: 7,
            total: 107,
            cache_read_input_tokens: Some(60),
            ..Default::default()
        };
        let record = serde_json::json!({ "actor": "user:hub:x", "trust": "untrusted" });
        sink.record(UsageCall {
            model: "haiku",
            usage: &usage,
            cost_usd: Some(0.01),
            acting_for: Some(&record),
        });
        sink.record(UsageCall {
            model: "local",
            usage: &usage,
            cost_usd: None,
            acting_for: None,
        });
        let started = log.started().expect("recording began");
        let text = std::fs::read_to_string(log.dir().join(month_file(started))).unwrap();
        let lines: Vec<UsageLine> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].peko, "peko-1");
        assert_eq!(lines[0].model, "haiku");
        assert_eq!(lines[0].usage, usage);
        assert_eq!(lines[0].cost, Some(0.01));
        assert_eq!(lines[0].acting_for.as_ref(), Some(&record));
        // No price is not free, and no run is not the owner.
        assert!(text.lines().nth(1).unwrap().contains("\"cost\":null"));
        assert!(text.lines().nth(1).unwrap().contains("\"acting_for\":null"));
    }
}
