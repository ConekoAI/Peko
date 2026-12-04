//! Summing the usage record for `usage_report` / `peko usage` (ADR-141 D3).
//!
//! A report reads the month files its range touches, line by line, and
//! adds each line to its group. Every grouping reads a field the line
//! already has, or an attribute of it looked up now (a peko's or a
//! model's name, a model's provider).

use std::collections::{BTreeMap, HashMap};
use std::io::BufRead as _;
use std::path::Path;

use chrono::{DateTime, Datelike, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};

use super::{month_file, UsageLine};

/// What a report can group by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Grouping {
    /// The call's day, in the report's timezone.
    Day,
    /// The configured model.
    Model,
    /// The provider of the model's catalog entry.
    Provider,
    /// The peko.
    Peko,
    /// `owner`, `person`, `peko` or `group`, from the acting-for record.
    Who,
    /// The address the run acted for.
    Actor,
    /// The conversation's channel, `internal` for the peko's own work.
    Conversation,
    /// How the run's chain started: `ingress`, `cron`, `wake`, ….
    Origin,
}

impl Grouping {
    /// Every grouping, by the name requests use.
    pub const ALL: [(&'static str, Self); 8] = [
        ("day", Self::Day),
        ("model", Self::Model),
        ("provider", Self::Provider),
        ("peko", Self::Peko),
        ("who", Self::Who),
        ("actor", Self::Actor),
        ("conversation", Self::Conversation),
        ("origin", Self::Origin),
    ];

    /// The grouping named `name`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|(n, _)| *n == name).map(|(_, g)| *g)
    }

    /// The name requests use for it.
    #[must_use]
    pub fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(_, g)| *g == self)
            .map_or("", |(n, _)| n)
    }
}

/// A report's question.
#[derive(Debug, Clone)]
pub struct Query {
    /// First day, in `tz`, inclusive.
    pub from: NaiveDate,
    /// Last day, in `tz`, inclusive.
    pub to: NaiveDate,
    pub tz: Tz,
    /// One or two groupings; none gives only the total.
    pub by: Vec<Grouping>,
    /// Only this peko's calls (local id).
    pub peko: Option<String>,
    /// Only this model's calls.
    pub model: Option<String>,
}

impl Query {
    /// Read a request's fields: dates as `YYYY-MM-DD`, `tz` as an IANA
    /// name (UTC when absent), `by` as grouping names (at most two).
    pub fn parse(
        from: &str,
        to: &str,
        tz: Option<&str>,
        by: &[String],
        peko: Option<String>,
        model: Option<String>,
    ) -> Result<Self, String> {
        let date = |s: &str| {
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map_err(|_| format!("'{s}' is not a date (YYYY-MM-DD)"))
        };
        let from = date(from)?;
        let to = date(to)?;
        if to < from {
            return Err(format!("the range ends ({to}) before it starts ({from})"));
        }
        let tz = match tz {
            None | Some("") => Tz::UTC,
            Some(name) => name.parse::<Tz>().map_err(|_| {
                format!("'{name}' is not a timezone (an IANA name, like Asia/Tokyo)")
            })?,
        };
        if by.len() > 2 {
            return Err("group by at most two things".into());
        }
        let mut groupings = Vec::new();
        for name in by {
            let g = Grouping::parse(name).ok_or_else(|| {
                let names: Vec<_> = Grouping::ALL.iter().map(|(n, _)| *n).collect();
                format!("can't group by '{name}' (one of: {})", names.join(", "))
            })?;
            if !groupings.contains(&g) {
                groupings.push(g);
            }
        }
        Ok(Self {
            from,
            to,
            tz,
            by: groupings,
            peko,
            model,
        })
    }

    /// The range as UTC instants: `[start, end)`.
    fn bounds(&self) -> (DateTime<Utc>, DateTime<Utc>) {
        let start_of = |d: NaiveDate| {
            let midnight = d.and_hms_opt(0, 0, 0).expect("midnight");
            self.tz
                .from_local_datetime(&midnight)
                .earliest()
                .unwrap_or_else(|| self.tz.from_utc_datetime(&midnight))
                .with_timezone(&Utc)
        };
        let next = self.to.succ_opt().unwrap_or(self.to);
        (start_of(self.from), start_of(next))
    }
}

/// Names looked up when a report is made (ADR-141 D1: the line holds
/// ids, not names).
#[derive(Debug, Clone, Default)]
pub struct Names {
    /// Peko local id → name.
    pub pekos: HashMap<String, String>,
    /// Configured model id → (display name, provider name).
    pub models: HashMap<String, (String, Option<String>)>,
}

