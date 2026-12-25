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

/// In place of an actor: every visitor of a peko together (ADR-146 D5).
pub const ALL_VISITORS: &str = "*";

/// One actor's spend through one peko in one period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spent {
    pub start: DateTime<Utc>,
    pub end: DateTime<Utc>,
    /// Estimated US dollars spent so far in the period. Calls on a model
    /// with no price add nothing here.
    pub usd: f64,
    /// Tokens used so far in the period, in and out, on any model.
    pub tokens: u64,
    /// What the owner allowed on top of a dollar budget this period.
    pub extra_usd: f64,
    /// What the owner allowed on top of a token budget this period.
    pub extra_tokens: u64,
}

impl Spent {
    /// What was used, in `budget`'s unit.
    #[must_use]
    pub fn used(&self, budget: Budget) -> f64 {
        if budget.in_tokens() {
            self.tokens as f64
        } else {
            self.usd
        }
    }

    /// What may be used this period under `budget`, with the owner's
    /// allowance.
    #[must_use]
    pub fn allowed(&self, budget: Budget) -> f64 {
        budget.limit()
            + if budget.in_tokens() {
                self.extra_tokens as f64
            } else {
                self.extra_usd
            }
    }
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
    #[serde(default)]
    extra_tokens: u64,
}

/// The file the owner's allowances are kept in.
pub const ALLOWANCES_FILE: &str = "allowances.json";

