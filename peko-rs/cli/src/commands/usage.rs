//! `peko usage`: what this computer's pekos spent on models (ADR-141 D5).
//!
//! Asks the engine for `usage_report` and prints it as a table: one row
//! per group, then the total. Days are cut in this machine's timezone
//! unless `--tz` names another.

use crate::commands::GlobalPaths;
use anyhow::{anyhow, Result};
use chrono::{Datelike, Duration, NaiveDate};
use clap::Args;
use peko_core::ipc::{DaemonClient, ResponsePacket};
use peko_core::usage::report::UsageRow;

/// `peko usage [--by …] [--since 30d | --month 2026-11 | --from … --to …]`
#[derive(Args)]
pub struct UsageArgs {
    /// Group by: day, model, provider, peko, who, actor, conversation or
    /// origin (up to two, e.g. `--by day --by model`)
    #[arg(long, value_name = "GROUPING")]
    pub by: Vec<String>,
    /// The last N days, today included (e.g. 7d, 30d)
    #[arg(long, conflicts_with_all = ["month", "from", "to"])]
    pub since: Option<String>,
    /// One calendar month (YYYY-MM)
    #[arg(long, conflicts_with_all = ["from", "to"])]
    pub month: Option<String>,
    /// First day (YYYY-MM-DD)
    #[arg(long, requires = "to")]
    pub from: Option<String>,
    /// Last day (YYYY-MM-DD)
    #[arg(long, requires = "from")]
    pub to: Option<String>,
    /// Only this peko (name or id)
    #[arg(long)]
    pub peko: Option<String>,
    /// Only this model (its id in Settings → Models)
    #[arg(long)]
    pub model: Option<String>,
    /// Cut days in this timezone (IANA name; default: this machine's)
    #[arg(long)]
    pub tz: Option<String>,
}

/// Handle `peko usage`.
pub async fn handle_usage(args: UsageArgs, _paths: &GlobalPaths, json: bool) -> Result<()> {
    let tz = args.tz.clone().or_else(peko_core::usage::local_timezone);
    let today = peko_core::usage::today_in(tz.as_deref());
    let (from, to) = range(&args, today)?;
    let client = DaemonClient::connect()
        .await
        .map_err(|_| anyhow!("Peko is not running. Start it with `peko engine start`."))?;
    let answer = client
        .usage_report(
            from.to_string(),
            to.to_string(),
            tz.clone(),
            args.by.clone(),
            args.peko.clone(),
            args.model.clone(),
        )
        .await?;
    match answer {
        ResponsePacket::UsageReportResult {
            rows,
            total,
            estimated_before,
            ..
        } => {
            if json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "from": from.to_string(),
                        "to": to.to_string(),
                        "tz": tz,
                        "by": args.by,
                        "rows": rows,
                        "total": total,
                        "estimated_before": estimated_before,
                    }))?
                );
                return Ok(());
            }
            print!("{}", render(&args.by, &rows, &total, from, to));
            if let Some(started) = estimated_before {
                println!(
                    "Before {}, figures were read from conversation logs: policy checks and memory upkeep are missing, and cost uses today's prices.",
                    started.format("%Y-%m-%d %H:%M UTC")
                );
            }
            Ok(())
        }
        ResponsePacket::Error { message, .. } => Err(anyhow!("{message}")),
        other => Err(peko_core::ipc::unexpected_response(&other)),
    }
}

/// The days the flags ask for; the last 30 days by default.
fn range(args: &UsageArgs, today: NaiveDate) -> Result<(NaiveDate, NaiveDate)> {
    if let (Some(from), Some(to)) = (&args.from, &args.to) {
        let day = |s: &str| {
            NaiveDate::parse_from_str(s, "%Y-%m-%d")
                .map_err(|_| anyhow!("'{s}' is not a date (YYYY-MM-DD)"))
        };
        return Ok((day(from)?, day(to)?));
    }
    if let Some(month) = &args.month {
        let first = NaiveDate::parse_from_str(&format!("{month}-01"), "%Y-%m-%d")
            .map_err(|_| anyhow!("'{month}' is not a month (YYYY-MM)"))?;
        let next = if first.month() == 12 {
            NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
        } else {
            NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
        }
        .ok_or_else(|| anyhow!("'{month}' is out of range"))?;
        return Ok((first, next - Duration::days(1)));
    }
    let days = match &args.since {
        None => 30,
        Some(text) => text
            .trim_end_matches('d')
            .parse::<i64>()
            .ok()
            .filter(|n| *n >= 1)
            .ok_or_else(|| anyhow!("'{text}' is not a number of days (e.g. 7d)"))?,
    };
    Ok((today - Duration::days(days - 1), today))
}