/// One group's sums, or the total (no keys).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UsageRow {
    /// The group's key for each grouping asked for, by grouping name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub keys: BTreeMap<String, String>,
    /// A name to show for a key, where there is one (a peko's or a
    /// model's name, a person's display name).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub labels: BTreeMap<String, String>,
    pub calls: u64,
    /// Every input token, cache reads included.
    pub input: u64,
    /// The input tokens read from the provider's cache.
    pub cached: u64,
    pub output: u64,
    /// Estimated US dollars, from the calls that had a price.
    pub cost_usd: f64,
    /// Calls on models without a price: their tokens count, their cost
    /// can't.
    pub unpriced_calls: u64,
}

impl UsageRow {
    fn add(&mut self, line: &UsageLine) {
        self.calls += 1;
        self.input += line.usage.input;
        self.cached += line.usage.cache_read_input_tokens.unwrap_or(0);
        self.output += line.usage.output;
        match line.cost {
            Some(cost) => self.cost_usd += cost,
            None => self.unpriced_calls += 1,
        }
    }
}

/// A report's answer.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub rows: Vec<UsageRow>,
    pub total: UsageRow,
    /// When the range starts before recording did: lines before then
    /// were read from conversation logs (ADR-141 D6), or there are none.
    pub estimated_before: Option<DateTime<Utc>>,
}

/// Sum the record in `dir` for `query`.
pub fn report(dir: &Path, query: &Query, names: &Names, started: Option<DateTime<Utc>>) -> Report {
    let (start, end) = query.bounds();
    let mut groups: BTreeMap<Vec<String>, UsageRow> = BTreeMap::new();
    let mut total = UsageRow::default();
    // A person's or peko's name, from the latest record that gave one.
    let mut actor_names: HashMap<String, (DateTime<Utc>, String)> = HashMap::new();
    for line in lines_between(dir, start, end) {
        if query.peko.as_ref().is_some_and(|p| *p != line.peko)
            || query.model.as_ref().is_some_and(|m| *m != line.model)
        {
            continue;
        }
        if let Some((actor, Some(name))) = line.acting_for.as_ref().map(|r| {
            (
                str_at(r, "actor").unwrap_or_default(),
                str_at(r, "name").map(str::to_string),
            )
        }) {
            let newer = actor_names
                .get(actor)
                .is_none_or(|(seen, _)| *seen <= line.at);
            if newer && !actor.is_empty() {
                actor_names.insert(actor.to_string(), (line.at, name));
            }
        }
        total.add(&line);
        let key: Vec<String> = query
            .by
            .iter()
            .map(|g| key_of(*g, &line, query.tz, names))
            .collect();
        groups.entry(key).or_default().add(&line);
    }
    let mut rows: Vec<UsageRow> = if query.by.is_empty() {
        Vec::new()
    } else {
        groups
            .into_iter()
            .map(|(key, mut row)| {
                for (g, k) in query.by.iter().zip(key) {
                    if let Some(label) = label_of(*g, &k, names, &actor_names) {
                        row.labels.insert(g.name().to_string(), label);
                    }
                    row.keys.insert(g.name().to_string(), k);
                }
                row
            })
            .collect()
    };
    rows.sort_by(|a, b| {
        b.cost_usd
            .total_cmp(&a.cost_usd)
            .then_with(|| (b.input + b.output).cmp(&(a.input + a.output)))
            .then_with(|| a.keys.cmp(&b.keys))
    });
    Report {
        rows,
        total,
        estimated_before: started.filter(|s| start < *s),
    }
}

/// The lines whose `at` falls in `[start, end)`, from the month files
/// that range touches. A line that doesn't parse is skipped.
pub(crate) fn lines_between(
    dir: &Path,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> impl Iterator<Item = UsageLine> {
    let mut files = Vec::new();
    let mut month = Utc
        .with_ymd_and_hms(start.year(), start.month(), 1, 0, 0, 0)
        .single()
        .expect("first of a month");
    while month < end {
        files.push(dir.join(month_file(month)));
        month = if month.month() == 12 {
            Utc.with_ymd_and_hms(month.year() + 1, 1, 1, 0, 0, 0)
        } else {
            Utc.with_ymd_and_hms(month.year(), month.month() + 1, 1, 0, 0, 0)
        }
        .single()
        .expect("first of a month");
    }
    files
        .into_iter()
        // Each month's live file, then what was read from session logs
        // for the time before recording began (D6).
        .flat_map(|live| {
            let name = live
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            let month = name.trim_end_matches(".jsonl").to_string();
            let read = live.with_file_name(super::backfill::sessions_file(&month));
            [live, read]
        })
        .filter_map(|path| std::fs::File::open(path).ok())
        .flat_map(|file| std::io::BufReader::new(file).lines().map_while(Result::ok))
        .filter_map(|text| serde_json::from_str::<UsageLine>(&text).ok())
        .filter(move |line| start <= line.at && line.at < end)
}

fn str_at<'a>(value: &'a serde_json::Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(serde_json::Value::as_str)
}

