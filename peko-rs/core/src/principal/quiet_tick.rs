//! Quiet ticks (ADR-083): whether a due `when: attention` cron fire has
//! anything for the principal to do.
//!
//! The check calls no model and changes nothing. Something waits when:
//! - the session the job fires in would see channel posts in its digest
//!   (other principals' posts on its waiting list, or unread activity),
//! - an owner run's open plans changed since this job's last turn and
//!   have steps ready or in progress that no future `check_at` snoozes,
//!   or a check-in came due since that turn (ADR-084), or
//! - another of the principal's jobs failed since this job's last turn.
//!
//! Anything else (pending proposals and approvals, for instance) waits on
//! the owner, not the principal, and would keep every tick busy.
//!
//! A `when: quiet` fire (ADR-080 D9) is held instead until nobody has
//! talked to the principal for a while ([`quiet_hold`]).

use std::sync::Arc;

use peko_cron::{CronJob, QUIET_STATUS};

use crate::principal::Principal;

/// What waits on the principal for this fire, one short line per kind.
/// Empty means the fire may be quiet.
pub(crate) async fn what_waits(
    principal: &Principal,
    channels: Option<Arc<dyn peko_channel::ChannelPort>>,
    job: &CronJob,
    session_id: &str,
    owner: bool,
    jobs: &[CronJob],
) -> Vec<String> {
    let mut waiting = Vec::new();
    if let Some(port) = &channels {
        let posts =
            crate::principal::channel_digest::pending_posts(port, principal, session_id, owner)
                .await;
        if posts > 0 {
            waiting.push(format!("{posts} channel post(s) to look at"));
        }
    }
    if owner {
        let plans = match principal.plan_port.load_resumable(&principal.id).await {
            Ok(plans) => plans,
            Err(e) => {
                tracing::debug!(principal = %principal.id, "quiet tick: plans unreadable: {e}");
                Vec::new()
            }
        };
        let (active, due) = plan_work(&plans, job.last_run, chrono::Utc::now());
        if active > 0 {
            waiting.push(format!(
                "{active} plan step(s) ready or in progress in plans changed since the last turn"
            ));
        }
        if due > 0 {
            waiting.push(format!("{due} plan check-in(s) came due"));
        }
        // ADR-157: what the peko's saved searches on PekoHub found. Only the
        // keepalive's trunk turn is handed them.
        if job.id == crate::principal::genesis::KEEPALIVE_JOB_ID {
            let found = crate::principal::hub_matches::MatchBook::of(principal).waiting();
            if found > 0 {
                waiting.push(format!("{found} saved-search match(es) from PekoHub"));
            }
        }
    }
    let failed = failed_since(job, jobs);
    if !failed.is_empty() {
        waiting.push(format!("failed job(s): {}", failed.join(", ")));
    }
    waiting
}

/// Plan work for a fire: steps ready or in progress that no future
/// `check_at` snoozes, in plans that changed after `last_turn`, and
/// check-ins that came due after `last_turn` (any, when the job never
/// ran a turn). Work the last turn already saw does not wake the
/// principal again: unchanged ready steps would otherwise wake every
/// tick (observed on MiMo: genesis plans woke 18 of 18 ticks while the
/// turns found nothing to do). They stay in the plans section, and the
/// daily floor still brings them back. A check-in that was already due
/// at the last turn has had its turn the same way (ADR-084).
fn plan_work(
    plans: &[peko_plan::PlanRecord],
    last_turn: Option<chrono::DateTime<chrono::Utc>>,
    now: chrono::DateTime<chrono::Utc>,
) -> (usize, usize) {
    let active = plans
        .iter()
        .filter(|p| last_turn.is_none_or(|last| p.updated_at > last))
        .map(|p| p.active_nodes(now).len())
        .sum();
    let due = plans
        .iter()
        .flat_map(|p| p.due_check_ins(now))
        .filter(|n| match (n.check_at, last_turn) {
            (Some(at), Some(last)) => at > last,
            _ => true,
        })
        .count();
    (active, due)
}

