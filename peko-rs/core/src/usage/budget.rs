//! ADR-141 D8: what a visitor may spend through a peko.
//!
//! A column of the peko's access matrix may carry a `budget`
//! (`1.50/day`). A run acting for someone other than the owner asks
//! [`VisitorBudgetGate`] before each model call; when that actor's spend
//! in the current period has reached the budget (plus whatever the owner
//! allowed on top), the call is refused with [`BudgetSpent`] and the run
//! parks until the period starts again.
//!
//! Spend comes from the usage record: the first check in a period sums
//! the record's lines for that peko and actor, and every line written
//! after adds to it. Nothing else is stored. Periods start at midnight,
//! on Monday or on the 1st, in this computer's timezone.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Datelike, Duration, NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use peko_quota::{BudgetSpent, UsageGate};

use super::UsageLine;
use crate::security::matrix::{Budget, BudgetPeriod};

/// One actor's spend through one peko in one period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spent {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Estimated US dollars spent so far in the period.
    pub usd: f64,
    /// What the owner allowed on top of the budget this period.
    pub extra_usd: f64,
}

/// What the owner allowed an actor on top of their budget in one period
/// (ADR-141 D8), kept in `<usage>/allowances.json` until the period ends.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct Allowance {
    peko: String,
    actor: String,
    per: BudgetPeriod,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    extra_usd: f64,
}

/// The file the owner's allowances are kept in.
pub const ALLOWANCES_FILE: &str = "allowances.json";