/// The key `line` has under `grouping`.
fn key_of(grouping: Grouping, line: &UsageLine, tz: Tz, names: &Names) -> String {
    let record = line.acting_for.as_ref();
    match grouping {
        Grouping::Day => line.at.with_timezone(&tz).format("%Y-%m-%d").to_string(),
        Grouping::Model => line.model.clone(),
        Grouping::Provider => names
            .models
            .get(&line.model)
            .and_then(|(_, provider)| provider.clone())
            .unwrap_or_else(|| "unknown".into()),
        Grouping::Peko => line.peko.clone(),
        Grouping::Who => who(record).into(),
        Grouping::Actor => record
            .and_then(|r| str_at(r, "actor"))
            .unwrap_or("none")
            .to_string(),
        Grouping::Conversation => match record.and_then(|r| r.get("compartment")) {
            None => "none".into(),
            Some(c) => match str_at(c, "kind") {
                Some("conversation") => str_at(c, "channel").unwrap_or("none").to_string(),
                Some(kind) => kind.to_string(),
                None => "none".into(),
            },
        },
        Grouping::Origin => record
            .and_then(|r| r.get("origin"))
            .and_then(|o| str_at(o, "kind"))
            .unwrap_or("none")
            .to_string(),
    }
}

/// `owner` for the owner's own runs and for calls that served no run
/// (the peko's own upkeep); else what kind of actor the run acted for.
fn who(record: Option<&serde_json::Value>) -> &'static str {
    let Some(record) = record else {
        return "owner";
    };
    if str_at(record, "trust") == Some("owner") {
        return "owner";
    }
    match str_at(record, "actor").and_then(|a| a.split(':').next()) {
        Some("user" | "visitor" | "public") => "person",
        Some("principal") => "peko",
        _ => "group",
    }
}