/// The names of the principal's other jobs whose last run failed after
/// `job`'s last turn (any time, when it has had none). A job whose model
/// cannot be used is news until it is slowed down; its hourly tries after
/// that are not, and would wake the principal for each.
fn failed_since(job: &CronJob, jobs: &[CronJob]) -> Vec<String> {
    jobs.iter()
        .filter(|other| other.id != job.id && other.principal_id == job.principal_id)
        .filter(|other| {
            other.last_status.as_deref().is_some_and(|s| {
                // Interrupted and skipped runs are not failures.
                s != QUIET_STATUS
                    && s != "running"
                    && peko_cron::status_resets_failures(s) == Some(false)
            })
        })
        .filter(|other| {
            !(other.waits_for_model() && other.consecutive_failures > other.retry_budget())
        })
        .filter(|other| match (other.last_run, job.last_run) {
            (Some(failed_at), Some(last_turn)) => failed_at > last_turn,
            (Some(_), None) => true,
            (None, _) => false,
        })
        .map(|other| other.name.clone())
        .collect()
}

/// Whether a fire with nothing waiting may stay quiet: the job's last
/// turn is younger than [`peko_cron::ATTENTION_MAX_QUIET_MS`], or than
/// [`peko_cron::KEEPALIVE_MAX_QUIET_MS`] for the seeded keepalive. A job that
/// never ran a turn runs one.
#[must_use]
pub(crate) fn may_stay_quiet(job: &CronJob, now: chrono::DateTime<chrono::Utc>) -> bool {
    let longest = if crate::principal::genesis::carries_keepalive_tick(job) {
        peko_cron::KEEPALIVE_MAX_QUIET_MS
    } else {
        peko_cron::ATTENTION_MAX_QUIET_MS
    };
    job.last_run
        .is_some_and(|last| (now - last).num_milliseconds() < longest)
}

/// Rounds are at least this far apart.
const ROUND_GAP_MINUTES: i64 = 30;
/// A round waits until nothing has happened for this long...
const ROUND_SETTLED_MINUTES: i64 = 10;
/// ...but no longer than this after the first thing it has not seen.
const ROUND_LATEST_MINUTES: i64 = 30;

/// Whether a round is due: something happened that root has not looked at
/// (`news`, when each thing did), it has settled or gone on for long
/// enough, and the last round is long enough ago. Without news there is no
/// round, however long ago the last one was.
#[must_use]
pub(crate) fn round_due(
    job: &CronJob,
    news: &[chrono::DateTime<chrono::Utc>],
    now: chrono::DateTime<chrono::Utc>,
) -> bool {
    let past = |at: chrono::DateTime<chrono::Utc>, minutes| (now - at).num_minutes() >= minutes;
    let (Some(first), Some(last)) = (news.iter().min(), news.iter().max()) else {
        return false;
    };
    job.last_run.is_none_or(|at| past(at, ROUND_GAP_MINUTES))
        && (past(*last, ROUND_SETTLED_MINUTES) || past(*first, ROUND_LATEST_MINUTES))
}