fn load_allowances(dir: &std::path::Path) -> Vec<Allowance> {
    std::fs::read(dir.join(ALLOWANCES_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn save_allowances(dir: &std::path::Path, allowances: &[Allowance]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(ALLOWANCES_FILE);
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(allowances).map_err(std::io::Error::other)?,
    )?;
    std::fs::rename(&tmp, &path)
}

/// Every actor's spend the gates have asked about, by (peko, actor,
/// period kind).
#[derive(Debug, Default)]
pub struct SpendBook {
    entries: Mutex<HashMap<(String, String, BudgetPeriod), Spent>>,
}

impl SpendBook {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String, BudgetPeriod), Spent>> {
        self.entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A line was written: it adds to the periods it falls in.
    pub(super) fn add(&self, line: &UsageLine) {
        let Some(actor) = visitor_actor(line) else {
            return;
        };
        let cost = line.cost.unwrap_or(0.0);
        for ((peko, who, _), spent) in self.lock().iter_mut() {
            if *peko == line.peko && who == actor && spent.start <= line.at && line.at < spent.end {
                spent.usd += cost;
            }
        }
    }
}

/// The actor a line was spent for, when it is not the owner's.
fn visitor_actor(line: &UsageLine) -> Option<&str> {
    let record = line.acting_for.as_ref()?;
    if record.get("trust").and_then(serde_json::Value::as_str) == Some("owner") {
        return None;
    }
    record.get("actor").and_then(serde_json::Value::as_str)
}

/// The period of `per` that `now` falls in, in `tz`: `[start, end)`.
#[must_use]
pub fn period(per: BudgetPeriod, now: DateTime<Utc>, tz: Tz) -> (DateTime<Utc>, DateTime<Utc>) {
    let today = now.with_timezone(&tz).date_naive();
    let (first, next): (NaiveDate, NaiveDate) = match per {
        BudgetPeriod::Day => (today, today + Duration::days(1)),
        BudgetPeriod::Week => {
            let monday = today - Duration::days(i64::from(today.weekday().num_days_from_monday()));
            (monday, monday + Duration::days(7))
        }
        BudgetPeriod::Month => {
            let first = today.with_day(1).expect("the 1st");
            let next = if first.month() == 12 {
                NaiveDate::from_ymd_opt(first.year() + 1, 1, 1)
            } else {
                NaiveDate::from_ymd_opt(first.year(), first.month() + 1, 1)
            }
            .expect("a 1st");
            (first, next)
        }
    };
    let at = |d: NaiveDate| {
        let midnight = d.and_hms_opt(0, 0, 0).expect("midnight");
        tz.from_local_datetime(&midnight)
            .earliest()
            .unwrap_or_else(|| tz.from_utc_datetime(&midnight))
            .with_timezone(&Utc)
    };
    (at(first), at(next))
}

impl super::UsageLog {
    /// `actor`'s spend through `peko` in the `per` period `now` falls in.
    pub fn spent(&self, peko: &str, actor: &str, per: BudgetPeriod, now: DateTime<Utc>) -> Spent {
        let key = (peko.to_string(), actor.to_string(), per);
        if let Some(spent) = self.budgets.lock().get(&key).copied() {
            if spent.start <= now && now < spent.end {
                return spent;
            }
        }
        let (start, end) = period(per, now, self.tz);
        let usd = super::report::lines_between(&self.dir, start, end)
            .filter(|line| line.peko == peko && visitor_actor(line) == Some(actor))
            .map(|line| line.cost.unwrap_or(0.0))
            .sum();
        let extra_usd = load_allowances(&self.dir)
            .iter()
            .find(|a| a.peko == peko && a.actor == actor && a.per == per && a.start == start)
            .map_or(0.0, |a| a.extra_usd);
        let spent = Spent {
            start,
            end,
            usd,
            extra_usd,
        };
        self.budgets.lock().insert(key, spent);
        spent
    }

    /// The owner let `actor` spend through `peko` as much as `budget`
    /// again, from what they have spent so far: a call that crossed the
    /// budget may have gone well past it.
    pub fn allow_more(&self, peko: &str, actor: &str, budget: Budget, now: DateTime<Utc>) {
        let _ = self.spent(peko, actor, budget.per, now);
        let granted = {
            let mut book = self.budgets.lock();
            let Some(spent) = book.get_mut(&(peko.to_string(), actor.to_string(), budget.per))
            else {
                return;
            };
            // The limit becomes what they spent plus the budget.
            spent.extra_usd = spent.extra_usd.max(spent.usd);
            *spent
        };
        // Kept on disk, so a restart doesn't take the owner's yes back.
        let _guard = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut allowances: Vec<Allowance> = load_allowances(&self.dir)
            .into_iter()
            .filter(|a| a.end > now)
            .filter(|a| !(a.peko == peko && a.actor == actor && a.per == budget.per))
            .collect();
        allowances.push(Allowance {
            peko: peko.to_string(),
            actor: actor.to_string(),
            per: budget.per,
            start: granted.start,
            end: granted.end,
            extra_usd: granted.extra_usd,
        });
        if let Err(e) = save_allowances(&self.dir, &allowances) {
            tracing::warn!("visitor budget: the owner's allowance wasn't saved: {e}");
        }
    }

    /// Whether `actor` may still spend through `peko` under `budget`:
    /// `Err` with when the period starts again when not.
    pub fn check_budget(
        &self,
        peko: &str,
        actor: &str,
        budget: Budget,
        now: DateTime<Utc>,
    ) -> Result<Spent, BudgetSpent> {
        let spent = self.spent(peko, actor, budget.per, now);
        if spent.usd < budget.usd() + spent.extra_usd {
            return Ok(spent);
        }
        Err(BudgetSpent {
            actor: actor.to_string(),
            usd: budget.usd(),
            per: format!("a {}", budget.per.as_str()),
            resets_at: spent.end,
        })
    }
}

/// What a visitor is told, once, when their conversation's budget is
/// spent: in their conversation, as the peko, with no amounts.
#[must_use]
pub fn visitor_notice(until: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let hours = (until - now).num_minutes().max(0) as f64 / 60.0;
    let when = if hours < 1.0 {
        "in under an hour".to_string()
    } else if hours < 36.0 {
        format!("in about {} hours", hours.round().max(1.0) as i64)
    } else {
        format!("in about {} days", (hours / 24.0).round().max(1.0) as i64)
    };
    format!(
        "I've used what I can spend on our conversation for now, so I'll answer again {when}. \
         Anything you send meanwhile is kept, and I'll reply to it then."
    )
}

/// Asked before each model call of a run acting for someone other than
/// the owner: the budget the peko's access matrix gives them, against
/// what they spent this period.
pub struct VisitorBudgetGate {
    pub log: Arc<super::UsageLog>,
    /// The peko's workspace, where `ACCESS.toml` is.
    pub workspace: PathBuf,
    /// The peko's local id, as the record names it.
    pub peko: String,
    pub actor: String,
    pub conversation: Option<String>,
    pub port: Option<Arc<dyn peko_channel::ChannelPort>>,
}

impl VisitorBudgetGate {
    /// The gate for a run acting for `stamp`, when it is not the owner's.
    #[must_use]
    pub fn for_stamp(
        log: Arc<super::UsageLog>,
        workspace: PathBuf,
        peko: &str,
        stamp: &peko_tools_core::ActingFor,
        port: Option<Arc<dyn peko_channel::ChannelPort>>,
    ) -> Option<Arc<dyn UsageGate>> {
        if stamp.is_owner() || stamp.actor == "runtime" {
            return None;
        }
        Some(Arc::new(Self {
            log,
            workspace,
            peko: peko.to_string(),
            actor: stamp.actor.clone(),
            conversation: stamp.compartment.channel().map(str::to_string),
            port,
        }))
    }

    /// The budget the matrix gives this actor here, if any.
    #[must_use]
    pub fn budget(&self) -> Option<Budget> {
        let access = crate::security::access::Access::load(&self.workspace);
        if access.error.is_some() {
            return None;
        }
        let keys = crate::security::shared_actor_keys(self.port.clone());
        let same_actor = |a: &str, b: &str| match (
            a.parse::<peko_subject::ActorRef>(),
            b.parse::<peko_subject::ActorRef>(),
        ) {
            (Ok(a), Ok(b)) => keys.same_actor(&a, &b),
            _ => a == b,
        };
        access.matrix.budget(&crate::security::matrix::Who {
            actor: &self.actor,
            conversation: self.conversation.as_deref(),
            mine: false,
            same_actor: &same_actor,
        })
    }
}

impl UsageGate for VisitorBudgetGate {
    fn admit(&self) -> Result<(), BudgetSpent> {
        let Some(budget) = self.budget() else {
            return Ok(());
        };
        self.log
            .check_budget(&self.peko, &self.actor, budget, Utc::now())
            .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{UsageLog, LINE_VERSION};
    use peko_message::TokenUsage;

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn line(when: &str, actor: &str, trust: &str, cost: f64) -> UsageLine {
        UsageLine {
            v: LINE_VERSION,
            at: at(when),
            peko: "p1".into(),
            model: "haiku".into(),
            usage: TokenUsage::default(),
            cost: Some(cost),
            acting_for: Some(serde_json::json!({ "actor": actor, "trust": trust })),
        }
    }

    #[test]
    fn periods_start_at_local_midnight_monday_and_the_first() {
        let tokyo: Tz = "Asia/Tokyo".parse().unwrap();
        // Friday 2026-12-04 23:30 UTC is Saturday 08:30 in Tokyo.
        let now = at("2026-12-04T23:30:00Z");
        assert_eq!(
            period(BudgetPeriod::Day, now, tokyo),
            (at("2026-12-04T15:00:00Z"), at("2026-12-05T15:00:00Z"))
        );
        assert_eq!(
            period(BudgetPeriod::Week, now, tokyo),
            (at("2026-11-29T15:00:00Z"), at("2026-12-06T15:00:00Z"))
        );
        assert_eq!(
            period(BudgetPeriod::Month, now, Tz::UTC),
            (at("2026-12-01T00:00:00Z"), at("2027-01-01T00:00:00Z"))
        );
    }

    #[test]
    fn spend_comes_from_the_record_and_grows_with_it_and_the_owner_can_allow_more() {
        let dir = tempfile::tempdir().unwrap();
        let log = UsageLog::new(dir.path().to_path_buf()).with_timezone(Tz::UTC);
        log.append(&line(
            "2026-12-04T09:00:00Z",
            "visitor:local:a",
            "untrusted",
            0.4,
        ));
        // The owner's use and another visitor's don't count.
        log.append(&line("2026-12-04T09:05:00Z", "user:local:me", "owner", 5.0));
        log.append(&line(
            "2026-12-04T09:06:00Z",
            "visitor:local:b",
            "untrusted",
            5.0,
        ));
        // Yesterday doesn't either.
        log.append(&line(
            "2026-12-03T09:00:00Z",
            "visitor:local:a",
            "untrusted",
            5.0,
        ));
        let budget = Budget::parse("1/day").unwrap();
        let now = at("2026-12-04T10:00:00Z");
        let spent = log
            .check_budget("p1", "visitor:local:a", budget, now)
            .unwrap();
        assert!((spent.usd - 0.4).abs() < 1e-9);
        // A line written after the first check adds to it.
        log.append(&line(
            "2026-12-04T10:01:00Z",
            "visitor:local:a",
            "untrusted",
            0.7,
        ));
        let refused = log
            .check_budget("p1", "visitor:local:a", budget, now)
            .unwrap_err();
        assert_eq!(refused.resets_at, at("2026-12-05T00:00:00Z"));
        assert!(refused.to_string().starts_with(
            "visitor budget spent: visitor:local:a may spend $1.00 a day (resets at "
        ));
        // The owner allows as much again, from what they spent ($1.10).
        log.allow_more("p1", "visitor:local:a", budget, now);
        assert!(log
            .check_budget("p1", "visitor:local:a", budget, now)
            .is_ok());
        // The owner's yes outlives a restart: a new log on the same folder
        // reads it back.
        let restarted = UsageLog::new(dir.path().to_path_buf()).with_timezone(Tz::UTC);
        assert!(restarted
            .check_budget("p1", "visitor:local:a", budget, now)
            .is_ok());
        log.append(&line(
            "2026-12-04T10:02:00Z",
            "visitor:local:a",
            "untrusted",
            0.95,
        ));
        assert!(
            log.check_budget("p1", "visitor:local:a", budget, now)
                .is_ok(),
            "$2.05 of $2.10"
        );
        log.append(&line(
            "2026-12-04T10:03:00Z",
            "visitor:local:a",
            "untrusted",
            0.1,
        ));
        assert!(
            log.check_budget("p1", "visitor:local:a", budget, now)
                .is_err(),
            "$2.15 of $2.10"
        );
        // After a restart they are still past it: the owner's allowance was
        // read back, not lost (which would refuse at $1.00) or doubled.
        let restarted = UsageLog::new(dir.path().to_path_buf()).with_timezone(Tz::UTC);
        let after = restarted
            .check_budget("p1", "visitor:local:a", budget, now)
            .unwrap_err();
        assert_eq!(after.resets_at, at("2026-12-05T00:00:00Z"));
        assert!(
            (restarted
                .spent("p1", "visitor:local:a", budget.per, now)
                .extra_usd
                - 1.1)
                .abs()
                < 1e-9
        );
        // Tomorrow starts over.
        assert!(log
            .check_budget("p1", "visitor:local:a", budget, at("2026-12-05T01:00:00Z"))
            .is_ok_and(|s| s.usd == 0.0 && s.extra_usd == 0.0));
    }

    #[test]
    fn budgets_read_from_the_matrix_most_specific_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("ACCESS.toml"),
            "version = 2\n[visitors]\nbudget = \"1/day\"\n[actor.\"visitor:local:vip\"]\nbudget = \"20/month\"\n",
        )
        .unwrap();
        let log = Arc::new(UsageLog::new(dir.path().join("usage")));
        let gate = |actor: &str| VisitorBudgetGate {
            log: Arc::clone(&log),
            workspace: dir.path().to_path_buf(),
            peko: "p1".into(),
            actor: actor.into(),
            conversation: None,
            port: None,
        };
        assert_eq!(
            gate("visitor:local:x").budget(),
            Budget::parse("1/day").ok()
        );
        assert_eq!(
            gate("visitor:local:vip").budget(),
            Budget::parse("20/month").ok()
        );
        assert!(gate("visitor:local:x").admit().is_ok());
    }

    #[test]
    fn budgets_parse_and_print() {
        let b = Budget::parse("$1.5/week").unwrap();
        assert_eq!(
            (b.cents, b.per, b.to_string()),
            (150, BudgetPeriod::Week, "1.50/week".to_string())
        );
        for bad in ["1", "0/day", "-1/day", "1/year", "x/day"] {
            assert!(Budget::parse(bad).is_err(), "{bad}");
        }
    }
}