/// Called under the log's `write` lock.
fn load_allowances(dir: &std::path::Path) -> std::io::Result<Vec<Allowance>> {
    peko_fs_persistence::read_json_or_set_aside(&dir.join(ALLOWANCES_FILE))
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
            if *peko == line.peko
                && (who == actor || who == ALL_VISITORS)
                && spent.start <= line.at
                && line.at < spent.end
            {
                spent.usd += cost;
                spent.tokens += line.usage.total;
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
        let (mut usd, mut tokens) = (0.0, 0u64);
        for line in super::report::lines_between(&self.dir, start, end) {
            let theirs = line.peko == peko
                && match visitor_actor(&line) {
                    Some(who) => actor == ALL_VISITORS || who == actor,
                    None => false,
                };
            if theirs {
                usd += line.cost.unwrap_or(0.0);
                tokens += line.usage.total;
            }
        }
        let allowances = {
            let _guard = self
                .write
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            load_allowances(&self.dir)
        };
        let allowance = allowances
            .unwrap_or_else(|e| {
                tracing::warn!("visitor budget: the owner's allowances can't be read: {e}");
                Vec::new()
            })
            .into_iter()
            .find(|a| a.peko == peko && a.actor == actor && a.per == per && a.start == start);
        let spent = Spent {
            start,
            end,
            usd,
            tokens,
            extra_usd: allowance.as_ref().map_or(0.0, |a| a.extra_usd),
            extra_tokens: allowance.as_ref().map_or(0, |a| a.extra_tokens),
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
            if budget.in_tokens() {
                spent.extra_tokens = spent.extra_tokens.max(spent.tokens);
            } else {
                spent.extra_usd = spent.extra_usd.max(spent.usd);
            }
            *spent
        };
        // Kept on disk, so a restart doesn't take the owner's yes back.
        let _guard = self
            .write
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut allowances = match load_allowances(&self.dir) {
            Ok(allowances) => allowances,
            Err(e) => {
                tracing::warn!("visitor budget: the owner's allowance wasn't saved: {e}");
                return;
            }
        };
        allowances.retain(|a| {
            a.end > now && !(a.peko == peko && a.actor == actor && a.per == budget.per)
        });
        allowances.push(Allowance {
            peko: peko.to_string(),
            actor: actor.to_string(),
            per: budget.per,
            start: granted.start,
            end: granted.end,
            extra_usd: granted.extra_usd,
            extra_tokens: granted.extra_tokens,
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
        if spent.used(budget) < spent.allowed(budget) {
            return Ok(spent);
        }
        Err(BudgetSpent {
            actor: actor.to_string(),
            amount: budget.amount_words(),
            per: format!("a {}", budget.per.as_str()),
            resets_at: spent.end,
        })
    }
}

/// What a visitor is told, once, when their conversation's budget is
/// spent: in their conversation, as the runtime's notice (ADR-148,
/// `budget_spent`), with no amounts.
#[must_use]
pub fn visitor_notice(until: DateTime<Utc>, now: DateTime<Utc>) -> String {
    format!(
        "This peko has used what it may spend on this conversation for now. It answers again \
         {}; anything you send meanwhile is kept and answered then.",
        in_about(until, now)
    )
}

/// What a group reads, once, when the budget of one of its members is
/// spent: the peko still answers the others.
#[must_use]
pub fn member_notice(name: &str, until: DateTime<Utc>, now: DateTime<Utc>) -> String {
    format!(
        "This peko has used what it may spend on {name}'s messages for now. It answers them \
         again {}.",
        in_about(until, now)
    )
}

fn in_about(until: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let hours = (until - now).num_minutes().max(0) as f64 / 60.0;
    if hours < 1.0 {
        "in under an hour".to_string()
    } else if hours < 36.0 {
        format!("in about {} hours", hours.round().max(1.0) as i64)
    } else {
        format!("in about {} days", (hours / 24.0).round().max(1.0) as i64)
    }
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

    /// The budget the matrix gives this actor here, if any. A visitor who
    /// came through the visitor door has one even when the owner set none
    /// (ADR-146 D5).
    #[must_use]
    pub fn budget(&self) -> Option<Budget> {
        if let Some(budget) = self.matrix_budget() {
            return Some(budget);
        }
        if !crate::principal::web_visitors::is_web_visitor(&self.actor) {
            return None;
        }
        // Two defaults, dollars and tokens; the one that is reached is
        // the one that holds (a model with no price is counted only in
        // tokens).
        let [usd, tokens] = crate::principal::web_visitors::default_visitor_budgets();
        let reached = |budget: Budget| {
            self.log
                .check_budget(&self.peko, &self.actor, budget, Utc::now())
                .is_err()
        };
        Some(if reached(tokens) && !reached(usd) {
            tokens
        } else {
            usd
        })
    }

    fn matrix_budget(&self) -> Option<Budget> {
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
        access.matrix.budget(&access.matrix.who(
            &self.actor,
            self.conversation.as_deref(),
            &same_actor,
        ))
    }
}

impl UsageGate for VisitorBudgetGate {
    fn admit(&self) -> Result<(), BudgetSpent> {
        let Some(budget) = self.budget() else {
            return Ok(());
        };
        self.log
            .check_budget(&self.peko, &self.actor, budget, Utc::now())
            .map(|_| ())?;
        // A website visitor with no budget of their own is under both
        // defaults.
        if self.matrix_budget().is_none() {
            for other in crate::principal::web_visitors::default_visitor_budgets() {
                if other != budget {
                    self.log
                        .check_budget(&self.peko, &self.actor, other, Utc::now())
                        .map(|_| ())?;
                }
            }
        }
        Ok(())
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
        use crate::security::matrix::BudgetAmount;
        let b = Budget::parse("$1.5/week").unwrap();
        assert_eq!(
            (b.amount, b.per, b.to_string()),
            (
                BudgetAmount::Usd { cents: 150 },
                BudgetPeriod::Week,
                "1.50/week".to_string()
            )
        );
        for bad in [
            "1",
            "0/day",
            "-1/day",
            "1/year",
            "x/day",
            "0 tokens/day",
            "M/day",
        ] {
            assert!(Budget::parse(bad).is_err(), "{bad}");
        }
        // Tokens are named, or carry k or M; what is printed reads back.
        for (text, tokens, printed, words) in [
            ("2M/day", 2_000_000, "2M tokens/day", "2M tokens a day"),
            (
                "2.5m tokens/day",
                2_500_000,
                "2.5M tokens/day",
                "2.5M tokens a day",
            ),
            (
                "500k tokens/day",
                500_000,
                "500k tokens/day",
                "500k tokens a day",
            ),
            (
                "250,000 tokens/day",
                250_000,
                "250k tokens/day",
                "250k tokens a day",
            ),
            (
                "1234 tokens/day",
                1_234,
                "1234 tokens/day",
                "1234 tokens a day",
            ),
        ] {
            let b = Budget::parse(text).unwrap();
            assert_eq!(b.amount, BudgetAmount::Tokens(tokens), "{text}");
            assert_eq!(b.to_string(), printed);
            assert_eq!(b.words(), words);
            assert_eq!(Budget::parse(printed).unwrap(), b);
        }
        // A bare number stays dollars.
        assert!(!Budget::parse("5000/day").unwrap().in_tokens());
        assert_eq!(Budget::parse("5/day").unwrap().words(), "$5.00 a day");
    }

    /// ADR-146 D5: a token budget counts calls on a model with no price,
    /// which a dollar budget cannot.
    #[test]
    fn a_token_budget_counts_calls_that_have_no_price() {
        let dir = tempfile::tempdir().unwrap();
        let log = UsageLog::new(dir.path().to_path_buf()).with_timezone(Tz::UTC);
        let now = at("2026-12-04T10:00:00Z");
        let mut unpriced = line("2026-12-04T09:00:00Z", "visitor:local:a", "untrusted", 0.0);
        unpriced.cost = None;
        unpriced.usage.total = 30_000;
        log.append(&unpriced);
        log.append(&unpriced);

        let dollars = Budget::parse("0.01/day").unwrap();
        let tokens = Budget::parse("50k tokens/day").unwrap();
        assert!(log
            .check_budget("p1", "visitor:local:a", dollars, now)
            .is_ok());
        let refused = log
            .check_budget("p1", "visitor:local:a", tokens, now)
            .unwrap_err();
        assert_eq!(refused.amount, "50k tokens");
        // Everyone together is counted the same way.
        assert!(log.check_budget("p1", ALL_VISITORS, tokens, now).is_err());
        assert!(log
            .check_budget(
                "p1",
                ALL_VISITORS,
                Budget::parse("100k tokens/day").unwrap(),
                now
            )
            .is_ok());

        // The owner's yes allows as many tokens again, and a call made
        // after it is counted.
        log.allow_more("p1", "visitor:local:a", tokens, now);
        assert!(log
            .check_budget("p1", "visitor:local:a", tokens, now)
            .is_ok());
        log.append(&unpriced);
        log.append(&unpriced);
        assert!(log
            .check_budget("p1", "visitor:local:a", tokens, now)
            .is_err());
    }

    #[test]
    fn a_broken_allowances_file_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let log = UsageLog::new(dir.path().to_path_buf()).with_timezone(Tz::UTC);
        let budget = Budget::parse("1.00/day").unwrap();
        crate::security::assert_a_broken_file_is_kept(&dir.path().join(ALLOWANCES_FILE), || {
            log.allow_more("p1", "visitor:local:a", budget, at("2026-12-04T10:00:00Z"));
        });
    }
}