/// Until when a due `when: quiet` fire is held (ADR-080 D9); `None`
/// runs it now. It runs once nobody has talked to the principal for
/// [`peko_cron::QUIET_STRETCH_MS`] since `last_activity`, or
/// [`peko_cron::QUIET_MAX_WAIT_MS`] after it fell due. The due time is
/// the schedule's next slot after the job's last turn (its creation,
/// when it has had none), so holding the fire, which moves `next_run`,
/// does not move the deadline.
#[must_use]
pub(crate) fn quiet_hold(
    job: &CronJob,
    last_activity: chrono::DateTime<chrono::Utc>,
    now: chrono::DateTime<chrono::Utc>,
) -> Option<chrono::DateTime<chrono::Utc>> {
    let quiet_at = last_activity + chrono::Duration::milliseconds(peko_cron::QUIET_STRETCH_MS);
    if now >= quiet_at {
        return None;
    }
    let after_last_turn =
        peko_cron::calculate_next_run(&job.schedule, job.last_run.unwrap_or(job.created_at))
            .unwrap_or(job.next_run);
    let deadline = after_last_turn.min(job.next_run)
        + chrono::Duration::milliseconds(peko_cron::QUIET_MAX_WAIT_MS);
    (now < deadline).then(|| quiet_at.min(deadline))
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use peko_cron::{CronJobAction, ScheduleKind};
    use peko_subject::PrincipalId;

    fn job(id: &str, last_run: Option<chrono::DateTime<Utc>>, status: Option<&str>) -> CronJob {
        CronJob {
            id: id.into(),
            name: id.into(),
            principal_id: PrincipalId("p".into()),
            schedule: ScheduleKind::Every { every_ms: 600_000 },
            action: CronJobAction::Send {
                message: "tick".into(),
                target: None,
                model: None,
                when: None,
            },
            delete_after_run: false,
            enabled: true,
            created_at: Utc::now(),
            next_run: Utc::now(),
            last_run,
            last_status: status.map(str::to_string),
            run_count: 0,
            consecutive_failures: 0,
            max_retries: None,
            origin_session: None,
            created_by: None,
        }
    }

    /// A busy hour is two rounds at most, and an idle day none.
    #[test]
    fn rounds_follow_activity() {
        let start = Utc::now();
        let mut round = job("round", None, None);
        assert!(!round_due(&round, &[], start + Duration::days(9)));

        let at = |minutes| start + Duration::minutes(minutes);
        assert!(!round_due(&round, &[at(0)], at(5)), "still going on");
        assert!(round_due(&round, &[at(0)], at(10)), "settled");

        // Someone writes every minute for an hour.
        let (mut seen, mut rounds) = (0, 0);
        for tick in (0..=60).step_by(10) {
            let news: Vec<_> = (seen..tick).map(at).collect();
            if round_due(&round, &news, at(tick)) {
                rounds += 1;
                seen = tick;
                round.last_run = Some(at(tick));
            }
        }
        assert_eq!(rounds, 2);
    }

    #[test]
    fn only_failures_after_the_last_turn_wait() {
        let now = Utc::now();
        let tick = job(
            "keepalive",
            Some(now - Duration::minutes(10)),
            Some("success"),
        );
        let jobs = vec![
            tick.clone(),
            job("old-fail", Some(now - Duration::hours(1)), Some("failed")),
            job("new-fail", Some(now - Duration::minutes(1)), Some("failed")),
            job("fine", Some(now), Some("success")),
            job("hushed", Some(now), Some(QUIET_STATUS)),
            job("restarted", Some(now), Some(peko_cron::INTERRUPTED_STATUS)),
            job("coalesced", Some(now), Some(peko_cron::SKIPPED_STATUS)),
            job("slow", Some(now), Some("timed_out")),
        ];
        assert_eq!(failed_since(&tick, &jobs), vec!["new-fail", "slow"]);
        let fresh = job("keepalive", None, None);
        assert_eq!(
            failed_since(&fresh, &jobs),
            vec!["old-fail", "new-fail", "slow"]
        );
    }

    #[test]
    fn a_job_that_waits_for_a_model_is_news_until_it_is_slowed_down() {
        let now = Utc::now();
        let tick = job("keepalive", Some(now - Duration::minutes(10)), None);
        let mut other = job("report", Some(now), Some(peko_cron::MODEL_UNUSABLE_STATUS));
        for failures in 1..=peko_cron::DEFAULT_MAX_RETRIES {
            other.consecutive_failures = failures;
            assert_eq!(failed_since(&tick, &[other.clone()]), vec!["report"]);
        }
        other.consecutive_failures += 1;
        assert!(failed_since(&tick, &[other]).is_empty(), "an hourly try");
    }

    /// ADR-084: a future check-in snoozes a ready step; a check-in wakes
    /// the heartbeat once, for the first turn after it came due.
    #[test]
    fn check_ins_snooze_and_wake_once() {
        use peko_plan::{NodeId, PlanNode, PlanNodeStatus, PlanRecord};
        let now = Utc::now();
        let node = |status, check_at| PlanNode {
            node_id: NodeId::generate(),
            step: "s".into(),
            status,
            depends_on: vec![],
            evidence: None,
            blocked_reason: None,
            check_at,
            created_at: now,
            updated_at: now,
        };
        let plan = |nodes| vec![PlanRecord::new(PrincipalId("p".into()), "t".into(), nodes)];
        let last_turn = Some(now - Duration::minutes(10));

        let ready = plan(vec![node(PlanNodeStatus::Pending, None)]);
        assert_eq!(plan_work(&ready, last_turn, now), (1, 0));
        // A ready step the last turn already saw (its plan unchanged
        // since) does not wake the heartbeat again; a job with no turn
        // yet still runs for it.
        let mut seen = ready.clone();
        seen[0].updated_at = now - Duration::minutes(20);
        assert_eq!(plan_work(&seen, last_turn, now), (0, 0));
        assert_eq!(plan_work(&seen, None, now), (1, 0));
        // A plan touched after the last turn (a new step, a step marked
        // done that unblocks another) wakes it once.
        seen[0].updated_at = now - Duration::minutes(5);
        assert_eq!(plan_work(&seen, last_turn, now), (1, 0));
        let snoozed = plan(vec![node(
            PlanNodeStatus::Pending,
            Some(now + Duration::days(1)),
        )]);
        assert_eq!(plan_work(&snoozed, last_turn, now), (0, 0));

        let blocked = || PlanNodeStatus::Blocked {
            reason: "waiting on Bob".into(),
            since: now,
        };
        let came_due = plan(vec![node(blocked(), Some(now - Duration::minutes(5)))]);
        assert_eq!(plan_work(&came_due, last_turn, now), (0, 1));
        let had_its_turn = plan(vec![node(blocked(), Some(now - Duration::hours(1)))]);
        assert_eq!(plan_work(&had_its_turn, last_turn, now), (0, 0));
        assert_eq!(plan_work(&had_its_turn, None, now), (0, 1));

        let done = plan(vec![node(
            PlanNodeStatus::Completed { completed_at: now },
            Some(now - Duration::minutes(5)),
        )]);
        assert_eq!(plan_work(&done, last_turn, now), (0, 0));
    }

    #[test]
    fn quiet_lasts_at_most_the_cap() {
        let now = Utc::now();
        assert!(!may_stay_quiet(&job("k", None, None), now));
        assert!(may_stay_quiet(
            &job("k", Some(now - Duration::minutes(50)), None),
            now
        ));
        assert!(!may_stay_quiet(
            &job("k", Some(now - Duration::minutes(61)), None),
            now
        ));
    }

    #[test]
    fn a_quiet_fire_waits_for_a_quiet_stretch_up_to_the_cap() {
        let now = Utc::now();
        let day = Duration::hours(24);
        let mut nightly = job("memory", Some(now - day), Some("success"));
        nightly.schedule = ScheduleKind::Every {
            every_ms: day.num_milliseconds() as u64,
        };
        nightly.next_run = now;
        // Quiet for five hours: it runs.
        assert_eq!(quiet_hold(&nightly, now - Duration::hours(5), now), None);
        // Talked to an hour ago: held until four hours after that.
        assert_eq!(
            quiet_hold(&nightly, now - Duration::hours(1), now),
            Some(now + Duration::hours(3))
        );
        // Holding moved `next_run`; the deadline still counts from the
        // due time, so a principal never quiet runs twelve hours late.
        nightly.next_run = now + Duration::hours(11);
        let later = now + Duration::hours(11);
        assert_eq!(
            quiet_hold(&nightly, later - Duration::minutes(5), later),
            Some(now + Duration::hours(12))
        );
        let deadline = now + Duration::hours(12);
        assert_eq!(
            quiet_hold(&nightly, deadline - Duration::minutes(5), deadline),
            None
        );
    }
}