fn label_of(
    grouping: Grouping,
    key: &str,
    names: &Names,
    actors: &HashMap<String, (DateTime<Utc>, String)>,
) -> Option<String> {
    match grouping {
        Grouping::Peko => names.pekos.get(key).cloned(),
        Grouping::Model => names.models.get(key).map(|(name, _)| name.clone()),
        Grouping::Actor => actors.get(key).map(|(_, name)| name.clone()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{UsageLog, LINE_VERSION};
    use peko_message::TokenUsage;

    fn line(
        at: &str,
        peko: &str,
        model: &str,
        cost: Option<f64>,
        record: Option<serde_json::Value>,
    ) -> UsageLine {
        UsageLine {
            v: LINE_VERSION,
            at: DateTime::parse_from_rfc3339(at)
                .unwrap()
                .with_timezone(&Utc),
            peko: peko.into(),
            model: model.into(),
            usage: TokenUsage {
                input: 100,
                output: 10,
                total: 110,
                cache_read_input_tokens: Some(40),
                ..Default::default()
            },
            cost,
            acting_for: record,
        }
    }

    fn visitor() -> serde_json::Value {
        serde_json::json!({
            "actor": "user:hub:maya", "name": "Maya", "trust": "untrusted",
            "compartment": { "kind": "conversation", "channel": "chan_1" },
            "origin": { "kind": "ingress", "channel": "chan_1" },
        })
    }

    fn owner() -> serde_json::Value {
        serde_json::json!({
            "actor": "user:local:me", "trust": "owner",
            "compartment": { "kind": "internal" },
            "origin": { "kind": "cron", "job_id": "memory" },
        })
    }

    fn query(by: &[&str], tz: &str) -> Query {
        let by: Vec<String> = by.iter().map(|s| (*s).to_string()).collect();
        Query::parse("2026-12-01", "2026-12-04", Some(tz), &by, None, None).unwrap()
    }

    fn write(lines: &[UsageLine]) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let log = UsageLog::new(dir.path().to_path_buf());
        for l in lines {
            log.append(l);
        }
        dir
    }

    #[test]
    fn days_are_cut_in_the_viewers_timezone() {
        // 23:30 UTC on Dec 1 is Dec 2 in Tokyo.
        let dir = write(&[line("2026-12-01T23:30:00Z", "p1", "haiku", Some(0.5), None)]);
        let utc = report(dir.path(), &query(&["day"], "UTC"), &Names::default(), None);
        let tokyo = report(
            dir.path(),
            &query(&["day"], "Asia/Tokyo"),
            &Names::default(),
            None,
        );
        assert_eq!(utc.rows[0].keys["day"], "2026-12-01");
        assert_eq!(tokyo.rows[0].keys["day"], "2026-12-02");
    }

    #[test]
    fn who_splits_owner_and_upkeep_from_visitors_and_unpriced_is_counted_apart() {
        let dir = write(&[
            line(
                "2026-12-02T10:00:00Z",
                "p1",
                "haiku",
                Some(1.0),
                Some(visitor()),
            ),
            line(
                "2026-12-02T11:00:00Z",
                "p1",
                "haiku",
                Some(0.25),
                Some(owner()),
            ),
            line("2026-12-02T12:00:00Z", "p1", "local", None, None),
        ]);
        let r = report(dir.path(), &query(&["who"], "UTC"), &Names::default(), None);
        let by: HashMap<_, _> = r
            .rows
            .iter()
            .map(|row| (row.keys["who"].clone(), row.clone()))
            .collect();
        assert!((by["person"].cost_usd - 1.0).abs() < 1e-9);
        assert_eq!(by["owner"].calls, 2);
        assert!((by["owner"].cost_usd - 0.25).abs() < 1e-9);
        assert_eq!(by["owner"].unpriced_calls, 1);
        assert_eq!(r.total.calls, 3);
        assert_eq!(r.total.cached, 120);
        // Sorted by cost.
        assert_eq!(r.rows[0].keys["who"], "person");
    }

    #[test]
    fn two_groupings_names_and_filters() {
        let dir = write(&[
            line(
                "2026-12-02T10:00:00Z",
                "p1",
                "haiku",
                Some(1.0),
                Some(visitor()),
            ),
            line(
                "2026-12-03T10:00:00Z",
                "p2",
                "opus",
                Some(3.0),
                Some(visitor()),
            ),
            line("2026-11-30T10:00:00Z", "p1", "haiku", Some(9.0), None),
        ]);
        let names = Names {
            pekos: HashMap::from([("p1".into(), "ada".into())]),
            models: HashMap::from([(
                "haiku".into(),
                ("Claude Haiku".into(), Some("Anthropic".into())),
            )]),
        };
        let r = report(dir.path(), &query(&["peko", "model"], "UTC"), &names, None);
        assert_eq!(r.total.calls, 2, "November is outside the range");
        let ada = r.rows.iter().find(|row| row.keys["peko"] == "p1").unwrap();
        assert_eq!(ada.labels["peko"], "ada");
        assert_eq!(ada.labels["model"], "Claude Haiku");
        let actors = report(
            dir.path(),
            &query(&["actor", "provider"], "UTC"),
            &names,
            None,
        );
        let maya = &actors
            .rows
            .iter()
            .find(|row| row.keys["provider"] == "Anthropic")
            .unwrap();
        assert_eq!(maya.labels["actor"], "Maya");
        let only_p2 = Query {
            peko: Some("p2".into()),
            ..query(&[], "UTC")
        };
        let r = report(dir.path(), &only_p2, &names, None);
        assert_eq!((r.total.calls, r.rows.len()), (1, 0));
    }

    #[test]
    fn lines_read_from_session_logs_count_too() {
        let dir = write(&[line("2026-12-03T10:00:00Z", "p1", "haiku", Some(1.0), None)]);
        let earlier = serde_json::to_string(&line(
            "2026-12-01T10:00:00Z",
            "p1",
            "haiku",
            Some(2.0),
            None,
        ))
        .unwrap();
        std::fs::write(
            dir.path()
                .join(crate::usage::backfill::sessions_file("2026-12")),
            format!("{earlier}\n"),
        )
        .unwrap();
        let r = report(dir.path(), &query(&["day"], "UTC"), &Names::default(), None);
        assert_eq!(r.total.calls, 2);
        assert!((r.total.cost_usd - 3.0).abs() < 1e-9);
    }

    #[test]
    fn a_range_before_recording_began_says_so() {
        let dir = write(&[]);
        let started = DateTime::parse_from_rfc3339("2026-12-03T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let r = report(
            dir.path(),
            &query(&[], "UTC"),
            &Names::default(),
            Some(started),
        );
        assert_eq!(r.estimated_before, Some(started));
    }

    #[test]
    fn bad_questions_are_refused_plainly() {
        let none: Vec<String> = Vec::new();
        assert!(Query::parse("2026-12-04", "2026-12-01", None, &none, None, None).is_err());
        assert!(Query::parse("12/01", "2026-12-01", None, &none, None, None).is_err());
        assert!(Query::parse(
            "2026-12-01",
            "2026-12-01",
            Some("Mars/Base"),
            &none,
            None,
            None
        )
        .is_err());
        let three: Vec<String> = ["day", "model", "peko"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        assert!(Query::parse("2026-12-01", "2026-12-01", None, &three, None, None).is_err());
        let wrong = vec!["colour".to_string()];
        assert!(Query::parse("2026-12-01", "2026-12-01", None, &wrong, None, None).is_err());
    }
}