/// The table: a column per grouping, then calls, tokens and spend.
fn render(
    by: &[String],
    rows: &[UsageRow],
    total: &UsageRow,
    from: NaiveDate,
    to: NaiveDate,
) -> String {
    let mut out = format!("Model use {from} to {to} (spend is an estimate)\n\n");
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut header: Vec<String> = by.iter().map(|g| g.to_uppercase()).collect();
    header.extend(["CALLS", "IN", "CACHED", "OUT", "SPEND"].map(String::from));
    table.push(header);
    let cells = |row: &UsageRow| {
        vec![
            row.calls.to_string(),
            tokens(row.input),
            tokens(row.cached),
            tokens(row.output),
            spend(row),
        ]
    };
    for row in rows {
        let mut line: Vec<String> = by
            .iter()
            .map(|g| {
                let key = row.keys.get(g).cloned().unwrap_or_default();
                match row.labels.get(g) {
                    Some(label) if *label != key => format!("{label} ({key})"),
                    _ => key,
                }
            })
            .collect();
        line.extend(cells(row));
        table.push(line);
    }
    let mut last: Vec<String> = by.iter().map(|_| String::new()).collect();
    if let Some(first) = last.first_mut() {
        *first = "Total".into();
    }
    if by.is_empty() {
        table.push(cells(total));
    } else {
        last.extend(cells(total));
        table.push(last);
    }
    let widths: Vec<usize> = (0..table[0].len())
        .map(|i| {
            table
                .iter()
                .map(|r| r[i].chars().count())
                .max()
                .unwrap_or(0)
        })
        .collect();
    for (n, row) in table.iter().enumerate() {
        let text: Vec<String> = row
            .iter()
            .enumerate()
            .map(|(i, cell)| {
                if i < by.len() {
                    format!("{cell:<w$}", w = widths[i])
                } else {
                    format!("{cell:>w$}", w = widths[i])
                }
            })
            .collect();
        out.push_str(text.join("  ").trim_end());
        out.push('\n');
        if n == 0 || n == table.len() - 2 && !by.is_empty() {
            let rule: Vec<String> = widths.iter().map(|w| "-".repeat(*w)).collect();
            out.push_str(&rule.join("  "));
            out.push('\n');
        }
    }
    if total.unpriced_calls > 0 {
        out.push_str(&format!(
            "\n{} calls on models without a price aren't counted in spend.\n",
            total.unpriced_calls
        ));
    }
    out
}

fn tokens(n: u64) -> String {
    match n {
        n if n >= 1_000_000 => format!("{:.1}M", n as f64 / 1e6),
        n if n >= 1_000 => format!("{:.1}K", n as f64 / 1e3),
        n => n.to_string(),
    }
}

fn spend(row: &UsageRow) -> String {
    if row.calls > 0 && row.calls == row.unpriced_calls {
        return "-".into();
    }
    format!("${:.2}", row.cost_usd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args() -> UsageArgs {
        UsageArgs {
            by: Vec::new(),
            since: None,
            month: None,
            from: None,
            to: None,
            peko: None,
            model: None,
            tz: None,
        }
    }

    #[test]
    fn ranges() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 4).unwrap();
        let d = |m, d| NaiveDate::from_ymd_opt(2026, m, d).unwrap();
        assert_eq!(range(&args(), today).unwrap(), (d(11, 5), d(12, 4)));
        let week = UsageArgs {
            since: Some("7d".into()),
            ..args()
        };
        assert_eq!(range(&week, today).unwrap(), (d(11, 28), d(12, 4)));
        let november = UsageArgs {
            month: Some("2026-11".into()),
            ..args()
        };
        assert_eq!(range(&november, today).unwrap(), (d(11, 1), d(11, 30)));
        let december = UsageArgs {
            month: Some("2026-12".into()),
            ..args()
        };
        assert_eq!(range(&december, today).unwrap().1, d(12, 31));
        assert!(range(
            &UsageArgs {
                since: Some("0d".into()),
                ..args()
            },
            today
        )
        .is_err());
    }

    #[test]
    fn a_table_with_labels_a_total_and_unpriced_calls() {
        let row = |model: &str, label: Option<&str>, cost, unpriced| {
            let mut r = UsageRow {
                calls: 2,
                input: 12_500,
                cached: 10_000,
                output: 900,
                cost_usd: cost,
                unpriced_calls: unpriced,
                ..Default::default()
            };
            r.keys.insert("model".into(), model.into());
            if let Some(label) = label {
                r.labels.insert("model".into(), label.into());
            }
            r
        };
        let rows = vec![
            row("haiku", Some("Claude Haiku"), 0.5, 0),
            row("local", None, 0.0, 2),
        ];
        let total = UsageRow {
            calls: 4,
            input: 25_000,
            cached: 20_000,
            output: 1_800,
            cost_usd: 0.5,
            unpriced_calls: 2,
            ..Default::default()
        };
        let day = NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let text = render(&["model".into()], &rows, &total, day, day);
        assert!(text.contains("Claude Haiku (haiku)"), "{text}");
        assert!(text.contains("$0.50"), "{text}");
        assert!(text.contains("12.5K"), "{text}");
        assert!(
            text.lines()
                .any(|l| l.starts_with("local") && l.trim_end().ends_with('-')),
            "{text}"
        );
        assert!(text.contains("Total"), "{text}");
        assert!(text.contains("2 calls on models without a price"), "{text}");
    }
}
