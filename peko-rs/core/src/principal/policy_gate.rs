//! The principal side of ADR-078 D7: the reviewer that judges a
//! non-owner run's sensitive calls against `POLICY.md`, and the approval
//! desk that hands unclear calls to the owner.
//!
//! - **Review.** One non-streaming completion, no tools, against the
//!   policy's `judge_model` (else the principal's own model), charged to
//!   the principal's quota. The reviewer sees the policy, the stamp, and
//!   the call — never the conversation that produced it.
//! - **Approvals.** A request is stored in the principal's local tier
//!   (`approvals/<id>.json`) and announced in the owner's conversation.
//!   The owner decides with their own action — the desktop's Approve /
//!   Deny, or `peko approve` / `peko deny` (IPC `approval_decide`); from
//!   another of their computers, the desktop's buttons there (ADR-099) —
//!   never in a message, so no model reading the conversation can approve
//!   on the owner's behalf. An approved call replays as a background task
//!   acting for the original requester, and its result wakes the session
//!   that asked.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use anyhow::{Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use peko_auth::ActorRef;
use peko_subject::PrincipalId;
use peko_tools_core::{ActingFor, Origin};
use serde::{Deserialize, Serialize};

use crate::principal::manager::PrincipalManager;
use crate::principal::Principal;
use crate::security::judge::{self, GatedCall, PolicyGate, Verdict};
use crate::security::policy;

/// How a peko's notice of an approval request starts, in the owner's
/// conversation with it.
pub(crate) const APPROVAL_NOTICE_PREFIX: &str = "📋 Approval needed";

/// How long a request waits for the owner.
pub const APPROVAL_TTL_HOURS: i64 = 24;

/// Where a request stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalStatus {
    Pending,
    Approved,
    Denied,
}

/// One stored request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub id: String,
    pub call: GatedCall,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub status: ApprovalStatus,
    /// The digest of the call the owner saw; a replay must match it.
    pub digest: String,
    /// What the owner's `ACCESS.toml` would have to list for the call
    /// (ADR-113 D10), when that is why it was asked. *Always* adds it to
    /// the actor's section there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<crate::security::access::Grant>,
}

/// Most requests one conversation may have waiting for the owner. A
/// visitor whose rule sends requests to the owner could otherwise fill
/// the owner's screen; further calls are refused until some are decided
/// or expire. Tasks the owner hands themselves (ADR-100) do not count.
pub const MAX_PENDING_PER_CONVERSATION: usize = 5;

/// ADR-120 D5: most tasks other pekos' requests may have waiting for the
/// owner from one group at once. The owner decides each; this keeps a
/// busy group from filling their queue.
pub const MAX_PEER_TASKS_PER_GROUP: usize = 3;

fn approvals_dir(principal: &Principal) -> PathBuf {
    // `<local>/sessions` is the sessions dir; approvals sit beside it.
    let sessions = principal.memory.sessions_dir();
    sessions.parent().map_or_else(
        || sessions.join("approvals"),
        |local| local.join("approvals"),
    )
}

fn record_path(dir: &Path, id: &str) -> Option<PathBuf> {
    let valid = id.starts_with("apr_") && id[4..].chars().all(|c| c.is_ascii_alphanumeric());
    valid.then(|| dir.join(format!("{id}.json")))
}

fn load_record(dir: &Path, id: &str) -> Option<ApprovalRecord> {
    let path = record_path(dir, id)?;
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn save_record(dir: &Path, record: &ApprovalRecord) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    let path = record_path(dir, &record.id).context("invalid approval id")?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(record)?)?;
    std::fs::rename(tmp, path)?;
    Ok(())
}

/// How long after it expired a request's file is kept. A decided one is
/// still read by its id while the approved call runs.
const APPROVAL_KEPT_DAYS: i64 = 30;

/// The requests waiting in `dir`, oldest first. Removes the files of
/// those that expired more than [`APPROVAL_KEPT_DAYS`] ago.
fn pending_records(dir: &Path) -> Vec<ApprovalRecord> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let now = Utc::now();
    let gone = now - chrono::Duration::days(APPROVAL_KEPT_DAYS);
    let mut records: Vec<_> = entries
        .flatten()
        .filter_map(|e| {
            let record =
                serde_json::from_slice::<ApprovalRecord>(&std::fs::read(e.path()).ok()?).ok()?;
            if record.expires_at < gone {
                let _ = std::fs::remove_file(e.path());
            }
            Some(record)
        })
        .filter(|r| r.status == ApprovalStatus::Pending && r.expires_at > now)
        .collect();
    records.sort_by_key(|r| r.created_at);
    records
}

/// A short description of what a call does, for the owner.
fn summarize(call: &GatedCall) -> String {
    let p = &call.params;
    let detail = ["file_path", "path", "command", "to", "prompt", "action"]
        .iter()
        .find_map(|key| p[*key].as_str().map(|v| format!("{key}={v}")));
    let mut text = match detail {
        Some(detail) => format!("`{}` ({detail})", call.tool_name),
        None => format!("`{}`", call.tool_name),
    };
    if text.len() > 300 {
        let mut end = 300;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push('…');
    }
    // Whom a change to a group is about: every one of them, past the cut.
    if call.tool_name == "Channel" {
        let members = p["members"].as_array().into_iter().flatten();
        for named in [&p["channel"], &p["actor"]].into_iter().chain(members) {
            if let Some(named) = named.as_str() {
                text.push(' ');
                text.push_str(named);
            }
        }
    }
    peko_tools_core::neutralize_runtime_tags(&text)
}

/// Whether `record` hands a task to the owner (ADR-100) rather than
/// asking about one reviewed call.
fn is_owner_task(call: &GatedCall) -> bool {
    crate::security::floor::is_owner_task(&call.tool_name, &call.params)
}

/// The brief of a task handed to the owner, as they read it.
fn owner_task_brief(call: &GatedCall) -> String {
    peko_tools_core::neutralize_runtime_tags(call.params["prompt"].as_str().unwrap_or_default())
}

/// Where a task handed to the owner was asked for, as the owner reads it:
/// "in “repo-team” (4 people)".
async fn owner_task_origin(manager: &PrincipalManager, call: &GatedCall) -> String {
    let Some(channel) = call.stamp.compartment.channel() else {
        return "in a shared conversation".into();
    };
    let Some(port) = manager.channel_port() else {
        return format!("in {channel}");
    };
    let id = peko_channel::ChannelId(channel.to_string());
    let name = port
        .membership(&id)
        .await
        .ok()
        .map(|m| m.name.trim().to_string())
        .filter(|n| !n.is_empty());
    // Who takes part, once each: `membership().members` also lists the
    // routes to remote members, so it counts some of them twice.
    let members = port.participants(&id).await.ok().map(|people| {
        let mut keys: Vec<String> = people.into_iter().map(|p| p.identity_key).collect();
        keys.sort();
        keys.dedup();
        keys.len()
    });
    let place = match name {
        Some(name) => format!(
            "\u{201c}{}\u{201d}",
            peko_tools_core::neutralize_runtime_tags(&name)
        ),
        None => channel.to_string(),
    };
    match members {
        Some(n) => format!("in {place} ({n} members)"),
        None => format!("in {place}"),
    }
}

/// The production [`PolicyGate`] over the loaded principals.
pub struct PrincipalPolicyGate {
    principals: Weak<PrincipalManager>,
}

impl PrincipalPolicyGate {
    #[must_use]
    pub fn new(principals: Weak<PrincipalManager>) -> Self {
        Self { principals }
    }

    async fn principal(&self, id: &str) -> Option<(Arc<PrincipalManager>, Arc<Principal>)> {
        let manager = self.principals.upgrade()?;
        let principal =
            crate::daemon::cron_engine::resolve_principal(&manager, &PrincipalId(id.to_string()))
                .await?;
        Some((manager, principal))
    }

    /// One reviewer completion; `Err` when no reviewer model could run.
    /// Models may think before answering even when not asked to, and
    /// thinking counts against the cap: an answer cut off at the cap
    /// is asked once more with more room.
    /// `acting_for` is the record of the run whose call or reply is
    /// reviewed: the review is work done for it (ADR-141 D1).
    async fn ask_reviewer(
        manager: &PrincipalManager,
        principal: &Principal,
        policy: &policy::Policy,
        prompt: &str,
        acting_for: Option<&ActingFor>,
    ) -> Result<String> {
        let mut max_tokens = judge::REVIEWER_MAX_TOKENS;
        let mut retried = false;
        loop {
            let (text, truncated) = Self::complete(
                manager,
                principal,
                policy,
                judge::REVIEWER_SYSTEM,
                prompt,
                max_tokens,
                acting_for,
            )
            .await?;
            if !truncated || retried {
                return Ok(text);
            }
            max_tokens *= judge::REVIEWER_RETRY_FACTOR;
            retried = true;
        }
    }

    /// One completion on the policy's `judge_model` (else the
    /// principal's own model), charged to the principal's quota, and
    /// whether the answer stopped at `max_tokens`.
    async fn complete(
        manager: &PrincipalManager,
        principal: &Principal,
        policy: &policy::Policy,
        system: &str,
        prompt: &str,
        max_tokens: u32,
        acting_for: Option<&ActingFor>,
    ) -> Result<(String, bool)> {
        complete_once(
            manager,
            principal,
            policy.judge_model.as_deref(),
            system,
            prompt,
            max_tokens,
            acting_for,
        )
        .await
    }

    /// Store a request for the owner and tell them.
    async fn file_request(
        &self,
        call: &GatedCall,
        reason: &str,
        grant: Option<crate::security::access::Grant>,
    ) -> Result<String> {
        let (manager, principal) = self
            .principal(&call.principal_id)
            .await
            .context("peko not loaded")?;
        let dir = approvals_dir(&principal);
        // ADR-100 D2: the owner learns where the task was asked for.
        let reason = if is_owner_task(call) {
            if crate::security::floor::is_peer_request(&call.stamp) {
                let waiting = pending_records(&dir)
                    .iter()
                    .filter(|r| is_owner_task(&r.call))
                    .filter(|r| crate::security::floor::is_peer_request(&r.call.stamp))
                    .filter(|r| r.call.stamp.compartment == call.stamp.compartment)
                    .count();
                anyhow::ensure!(
                    waiting < MAX_PEER_TASKS_PER_GROUP,
                    "{waiting} tasks other pekos asked for here already wait for your owner; \
                     no more are taken until they decide some"
                );
            }
            // In a group, the item a task serves must be on the board when
            // it is asked for: an id made up before the item was added
            // (live, 2026-11-30: `item-placeholder`, added in the same
            // batch) would only fail once the owner approved it.
            if let (Some(reference), Some(channel), Some(port)) = (
                call.params["item"]
                    .as_str()
                    .filter(|r| !r.trim().is_empty()),
                call.stamp
                    .compartment
                    .channel()
                    .and_then(peko_channel::ChannelId::parse),
                manager.channel_port(),
            ) {
                let me = ActorRef::from(&principal.id);
                let group = port
                    .conversation_kind(&channel)
                    .await
                    .is_ok_and(|kind| kind == peko_channel::ConversationKind::Group);
                if group
                    && matches!(
                        port.owner_task_item(&channel, Some(reference), &me).await,
                        Ok(None)
                    )
                {
                    anyhow::bail!(
                        "there is no board item #{reference} in this group. Add the item first \
                         (Channel board add), then ask again with the id it returns in `item`, \
                         or leave `item` out"
                    );
                }
            }
            owner_task_origin(&manager, call).await
        } else {
            let waiting = pending_records(&dir)
                .iter()
                .filter(|r| !is_owner_task(&r.call))
                .filter(|r| r.call.stamp.compartment == call.stamp.compartment)
                .count();
            anyhow::ensure!(
                waiting < MAX_PENDING_PER_CONVERSATION,
                "{waiting} requests from this conversation already wait for the owner; no more \
                 are taken until some are decided"
            );
            reason.to_string()
        };
        let now = Utc::now();
        let record = ApprovalRecord {
            id: format!("apr_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
            call: call.clone(),
            reason,
            created_at: now,
            expires_at: now + chrono::Duration::hours(APPROVAL_TTL_HOURS),
            status: ApprovalStatus::Pending,
            digest: call.digest(),
            grant,
        };
        save_record(&dir, &record)?;
        Self::notify_owner(&principal, &record).await;
        Ok(record.id)
    }

    /// The owner, as the subject their conversation is keyed by
    /// (ADR-081 D8: the one owner's own conversation).
    async fn owner_subjects(principal: &Principal) -> Vec<ActorRef> {
        vec![principal.config.read().await.owner.clone()]
    }

    /// Tell the owner a request waits; best-effort (`approval_list`
    /// lists it either way).
    async fn notify_owner(principal: &Principal, record: &ApprovalRecord) {
        let Some(messenger) = crate::principal::messenger::global_messenger() else {
            return;
        };
        let call = &record.call;
        let peko = principal.name().await;
        let note = if is_owner_task(call) && crate::security::floor::is_peer_request(&call.stamp) {
            // ADR-120 D5: another peko asked for it, not the owner.
            format!(
                "{APPROVAL_NOTICE_PREFIX} ({id}): {asker}, another peko, asked {peko} for \
                 something {reason}, and it needs your full access. Approved, it runs as you, \
                 outside that conversation, with only this brief, and its report goes back \
                 there:\n\n{brief}\n\nApprove or deny it in the Peko app, or with `peko approve \
                 {peko} {id}` / `peko deny {peko} {id}`. Expires {exp}.",
                id = record.id,
                asker = peko_tools_core::neutralize_runtime_tags(
                    call.stamp
                        .name
                        .as_deref()
                        .unwrap_or(call.stamp.actor.as_str())
                ),
                reason = record.reason,
                brief = owner_task_brief(call),
                exp = record.expires_at.format("%Y-%m-%d %H:%M UTC"),
            )
        } else if is_owner_task(call) {
            format!(
                "{APPROVAL_NOTICE_PREFIX} ({id}): you asked {peko} for something {reason}, and it \
                 needs your full access. Approved, it runs as you, outside that conversation, \
                 with only this brief, and its report goes back there:\n\n{brief}\n\nApprove or \
                 deny it in the Peko app, or with `peko approve {peko} {id}` / `peko deny {peko} \
                 {id}`. Expires {exp}.",
                id = record.id,
                reason = record.reason,
                brief = owner_task_brief(call),
                exp = record.expires_at.format("%Y-%m-%d %H:%M UTC"),
            )
        } else {
            format!(
            "{APPROVAL_NOTICE_PREFIX} ({id}): {actor}{name} ({trust}) wants to run {what}. {why}: \
             {reason}. Approve or deny it in the Peko app, or with `peko approve {peko} {id}` \
             / `peko deny {peko} {id}`. Expires {exp}.",
            id = record.id,
            actor = call.stamp.actor,
            name = call
                .stamp
                .name
                .as_deref()
                .map(|n| format!(" \"{n}\""))
                .unwrap_or_default(),
            trust = call.stamp.trust.as_str(),
            what = summarize(call),
            why = if record.grant.is_some() { "Why you are asked" } else { "Reviewer" },
            reason = peko_tools_core::neutralize_runtime_tags(&record.reason),
            exp = record.expires_at.format("%Y-%m-%d %H:%M UTC"),
            )
        };
        let mark =
            peko_protocol::channel::Notice::new(peko_protocol::channel::NOTICE_APPROVAL_NEEDED)
                .with("id", record.id.clone())
                .with("peko", peko.clone());
        for owner in Self::owner_subjects(principal).await {
            let delivered = crate::principal::peer_dm::RUNTIME_NOTICE
                .scope(
                    Some(mark.clone()),
                    messenger.deliver_note(
                        &principal.id.0,
                        &owner,
                        &note,
                        None,
                        peko_session::events::MessageSource::Agent,
                        Some("approvals"),
                    ),
                )
                .await;
            if matches!(delivered, Ok(true)) {
                return;
            }
        }
        tracing::warn!(id = %record.id, "approval request stored; no owner conversation to announce it in");
    }
}

#[async_trait]
impl PolicyGate for PrincipalPolicyGate {
    fn same_actor(&self, a: &str, b: &str) -> bool {
        let Some(manager) = self.principals.upgrade() else {
            return judge::same_canonical_actor(a, b);
        };
        let keys = crate::security::shared_actor_keys(manager.channel_port());
        match (
            a.parse::<peko_subject::ActorRef>(),
            b.parse::<peko_subject::ActorRef>(),
        ) {
            (Ok(a), Ok(b)) => keys.same_actor(&a, &b),
            _ => a == b,
        }
    }

    async fn review(&self, call: &GatedCall) -> Verdict {
        let Some((manager, principal)) = self.principal(&call.principal_id).await else {
            return Verdict::Deny("the peko is not loaded; nothing can review the call".into());
        };
        let policy = policy::load(&principal.workspace_path).unwrap_or_default();
        let keys = crate::security::shared_actor_keys(manager.channel_port());
        let rules = policy.for_actor(&call.stamp.actor, &*keys);
        let prompt = judge::reviewer_prompt(call, &rules);
        let verdict =
            match Self::ask_reviewer(&manager, &principal, &policy, &prompt, Some(&call.stamp))
                .await
            {
                Ok(text) => judge::parse_verdict(&text),
                Err(e) => Verdict::AskOwner(format!("the reviewer could not run: {e:#}")),
            };
        if let Some(obs) = manager.observability() {
            let decision = match &verdict {
                Verdict::Allow => "allow".to_string(),
                Verdict::Deny(r) => format!("deny: {r}"),
                Verdict::AskOwner(r) => format!("ask_owner: {r}"),
            };
            let _ = obs
                .audit_security(
                    "policy.review",
                    call.agent_id.as_deref(),
                    serde_json::json!({
                        "principal_id": call.principal_id,
                        "tool_name": call.tool_name,
                        "acting_for": call.stamp,
                        "decision": decision,
                    }),
                )
                .await;
        }
        verdict
    }

    async fn ask_owner(&self, call: &GatedCall, reason: &str) -> Result<String> {
        self.file_request(call, reason, None).await
    }

    async fn ask_owner_for(
        &self,
        call: &GatedCall,
        reason: &str,
        grant: &crate::security::access::Grant,
    ) -> Result<String> {
        self.file_request(call, reason, Some(grant.clone())).await
    }

    async fn is_approved_replay(&self, call: &GatedCall) -> bool {
        let Origin::Approval { request_id } = &call.stamp.origin else {
            return false;
        };
        let Some((_, principal)) = self.principal(&call.principal_id).await else {
            return false;
        };
        load_record(&approvals_dir(&principal), request_id).is_some_and(|record| {
            record.status == ApprovalStatus::Approved && record.digest == call.digest()
        })
    }

    async fn review_reply(&self, stamp: &ActingFor, principal_id: &str, reply: &str) -> Verdict {
        if stamp.is_owner() {
            return Verdict::Allow;
        }
        let Some((manager, principal)) = self.principal(principal_id).await else {
            return Verdict::Allow;
        };
        let policy = policy::load(&principal.workspace_path).unwrap_or_default();
        if !policy.review_replies {
            return Verdict::Allow;
        }
        let keys = crate::security::shared_actor_keys(manager.channel_port());
        let rules = policy.for_actor(&stamp.actor, &*keys);
        let owner_said = owner_said_here(&manager, &principal, stamp).await;
        let prompt = judge::reply_prompt(stamp, &rules, reply, &owner_said);
        match Self::ask_reviewer(&manager, &principal, &policy, &prompt, Some(stamp)).await {
            Ok(text) => match judge::parse_verdict(&text) {
                // A reply cannot wait for the owner; unclear is withheld.
                Verdict::AskOwner(reason) => Verdict::Deny(reason),
                other => other,
            },
            Err(e) => Verdict::Deny(format!("the reviewer could not run: {e:#}")),
        }
    }

    async fn source_class(
        &self,
        principal_id: &str,
        source: &str,
    ) -> crate::security::memory_gate::SourceClass {
        use crate::security::memory_gate::{channel_of, SourceClass};
        use peko_tools_core::{Compartment, Trust};
        let Some((manager, principal)) = self.principal(principal_id).await else {
            return SourceClass::Unknown;
        };
        let channels = manager.channel_port();
        let compartment = if let Some(channel) = channel_of(source) {
            // An existing channel; the event id, if any, is the reviewer's
            // concern (ADR-085).
            let Some(port) = &channels else {
                return SourceClass::Unknown;
            };
            let id = peko_channel::ChannelId(channel.to_string());
            if port.list_members(&id).await.is_err() {
                return SourceClass::Unknown;
            }
            Compartment::Conversation {
                channel: channel.to_string(),
            }
        } else {
            let Some((id, metas)) = resolve_session(&principal, source).await else {
                return SourceClass::Unknown;
            };
            crate::security::compartment_of(&metas, id)
        };
        let stamps = crate::principal::trust::stamps_for(&principal, channels);
        if stamps.ceiling(&compartment).await == Trust::Owner {
            SourceClass::Owner
        } else {
            SourceClass::Other(compartment)
        }
    }

    async fn check_claims(
        &self,
        principal_id: &str,
        claims: &[crate::security::memory_gate::Claim],
    ) -> Vec<crate::security::memory_gate::ClaimCheck> {
        use crate::security::memory_gate::{self, ClaimCheck};
        let unchecked = |reason: String| vec![ClaimCheck::Unchecked(reason); claims.len()];
        let Some((manager, principal)) = self.principal(principal_id).await else {
            return unchecked("the peko is not loaded".into());
        };
        let channels = manager.channel_port();
        let policy = policy::load(&principal.workspace_path).unwrap_or_default();
        // ADR-085 D4: review only while a run could carry someone else's
        // words, unless the owner says otherwise.
        let skip = |reason: &str| vec![ClaimCheck::Skipped(reason.into()); claims.len()];
        match policy.memory_review {
            policy::MemoryReview::Off => return skip("memory_review: off"),
            policy::MemoryReview::Guests
                if !others_spoke_recently(&principal, channels.clone()).await =>
            {
                return skip("no conversation with anyone but the owner this week");
            }
            _ => {}
        }
        let mut checks = Vec::with_capacity(claims.len());
        for batch in claims.chunks(memory_gate::CLAIMS_PER_REVIEW) {
            let mut items = Vec::with_capacity(batch.len());
            for claim in batch {
                let mut evidence = Vec::new();
                for source in &claim.sources {
                    let excerpt =
                        source_excerpt(&principal, channels.as_ref(), source, &claim.entry).await;
                    evidence.push((source.clone(), excerpt));
                }
                items.push((claim.clone(), evidence));
            }
            let prompt = memory_gate::review_prompt(&items);
            // ADR-085 D2: an answer that leaves a claim without a finding
            // is asked once more. Thinking counts against the cap, so a
            // cut-off answer gets more room; a malformed or degenerate one
            // gets the expected format restated. The retry fills only
            // what the first answer missed.
            let mut max_tokens = memory_gate::review_budget(batch.len());
            let mut asked = prompt.clone();
            let mut earlier: Option<Vec<ClaimCheck>> = None;
            let found = loop {
                // The memory pass's own upkeep: no run's record.
                let answer = Self::complete(
                    &manager,
                    &principal,
                    &policy,
                    memory_gate::REVIEW_SYSTEM,
                    &asked,
                    max_tokens,
                    None,
                )
                .await;
                match answer {
                    Ok((text, truncated)) => {
                        let parsed = memory_gate::parse_review(&text, batch.len());
                        let found = match earlier.take() {
                            Some(first) => break memory_gate::merge_reviews(first, parsed),
                            None => parsed,
                        };
                        let missing = found.iter().any(|c| matches!(c, ClaimCheck::Unchecked(_)));
                        if !missing {
                            break found;
                        }
                        if truncated {
                            max_tokens *= memory_gate::REVIEW_RETRY_FACTOR;
                        }
                        asked = memory_gate::review_retry_prompt(&prompt, batch.len());
                        earlier = Some(found);
                    }
                    // A retry that cannot run keeps the first answer's findings.
                    Err(_) if earlier.is_some() => break earlier.take().unwrap_or_default(),
                    Err(e) => {
                        break batch
                            .iter()
                            .map(|_| {
                                ClaimCheck::Unchecked(format!("the reviewer could not run: {e:#}"))
                            })
                            .collect()
                    }
                }
            };
            checks.extend(found);
        }
        checks
    }
}

/// Whether any of the principal's conversations with someone besides the
/// owner had activity in the last
/// [`crate::security::memory_gate::GUEST_ACTIVITY_DAYS`] days. Unknown
/// is yes: a channel whose roster or log cannot be read counts.
pub(crate) async fn others_spoke_recently(
    principal: &Arc<Principal>,
    channels: Option<Arc<dyn peko_channel::ChannelPort>>,
) -> bool {
    let Some(port) = channels.clone() else {
        return false;
    };
    let Ok(list) = port.list_for_principal(&principal.id).await else {
        return true;
    };
    let cutoff = chrono::Utc::now()
        - chrono::Duration::days(crate::security::memory_gate::GUEST_ACTIVITY_DAYS);
    let stamps = crate::principal::trust::stamps_for(principal, channels);
    for channel in list {
        let compartment = peko_tools_core::Compartment::Conversation {
            channel: channel.0.clone(),
        };
        if stamps.ceiling(&compartment).await == peko_tools_core::Trust::Owner {
            continue;
        }
        let Ok(tail) = port.peek_tail(&channel, 1, None).await else {
            return true;
        };
        let recent = tail.events.last().is_some_and(|(_, event)| {
            chrono::DateTime::parse_from_rfc3339(event.at())
                .map_or(true, |at| at.with_timezone(&chrono::Utc) >= cutoff)
        });
        if recent {
            return true;
        }
    }
    false
}

/// The session a hot-memory source names, with the store's metadata.
/// Paths resolve from the trunk, like the memory run's own; a bare id
/// needs no anchor.
async fn resolve_session(
    principal: &Principal,
    source: &str,
) -> Option<(peko_session::SessionId, Vec<peko_session::SessionMetadata>)> {
    let mut sessions = peko_session::SessionManager::new()
        .with_sessions_dir_internal(principal.memory.sessions_dir());
    let metas = sessions.list_all_sessions(false).await.unwrap_or_default();
    let anchor = metas
        .iter()
        .find(|m| m.parent_session_id.is_none())
        .map_or(peko_session::SessionId(uuid::Uuid::nil()), |m| m.session_id);
    let id = peko_session::path::resolve_reference(&metas, anchor, source).ok()?;
    metas
        .iter()
        .any(|m| m.session_id == id)
        .then_some((id, metas))
}

/// One completion with no tools on `override_model` (else the
/// principal's own model), charged to the principal's quota, and whether
/// the answer stopped at `max_tokens`. The policy reviewer (ADR-078 D7)
/// and the memory tidy-up (ADR-136 D2) both ask this way.
/// `acting_for` is the record of the run the call is work for, written
/// in the usage record (ADR-141 D1); `None` for the peko's own upkeep.
pub(crate) async fn complete_once(
    manager: &PrincipalManager,
    principal: &Principal,
    override_model: Option<&str>,
    system: &str,
    prompt: &str,
    max_tokens: u32,
    acting_for: Option<&ActingFor>,
) -> Result<(String, bool)> {
    let resolver = manager
        .llm_resolver()
        .context("no model resolver on this runtime")?;
    let preferred = principal.config.read().await.preferred_model_id.clone();
    let choice = resolver
        .resolve(peko_providers::resolver::ResolveRequest {
            override_model,
            agent_model: preferred.as_deref(),
            ..Default::default()
        })
        .await
        .map_err(|e| anyhow::anyhow!("model: {e}"))?;
    crate::tools::builtin::model_call::refuse_if_exhausted(&principal.quota_meter)?;
    let provider = resolver.build_provider(&choice.config).await?;
    let options = peko_provider_api::ChatOptions {
        max_tokens: Some(max_tokens),
        ..Default::default()
    };
    let response = provider
        .chat_response_with_options(Some(system), prompt, &choice.model_id, &options)
        .await?;
    let pricing = choice.config.spec.and_then(|s| s.pricing);
    let cost = peko_engine::compute_cost_usd(pricing, response.usage.input, response.usage.output);
    // The review is made and paid for: recorded, and its verdict kept.
    if let Err(e) = principal
        .quota_meter
        .charge_with_cost(&response.usage, cost)
        .await
    {
        tracing::info!("policy review crossed a limit ({e}); the next call is refused");
    }
    let acting_for = acting_for.and_then(|stamp| serde_json::to_value(stamp).ok());
    principal.quota_meter.record_call(peko_quota::UsageCall {
        model: &choice.config.id,
        usage: &response.usage,
        cost_usd: pricing.map(|_| cost),
        acting_for: acting_for.as_ref(),
    });
    let text = response
        .content
        .iter()
        .filter_map(|block| match block {
            peko_message::ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    let truncated = response.stop_reason == peko_provider_api::StopReason::Length;
    Ok((text, truncated))
}

/// What `source` says that bears on `claim` (ADR-085), capped at
/// [`crate::security::memory_gate::EXCERPT_BYTES_PER_SOURCE`]. A
/// `<channel>#<event>` source quotes that event and its neighbours; a
/// bare channel quotes the posts sharing the most words with the claim,
/// the owner's first. A session bound to a conversation (the owner's DM,
/// a group) is quoted from that conversation's posts, as a bare channel
/// would be; any other session from its messages, leaving out what the
/// runtime injected (its context blocks, hook, cron and agent notes).
/// Empty when nothing is found.
pub(crate) async fn source_excerpt(
    principal: &Principal,
    channels: Option<&Arc<dyn peko_channel::ChannelPort>>,
    source: &str,
    claim: &str,
) -> String {
    use crate::security::memory_gate::{
        best_excerpts, channel_of, is_runtime_text, Passage, EXCERPT_BYTES_PER_SOURCE,
    };
    if let Some(channel) = channel_of(source) {
        let event = source.split_once('#').map(|(_, e)| e.trim());
        return channel_excerpt(principal, channels, channel, event, claim)
            .await
            .unwrap_or_default();
    }
    let Some((id, metas)) = resolve_session(principal, source).await else {
        return String::new();
    };
    if let peko_tools_core::Compartment::Conversation { channel } =
        crate::security::compartment_of(&metas, id)
    {
        if let Some(excerpt) = channel_excerpt(principal, channels, &channel, None, claim).await {
            return excerpt;
        }
    }
    let storage = peko_session::jsonl::SessionStorage::new(principal.memory.sessions_dir());
    let Ok(entries) = storage.load_normalized(&id.to_string()).await else {
        return String::new();
    };
    let passages: Vec<Passage> = entries
        .into_iter()
        .filter_map(|entry| {
            use peko_session::events::MessageSource;
            use peko_session::jsonl::NormalizedEntry as E;
            let (who, text) = match entry {
                E::UserMessage {
                    content, source, ..
                } if source == MessageSource::User && !is_runtime_text(&content) => {
                    ("user", content)
                }
                E::AssistantMessage { content, .. } => ("assistant", content),
                E::Compaction { summary, .. } => ("earlier summary", summary),
                _ => return None,
            };
            Some(Passage::new(who, text))
        })
        .collect();
    best_excerpts(claim, &passages, EXCERPT_BYTES_PER_SOURCE)
}

/// [`source_excerpt`] for a channel: `event` and the two posts on either
/// side, else the posts sharing the most words with `claim`, the
/// owner's first. Posts are labelled `[<event>] <author>`, the owner's
/// with `(owner)`. `None` when the channel cannot be read.
async fn channel_excerpt(
    principal: &Principal,
    channels: Option<&Arc<dyn peko_channel::ChannelPort>>,
    channel: &str,
    event: Option<&str>,
    claim: &str,
) -> Option<String> {
    use crate::security::memory_gate::{
        best_excerpts, clip, Passage, EXCERPT_BYTES_PER_SOURCE, PASSAGE_BYTES,
    };
    let port = channels?;
    let id = peko_channel::ChannelId(channel.to_string());
    let events = port
        .peek_with_ids(&id, &peko_channel::Checkpoint::default())
        .await
        .ok()?;
    let owner = principal.config.read().await.owner.clone();
    let keys = crate::security::actor_keys(Some(&**port));
    // (event id, passage)
    let posts: Vec<(String, Passage)> = events
        .into_iter()
        .filter_map(|(id, event)| match event {
            peko_protocol::channel::ChannelEvent::Posted {
                author,
                text,
                react: None,
                ..
            } => {
                let by_owner = author
                    .parse::<ActorRef>()
                    .is_ok_and(|actor| keys.same_actor(&actor, &owner));
                let label = if by_owner {
                    format!("[{id}] {author} (owner)")
                } else {
                    format!("[{id}] {author}")
                };
                Some((id, Passage::new(label, text).first(by_owner)))
            }
            _ => None,
        })
        .collect();
    if let Some(at) = event.and_then(|e| posts.iter().position(|(id, _)| id == e)) {
        let window = &posts[at.saturating_sub(2)..(at + 3).min(posts.len())];
        let text: Vec<String> = window
            .iter()
            .map(|(_, p)| clip(&format!("{}: {}", p.label, p.text), PASSAGE_BYTES))
            .collect();
        return Some(clip(&text.join("\n"), EXCERPT_BYTES_PER_SOURCE));
    }
    let passages: Vec<Passage> = posts.into_iter().map(|(_, passage)| passage).collect();
    Some(best_excerpts(claim, &passages, EXCERPT_BYTES_PER_SOURCE))
}

/// The owner's decision on a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Run it; with `always`, also add an always-allow rule for the
    /// requester to `POLICY.md`.
    Approve {
        always: bool,
    },
    Deny,
}

/// The requests waiting for the owner, oldest first.
#[must_use]
pub fn pending_requests(principal: &Principal) -> Vec<ApprovalRecord> {
    let mut pending = pending_records(&approvals_dir(principal));
    pending.sort_by_key(|r| r.created_at);
    pending
}

/// The pseudo-tool of a contact's device list starting over (ADR-111 D4).
const RESET_REQUEST: &str = "peko.devices_reset";
/// The pseudo-tool of an owner change's request (ADR-109 D5).
const OWNER_CHANGE_REQUEST: &str = "peko.owner_change";
/// The pseudo-tool of a peko key change's request (ADR-110 D4).
const KEY_CHANGE_REQUEST: &str = "peko.key_change";
/// The pseudo-tool of a group whose wake limit holds posts (ADR-128 D6).
const WAKE_LIMIT_REQUEST: &str = "peko.wake_limit";
/// The pseudo-tool of a stop the peko made, for its owner's review (ADR-133 D5).
const VISITOR_BLOCK_REQUEST: &str = "peko.visitor_block";
/// The pseudo-tool of a visitor whose budget is spent (ADR-141 D8).
const VISITOR_BUDGET_REQUEST: &str = "peko.visitor_budget";
/// What the owner already had said to the person `stamp` is for, in
/// their conversation ([`crate::principal::owner_word`]).
async fn owner_said_here(
    manager: &PrincipalManager,
    principal: &Principal,
    stamp: &ActingFor,
) -> Vec<String> {
    match (manager.channel_port(), stamp.compartment.channel()) {
        (Some(port), Some(channel)) => {
            crate::principal::owner_word::said_here(&port, &principal.id.0, channel).await
        }
        _ => Vec::new(),
    }
}

/// The pseudo-tool of a limit of the visitor door that was reached
/// (ADR-146 D5).
const VISITOR_LIMIT_REQUEST: &str = "peko.visitor_limit";
/// Ids of visitor-budget requests start with this.
pub const BUDGET_REQUEST_ID_PREFIX: &str = "apr_budget_";

/// The id of the owner's request about `actor`'s spent budget.
fn budget_request_id(actor: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(actor.as_bytes());
    let hex = digest[..8].iter().fold(String::new(), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    });
    format!("{BUDGET_REQUEST_ID_PREFIX}{hex}")
}

/// The visitors whose budget stopped a conversation and whom the owner
/// has not answered (ADR-141 D8), one request per visitor: approving lets
/// them spend as much again this period, and their conversations go on.
fn budget_records(manager: &PrincipalManager, principal: &Principal) -> Vec<ApprovalRecord> {
    use crate::common::disruption::VISITOR_BUDGET;
    let now = Utc::now();
    let mut by_actor: std::collections::BTreeMap<
        String,
        Vec<crate::principal::parking::ParkedRun>,
    > = std::collections::BTreeMap::new();
    for run in principal.parking.all() {
        if run.kind != VISITOR_BUDGET || run.declined || run.next_attempt_at <= now {
            continue;
        }
        if let Some(actor) = run.actor.clone() {
            by_actor.entry(actor).or_default().push(run);
        }
    }
    by_actor
        .into_iter()
        .map(|(actor, runs)| {
            let first = &runs[0];
            let budget = budget_of(manager, principal, &actor, first.conversation.as_deref());
            let amount = budget.map_or_else(
                || "its budget".to_string(),
                |b| b.words(),
            );
            let until = first.next_attempt_at;
            let reason = format!(
                "{actor} reached what they may spend through your peko ({amount}). Their \
                 conversation waits until {}. Approve to let them spend as much again now; deny \
                 and it waits. Change the budget with `peko access` or by telling your peko.",
                until.format("%Y-%m-%d %H:%M UTC")
            );
            let call = GatedCall {
                principal_id: principal.id.0.clone(),
                principal_name: None,
                session_id: None,
                agent_id: None,
                workspace: None,
                stamp: ActingFor {
                    origin_actor: None,
                    actor: "runtime".into(),
                    name: Some("Peko".into()),
                    trust: peko_tools_core::Trust::Owner,
                    compartment: peko_tools_core::Compartment::Internal,
                    origin: Origin::Runtime,
                    owner_request: false,
                },
                tool_name: VISITOR_BUDGET_REQUEST.to_string(),
                params: serde_json::json!({
                    "actor": actor,
                    "budget": budget.map(|b| b.to_string()),
                    "amount": amount,
                    "until": until.to_rfc3339(),
                    "conversations": runs.iter().filter_map(|r| r.conversation.clone()).collect::<Vec<_>>(),
                }),
                call_id: None,
            };
            ApprovalRecord {
                id: budget_request_id(&actor),
                digest: call.digest(),
                call,
                reason,
                created_at: runs.iter().map(|r| r.since).min().unwrap_or(now),
                expires_at: until,
                status: ApprovalStatus::Pending,
                grant: None,
            }
        })
        .collect()
}

/// The budget `principal`'s access matrix gives `actor` there.
fn budget_of(
    manager: &PrincipalManager,
    principal: &Principal,
    actor: &str,
    conversation: Option<&str>,
) -> Option<crate::security::matrix::Budget> {
    crate::usage::budget::VisitorBudgetGate {
        log: Arc::clone(manager.usage_log()),
        workspace: principal.workspace_path.clone(),
        peko: principal.id.0.clone(),
        actor: actor.to_string(),
        conversation: conversation.map(str::to_string),
        port: manager.channel_port(),
    }
    .budget()
}

/// The limits of the visitor door that `principal`'s website visitors
/// reached and its owner has not answered (ADR-146 D5), one request per
/// limit: approving allows as much again until the period ends.
fn web_limit_records(principal: &Principal) -> Vec<ApprovalRecord> {
    use crate::principal::web_visitors::{self, Limit};
    let now = Utc::now();
    web_visitors::pending(&principal.id.0, now)
        .into_iter()
        .map(|reached| {
            let reason = match reached.limit {
                Limit::Budget => format!(
                    "Your website's visitors together reached what they may spend through your \
                     peko ({}). New messages from the website wait until {}. Approve to let them \
                     spend as much again now; deny and they wait. Change it for good by telling \
                     your peko (`budget_all`).",
                    reached.amount,
                    reached.until.format("%Y-%m-%d %H:%M UTC")
                ),
                Limit::NewVisitors => format!(
                    "Your website reached its limit of new visitors ({}). People who have not \
                     written before wait until {}. Approve to let as many again in today; deny \
                     and they wait. Change it for good by telling your peko (`new_visitors`).",
                    reached.amount,
                    reached.until.format("%Y-%m-%d %H:%M UTC")
                ),
            };
            let call = GatedCall {
                principal_id: principal.id.0.clone(),
                principal_name: None,
                session_id: None,
                agent_id: None,
                workspace: None,
                stamp: ActingFor {
                    origin_actor: None,
                    actor: "runtime".into(),
                    name: Some("Peko".into()),
                    trust: peko_tools_core::Trust::Owner,
                    compartment: peko_tools_core::Compartment::Internal,
                    origin: Origin::Runtime,
                    owner_request: false,
                },
                tool_name: VISITOR_LIMIT_REQUEST.to_string(),
                params: serde_json::json!({
                    "limit": reached.limit.as_str(),
                    "amount": reached.amount,
                    "until": reached.until.to_rfc3339(),
                }),
                call_id: None,
            };
            ApprovalRecord {
                id: web_visitors::request_id(reached.limit),
                digest: call.digest(),
                call,
                reason,
                created_at: reached.since,
                expires_at: reached.until,
                status: ApprovalStatus::Pending,
                grant: None,
            }
        })
        .collect()
}

/// The owner's decision on a reached limit of the visitor door.
fn decide_web_limit(
    manager: &PrincipalManager,
    principal: &Principal,
    id: &str,
    decision: Decision,
) -> Result<String> {
    crate::principal::web_visitors::decide(
        manager.usage_log(),
        &principal.id.0,
        &principal.workspace_path,
        id,
        matches!(decision, Decision::Approve { .. }),
        Utc::now(),
    )
    .map_err(|e| anyhow::anyhow!(e))
}

/// The owner's decision on a visitor's spent budget (ADR-141 D8).
fn decide_budget(
    manager: &PrincipalManager,
    principal: &Principal,
    id: &str,
    decision: Decision,
) -> Result<String> {
    let now = Utc::now();
    let runs: Vec<_> = principal
        .parking
        .all()
        .into_iter()
        .filter(|run| {
            run.kind == crate::common::disruption::VISITOR_BUDGET
                && run
                    .actor
                    .as_deref()
                    .is_some_and(|a| budget_request_id(a) == id)
        })
        .collect();
    let actor = runs
        .first()
        .and_then(|r| r.actor.clone())
        .with_context(|| format!("no request {id}"))?;
    let sessions: Vec<String> = runs.iter().map(|r| r.session_id.clone()).collect();
    Ok(match decision {
        Decision::Approve { .. } => {
            let budget = budget_of(manager, principal, &actor, runs[0].conversation.as_deref())
                .context("they have no budget now; their conversation continues as it is")?;
            manager
                .usage_log()
                .allow_more(&principal.id.0, &actor, budget, now);
            principal.parking.budget_allowed(&sessions, now);
            format!(
                "{actor} may spend {} more this {}; their conversation continues.",
                budget.amount_words(),
                budget.per.as_str()
            )
        }
        Decision::Deny => {
            principal.parking.budget_declined(&sessions);
            format!(
                "{actor}'s conversation waits until {}.",
                runs[0].next_attempt_at.format("%Y-%m-%d %H:%M UTC")
            )
        }
    })
}

/// The stops `principal` made that its owner has not answered (ADR-133
/// D5), as requests: approve keeps one, *always* makes it a block, deny
/// lifts it.
fn stop_records(principal: &Principal) -> Vec<ApprovalRecord> {
    use crate::principal::stops;
    let now = Utc::now();
    stops::unreviewed(&stops::path_for(principal), now)
        .into_iter()
        .map(|stop| {
            let held = if stop.held == 0 {
                String::new()
            } else {
                format!(" {} message(s) from them were held since.", stop.held)
            };
            let reason = format!(
                "Your peko stopped {} {}: “{}”.{held} Approve to keep it, always to stop them until you lift it, deny to lift it now. `peko blocks` lists who is stopped.",
                stop.shown(),
                stop.until_text(),
                stop.reason
            );
            let call = GatedCall {
                principal_id: principal.id.0.clone(),
                principal_name: None,
                session_id: None,
                agent_id: None,
                workspace: None,
                stamp: ActingFor { origin_actor: None,
                    actor: "runtime".into(),
                    name: Some("Peko".into()),
                    trust: peko_tools_core::Trust::Owner,
                    compartment: peko_tools_core::Compartment::Internal,
                    origin: Origin::Runtime,
                    owner_request: false,
                },
                tool_name: VISITOR_BLOCK_REQUEST.to_string(),
                params: serde_json::json!({
                    "actor": stop.actor,
                    "name": stop.name,
                    "reason": stop.reason,
                    "until": stop.until,
                    "conversation": stop.conversation,
                    "held": stop.held,
                }),
                call_id: None,
            };
            ApprovalRecord {
                id: stop.request_id(),
                digest: call.digest(),
                call,
                reason,
                created_at: stop.at,
                // Waits until answered; a timeout's card goes when it ends.
                expires_at: stop.until.unwrap_or(now + chrono::Duration::days(30)),
                status: ApprovalStatus::Pending,
                grant: None,
            }
        })
        .collect()
}

const ACCESS_REQUEST: &str = "peko.access";

/// Changes to the access matrix waiting for the owner (ADR-134 D11): the
/// owner's own risky or held changes, hand edits that widen someone's
/// reach, and requests for more, as cards.
fn access_records(principal: &Principal) -> Vec<ApprovalRecord> {
    use crate::security::access_edit;
    let path = access_edit::local_file(&principal.memory.sessions_dir(), access_edit::PENDING_FILE);
    let now = Utc::now();
    // An edit of the file made since anything last asked has its card too,
    // and one taken back has none.
    let _ = crate::security::access::Access::load(&principal.workspace_path);
    access_edit::pending(&path)
        .into_iter()
        .map(|item| {
            let mut reason = match item.kind {
                access_edit::PendingKind::Request => format!(
                    "{} asks for this: “{}”. Allow adds it to their column; Deny leaves it.",
                    item.by_name.as_deref().unwrap_or(&item.by),
                    item.why
                ),
                access_edit::PendingKind::Change | access_edit::PendingKind::Undo => format!(
                    "Held because {}. Confirm applies it; Deny drops it.",
                    item.why
                ),
                access_edit::PendingKind::HandEdit => {
                    "ACCESS.toml was edited outside Peko and the edit widens someone's reach. \
                     Confirm keeps it; Deny goes back to the last copy."
                        .to_string()
                }
                access_edit::PendingKind::Hook => format!(
                    "Your peko wrote a hook, held because {}. Confirm loads it; Deny leaves it \
                     written but not loaded.",
                    item.why
                ),
            };
            for risk in &item.risks {
                reason.push(' ');
                reason.push_str(risk);
            }
            let call = GatedCall {
                principal_id: principal.id.0.clone(),
                principal_name: None,
                session_id: None,
                agent_id: None,
                workspace: None,
                stamp: ActingFor {
                    origin_actor: None,
                    actor: item.by.clone(),
                    name: item.by_name.clone(),
                    trust: peko_tools_core::Trust::Owner,
                    compartment: peko_tools_core::Compartment::Internal,
                    origin: Origin::Runtime,
                    owner_request: false,
                },
                tool_name: ACCESS_REQUEST.to_string(),
                params: serde_json::json!({
                    "kind": item.kind,
                    "summary": item.summary,
                    "risks": item.risks,
                    "conversation": item.conversation,
                }),
                call_id: None,
            };
            ApprovalRecord {
                id: item.id.clone(),
                digest: call.digest(),
                call,
                reason,
                created_at: item.at,
                expires_at: now + chrono::Duration::days(30),
                status: ApprovalStatus::Pending,
                grant: None,
            }
        })
        .collect()
}

/// The owner's answer on an access card (ADR-134 D11). A card whose answer
/// could not be carried out goes on waiting.
fn decide_access(principal: &Principal, id: &str, decision: Decision) -> Result<String> {
    use crate::security::access_edit::{self, PendingKind};
    let sessions = principal.memory.sessions_dir();
    let path = access_edit::local_file(&sessions, access_edit::PENDING_FILE);
    let mut item = access_edit::take(&path, id).map_err(anyhow::Error::msg)?;
    let answered = answer_access(principal, &mut item, decision);
    // A hand edit has a new card from the file as it is, and an undo whose
    // change is no longer the last has nothing to take back.
    let moot = match (&item.kind, &item.text) {
        (PendingKind::HandEdit, _) => true,
        (PendingKind::Undo, Some(change)) => {
            let log = access_edit::local_file(&sessions, access_edit::LOG_FILE);
            access_edit::ready(&principal.workspace_path, sessions.parent()).is_ok()
                && access_edit::undoable(&principal.workspace_path, &log, Some(change)).is_err()
        }
        _ => false,
    };
    if answered.is_err() && !moot {
        if let Err(e) = access_edit::hold(&path, item) {
            tracing::error!("an access card was not put back: {e}");
        }
    }
    answered
}

fn answer_access(
    principal: &Principal,
    item: &mut crate::security::access_edit::Pending,
    decision: Decision,
) -> Result<String> {
    use crate::security::{access, access_edit};
    let sessions = principal.memory.sessions_dir();
    let workspace = &principal.workspace_path;
    // ADR-143 D12: a hook waits until the owner confirms it.
    if item.kind == access_edit::PendingKind::Hook {
        let hook = item.text.clone().unwrap_or_default();
        if matches!(decision, Decision::Deny) {
            return Ok(format!(
                "Hook `{hook}` stays written but not loaded. Change it by hand, or tell your peko."
            ));
        }
        crate::principal::turn_hooks::set_pending(&sessions, &hook, None).map_err(|e| {
            anyhow::anyhow!(
                "Hook `{hook}` still waits, because the confirmation was not saved: {e}"
            )
        })?;
        return Ok(format!("Hook `{hook}` loads from the next turn."));
    }
    if matches!(decision, Decision::Deny) {
        if item.kind == access_edit::PendingKind::HandEdit {
            access_edit::refuse_hand_edit(&sessions, workspace).map_err(anyhow::Error::msg)?;
        }
        return Ok(format!("Left as it was: {}.", item.summary));
    }
    if item.kind == access_edit::PendingKind::HandEdit {
        access_edit::accept_hand_edit(&sessions, workspace, item).map_err(anyhow::Error::msg)?;
        return Ok(format!("Kept your edit: {}.", item.summary));
    }
    access_edit::ready(workspace, sessions.parent()).map_err(anyhow::Error::msg)?;
    if let (access_edit::PendingKind::Undo, Some(change)) = (&item.kind, &item.text) {
        let log = access_edit::local_file(&sessions, access_edit::LOG_FILE);
        access_edit::undo(workspace, &log, Some(change)).map_err(anyhow::Error::msg)?;
        return Ok(format!("Done: {}.", item.summary));
    }
    let before = access_edit::current_text(workspace);
    let rules = access::Access::parse_at(&before, workspace)
        .map_err(anyhow::Error::msg)?
        .matrix;
    let same = access_edit::same_actor_at(workspace);
    let changes = access_edit::by_own_address(&rules, item.changes.clone(), &same);
    let after = match &item.kind {
        // What the asker's own column would otherwise open of what others
        // keep back stays back, as with *Always*.
        access_edit::PendingKind::Request => match changes.as_slice() {
            [access_edit::Change::Cell {
                column: access_edit::Target::Actor(actor),
                resource,
                cell: Some(cell),
                ..
            }] => access_edit::give(&before, workspace, actor, &same, resource, *cell),
            changes => access_edit::apply(&before, changes),
        },
        _ => access_edit::apply(&before, &changes),
    }
    .map_err(anyhow::Error::msg)?;
    // The file may have changed since the card was made. A yes is to what
    // the card said, so where the change does more now it is asked again.
    let then = access::Access::parse(&after)
        .map_err(anyhow::Error::msg)?
        .matrix;
    let name = |t: &access_edit::Target| t.describe();
    let judged = access_edit::judge(&rules, &then, &changes, &name, &same);
    let said = |row: &String| item.summary.contains(&format!("`{row}`"));
    if !judged.risks.iter().all(|risk| item.risks.contains(risk)) || !judged.also.iter().all(said) {
        item.summary = access_edit::summary(&changes, &judged, &name);
        item.risks = judged.risks;
        item.changes = changes;
        item.id.clear();
        anyhow::bail!(
            "ACCESS.toml has changed since this card was made and the change would do more now, \
             so nothing was changed. A new card says what: {}",
            item.summary
        );
    }
    let touched: Vec<String> = changes
        .iter()
        .flat_map(access_edit::Change::touched)
        .collect();
    let applied = access_edit::write_with(
        workspace,
        &access_edit::local_file(&sessions, access_edit::LOG_FILE),
        "owner",
        &item.summary,
        &before,
        &after,
        item.words.as_deref(),
        &touched,
    )
    .map_err(anyhow::Error::msg)?;
    Ok(format!(
        "Done: {}. `peko access <peko> undo {applied}` takes it back.",
        item.summary
    ))
}

/// The owner's answer on a stop's card (ADR-133 D5).
fn decide_stop(principal: &Principal, id: &str, decision: Decision) -> Result<String> {
    use crate::principal::stops::{self, Review};
    let review = match decision {
        Decision::Approve { always: false } => Review::Keep,
        Decision::Approve { always: true } => Review::Block,
        Decision::Deny => Review::Lift,
    };
    let stop = stops::review(&stops::path_for(principal), id, review, Utc::now())
        .context("the stop was not changed")?
        .with_context(|| format!("no request {id}"))?;
    Ok(match review {
        Review::Keep => format!("{} stays stopped {}.", stop.shown(), stop.until_text()),
        Review::Block => format!("{} is stopped until you lift it.", stop.shown()),
        Review::Lift => format!(
            "{} can talk to your peko again; it will be told you lifted the stop.",
            stop.shown()
        ),
    })
}

/// The groups where `principal`'s limit of wakes by other pekos holds
/// posts and the owner has not answered yet (ADR-128 D6), as requests:
/// approving lets the peko continue.
fn wake_limit_records(principal: &Principal) -> Vec<ApprovalRecord> {
    use crate::principal::group_wakes;
    let now = Utc::now();
    group_wakes::all(&group_wakes::dir_for(principal), now)
        .into_iter()
        .filter(|(_, status)| status.asks_owner)
        .map(|(_, status)| {
            let frees = match status.room {
                group_wakes::Room::At(at) => format!("until {}", at.format("%H:%M UTC")),
                group_wakes::Room::Never => "until you raise the limit".to_string(),
                group_wakes::Room::Now => "a moment".to_string(),
            };
            let reason = format!(
                "Other pekos may wake it {} times an hour and {} a day in this group, so that \
                 pekos cannot keep each other going unseen. Approve to let it continue now \
                 (always: no limit in this group). Deny and the posts wait {frees}. People \
                 can always reach it. `peko channel wakes` changes the limits.",
                status.per_hour, status.per_day
            );
            let call = GatedCall {
                principal_id: principal.id.0.clone(),
                principal_name: None,
                session_id: None,
                agent_id: None,
                workspace: None,
                stamp: ActingFor {
                    origin_actor: None,
                    actor: "runtime".into(),
                    name: Some("Peko".into()),
                    trust: peko_tools_core::Trust::Owner,
                    compartment: peko_tools_core::Compartment::Internal,
                    origin: Origin::Runtime,
                    owner_request: false,
                },
                tool_name: WAKE_LIMIT_REQUEST.to_string(),
                params: serde_json::json!({
                    "channel": status.channel,
                    "held": status.held,
                    "limit": status.limit_reached(),
                }),
                call_id: None,
            };
            ApprovalRecord {
                id: status.request_id(),
                digest: call.digest(),
                call,
                reason,
                created_at: status.held_since.unwrap_or(now),
                // Waits until decided, or until the limit frees up.
                expires_at: now + chrono::Duration::days(1),
                status: ApprovalStatus::Pending,
                grant: None,
            }
        })
        .collect()
}

/// The owner's decision on a group's held posts (ADR-128 D6): approved,
/// what the peko spent is forgotten and the held posts reach it at once
/// (with *always*, the group's limits are lifted too); denied, they keep
/// waiting for the limit and the request is not shown again for them.
fn decide_wake_limit(principal: &Principal, id: &str, decision: Decision) -> Result<String> {
    use crate::principal::group_wakes::{self, Limit};
    let now = Utc::now();
    let (book, status) = group_wakes::all(&group_wakes::dir_for(principal), now)
        .into_iter()
        .find(|(_, status)| status.request_id() == id)
        .with_context(|| format!("no request {id}"))?;
    Ok(match decision {
        Decision::Approve { always } => {
            if always {
                book.set_limits(now, Some(Limit::None), Some(Limit::None));
            }
            book.reset(now);
            let lifted = if always {
                " Other pekos' wakes are no longer limited there."
            } else {
                ""
            };
            format!(
                "It continues in {}: the {} posts held there reach it now.{lifted}",
                status.channel, status.held
            )
        }
        Decision::Deny => {
            book.dismiss(now);
            format!(
                "The {} posts held in {} wait for the limit to free up.",
                status.held, status.channel
            )
        }
    })
}

/// The requests waiting for the owner of `principal`, with the owner
/// changes, peko key changes and contacts' device resets waiting for them
/// (ADR-109 D5, ADR-110 D4, ADR-111 D4), oldest first. `person` is who
/// asks from another computer (`None`: the local user, whom the caller
/// checked owns `principal`); those are shown only to this computer's own
/// account.
pub async fn pending_requests_for_owner(
    manager: &PrincipalManager,
    principal: &Principal,
    person: Option<&str>,
) -> Vec<ApprovalRecord> {
    let mut out = pending_requests(principal);
    out.extend(wake_limit_records(principal));
    out.extend(stop_records(principal));
    out.extend(budget_records(manager, principal));
    out.extend(web_limit_records(principal));
    out.extend(access_records(principal));
    out.sort_by_key(|r| r.created_at);
    let Some(account) = manager.local_account().await else {
        return out;
    };
    if person.is_some_and(|p| p != format!("user:hub:{account}")) {
        return out;
    }
    let computers = manager.own_computers();
    for change in computers.owner_changes_for(&account, &principal.id.0) {
        out.push(hub_claim_record(
            &principal.id.0,
            &account,
            change.request_id(),
            OWNER_CHANGE_REQUEST,
            serde_json::json!({ "owner": format!("user:hub:{}", change.owner_id) }),
            change.reported_at,
            "A transfer was accepted on PekoHub with your sign-in. If you did not give it \
             away, deny: it stays yours, and stays off PekoHub until you sort it out there.",
        ));
    }
    // ADR-111 D4: a contact's devices that start over.
    for reset in manager.device_lists().pending_resets() {
        out.push(hub_claim_record(
            &principal.id.0,
            &account,
            reset.request_id(),
            RESET_REQUEST,
            serde_json::json!({ "account": reset.account }),
            reset.reported_at,
            "PekoHub shows a new list of devices for this person, started from a device \
             that was never on their old one. That happens when someone loses every device \
             and sets Peko up again. Approve only if they told you so; until then nothing \
             goes to their new devices.",
        ));
    }
    // ADR-110 D4: a peko PekoHub now names with another key.
    for change in manager.peko_keys().pending() {
        out.push(hub_claim_record(
            &principal.id.0,
            &account,
            change.request_id(),
            KEY_CHANGE_REQUEST,
            serde_json::json!({
                "peko": change.name.clone().unwrap_or_else(|| change.hub_id.clone()),
                "hub_id": change.hub_id,
                "pinned": change.pinned,
                "offered": change.offered,
            }),
            change.reported_at,
            "PekoHub says this peko has a new identity since you last talked. A peko keeps its \
             identity when it moves to another computer, so approve only if its owner told you \
             they set it up again; until then nothing goes to it.",
        ));
    }
    out.sort_by_key(|r| r.created_at);
    out
}

/// An approval record for something PekoHub claims (ADR-109): never
/// stored with the peko's requests, decided by [`decide_hub_claim`].
fn hub_claim_record(
    principal_id: &str,
    account: &str,
    id: String,
    tool: &str,
    params: serde_json::Value,
    created_at: DateTime<Utc>,
    reason: &str,
) -> ApprovalRecord {
    let call = GatedCall {
        principal_id: principal_id.to_string(),
        principal_name: None,
        session_id: None,
        agent_id: None,
        workspace: None,
        stamp: ActingFor {
            origin_actor: None,
            actor: format!("user:hub:{account}"),
            name: Some("PekoHub".into()),
            trust: peko_tools_core::Trust::Owner,
            compartment: peko_tools_core::Compartment::Internal,
            origin: Origin::Runtime,
            owner_request: false,
        },
        tool_name: tool.to_string(),
        params,
        call_id: None,
    };
    ApprovalRecord {
        id,
        digest: call.digest(),
        call,
        reason: reason.to_string(),
        created_at,
        // Waits until decided.
        expires_at: Utc::now() + chrono::Duration::days(1),
        status: ApprovalStatus::Pending,
        grant: None,
    }
}

fn is_hub_claim(id: &str) -> bool {
    use crate::security::computers::OWNER_CHANGE_ID_PREFIX;
    use crate::security::device_list::RESET_ID_PREFIX;
    use crate::security::peko_keys::KEY_CHANGE_ID_PREFIX;
    id.starts_with(RESET_ID_PREFIX)
        || id.starts_with(OWNER_CHANGE_ID_PREFIX)
        || id.starts_with(KEY_CHANGE_ID_PREFIX)
}

/// The owner's decision on something PekoHub claims, made from a peko's
/// approvals (ADR-109 D5, ADR-110 D4, ADR-111 D4). Approved once, never
/// *always*.
async fn decide_hub_claim(
    manager: &Arc<PrincipalManager>,
    _principal: &Arc<Principal>,
    id: &str,
    decision: Decision,
    via: Option<&str>,
) -> Result<String> {
    if matches!(decision, Decision::Approve { always: true }) {
        anyhow::bail!("Request {id} is approved once, never always; approve it without always.");
    }
    decide_account_claim(
        manager,
        id,
        matches!(decision, Decision::Approve { .. }),
        via.unwrap_or("local"),
    )
    .await
}

/// What waits for this computer's owner about their account rather than
/// one peko's run (ADR-111 D6): owner changes, pekos' new identities, and
/// contacts' devices that start over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityRequest {
    pub id: String,
    /// `owner_change`, `key_change` or `devices_reset`.
    pub kind: String,
    pub summary: String,
    pub reason: String,
    /// The peko an owner change is about.
    pub peko: Option<String>,
    pub created_at: DateTime<Utc>,
    /// ADR-112: the code of the identity it asks you to trust (a peko's
    /// new key, a contact's new device list), to compare with its owner's.
    pub code: Option<String>,
    /// ADR-112: a key change's code for the key trusted until now.
    pub pinned_code: Option<String>,
}

/// An identity's code (ADR-112) and whose it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityCode {
    /// The peko's or person's name, when known.
    pub name: Option<String>,
    pub code: String,
}

/// The code of `of` as this computer holds it (ADR-112):
///
/// - `account`: this computer's own account (its device list, once held);
/// - `user:hub:<id>`: a person, by the device list held for them;
/// - `peko:hub:<id>`: a peko, by its key here (one of yours) or the key
///   pinned when it was met;
/// - anything else: one of your pekos, by name or local id.
///
/// `None` when this computer holds no identity for it yet.
pub async fn identity_code(manager: &PrincipalManager, of: &str) -> Option<IdentityCode> {
    use crate::security::identity_code::{code_of, Identity};
    let person = |account: &str| {
        manager
            .device_lists()
            .list(account)
            .map(|list| IdentityCode {
                name: None,
                code: code_of(Identity::Person(list.genesis())),
            })
    };
    if of == "account" {
        let own = format!("user:hub:{}", manager.local_account().await?);
        return person(&own);
    }
    if of.starts_with("user:hub:") {
        return person(of);
    }
    let principals = manager.list_all().await;
    if let Some(hub_id) = of.strip_prefix("peko:hub:") {
        for principal in &principals {
            if manager.hub_id_of(principal).await.as_deref() == Some(hub_id) {
                return Some(IdentityCode {
                    name: Some(principal.config.read().await.name.clone()),
                    code: code_of(Identity::Peko(&principal.did().await.0)),
                });
            }
        }
        return manager.peko_keys().pinned(hub_id).map(|did| IdentityCode {
            name: None,
            code: code_of(Identity::Peko(&did)),
        });
    }
    for principal in &principals {
        let config = principal.config.read().await;
        if config.name == of || principal.id.0 == of {
            let name = config.name.clone();
            drop(config);
            return Some(IdentityCode {
                name: Some(name),
                code: code_of(Identity::Peko(&principal.did().await.0)),
            });
        }
    }
    None
}

/// The codes a waiting request asks the owner to compare (ADR-112): what
/// it would trust, and for a key change what it trusts now.
fn request_codes(manager: &PrincipalManager, id: &str) -> (Option<String>, Option<String>) {
    use crate::security::identity_code::{code_of, Identity};
    if id.starts_with(crate::security::peko_keys::KEY_CHANGE_ID_PREFIX) {
        if let Some(change) = manager
            .peko_keys()
            .pending()
            .into_iter()
            .find(|c| c.request_id() == id)
        {
            return (
                Some(code_of(Identity::Peko(&change.offered))),
                Some(code_of(Identity::Peko(&change.pinned))),
            );
        }
    }
    if id.starts_with(crate::security::device_list::RESET_ID_PREFIX) {
        if let Some(reset) = manager
            .device_lists()
            .pending_resets()
            .into_iter()
            .find(|r| r.request_id() == id)
        {
            let list =
                crate::security::device_list::DeviceList::verify(&reset.account, reset.links);
            if let Ok(list) = list {
                return (Some(code_of(Identity::Person(list.genesis()))), None);
            }
        }
    }
    (None, None)
}

/// Everything [`decide_account_claim`] decides that waits now, each once,
/// oldest first. Empty when this computer is not signed in to PekoHub.
pub async fn security_requests(manager: &PrincipalManager) -> Vec<SecurityRequest> {
    if manager.local_account().await.is_none() {
        return Vec::new();
    }
    let mut out: Vec<SecurityRequest> = Vec::new();
    let mut push = |record: &ApprovalRecord, peko: Option<String>| {
        let Some(kind) = request_kind(record) else {
            return;
        };
        if kind == "owner_task" || out.iter().any(|r| r.id == record.id) {
            return;
        }
        let (code, pinned_code) = request_codes(manager, &record.id);
        out.push(SecurityRequest {
            code,
            pinned_code,
            summary: request_summary(record),
            reason: record.reason.clone(),
            peko: (kind == "owner_change").then_some(peko).flatten(),
            kind,
            id: record.id.clone(),
            created_at: record.created_at,
        });
    };
    let principals = manager.list_all().await;
    for principal in &principals {
        let name = principal.config.read().await.name.clone();
        for record in pending_requests_for_owner(manager, principal, None).await {
            push(&record, Some(name.clone()));
        }
    }
    if principals.is_empty() {
        // A computer with no pekos still has these to decide.
        let account = manager.local_account().await.unwrap_or_default();
        for reset in manager.device_lists().pending_resets() {
            push(
                &hub_claim_record(
                    "",
                    &account,
                    reset.request_id(),
                    RESET_REQUEST,
                    serde_json::json!({ "account": reset.account }),
                    reset.reported_at,
                    "",
                ),
                None,
            );
        }
    }
    out.sort_by_key(|r| r.created_at);
    out
}

/// The owner's decision on an owner change, a peko's new identity, or a
/// contact's device reset, by its id. `via` is where it was made
/// (`local`, a runtime id, `device:<id>`).
///
/// # Errors
///
/// Not signed in to PekoHub, or no such request waits.
pub async fn decide_account_claim(
    manager: &Arc<PrincipalManager>,
    id: &str,
    approve: bool,
    via: &str,
) -> Result<String> {
    use crate::security::computers::Decided;
    use crate::security::device_list::RESET_ID_PREFIX;
    if id.starts_with(crate::security::peko_keys::KEY_CHANGE_ID_PREFIX) {
        return decide_key_change(manager, id, approve, via).await;
    }
    if id.starts_with(RESET_ID_PREFIX) {
        let account = manager
            .device_lists()
            .decide_reset(id, approve)
            .with_context(|| format!("No approval request {id}."))?;
        if let Some(obs) = manager.observability() {
            let _ = obs
                .audit_security(
                    "devices.reset_decided",
                    None,
                    serde_json::json!({ "account": account, "approved": approve, "via": via }),
                )
                .await;
        }
        return Ok(if approve {
            format!("Trusting {account}'s new devices: what you send reaches them now.")
        } else {
            format!("Kept {account}'s old devices: nothing goes to the new ones.")
        });
    }
    let account = manager
        .local_account()
        .await
        .context("This computer is not signed in to PekoHub.")?;
    let computers = manager.own_computers();
    let change = computers
        .take_owner_change(&account, id)
        .with_context(|| format!("No approval request {id}."))?;
    let principal = manager
        .get(peko_subject::PrincipalId(change.local_id.clone()))
        .await
        .with_context(|| format!("The peko {} is no longer here.", change.local_id))?;
    let name = principal.config.read().await.name.clone();
    let reply = if approve {
        let owner = ActorRef::User(peko_subject::Route::hub(&change.owner_id));
        manager
            .update_config(&name, |c| c.owner = owner.clone())
            .await?;
        computers.decided(Decided::OwnerChangeApproved {
            principal_name: name.clone(),
        });
        format!("Handed {name} over to its new owner ({owner}).")
    } else {
        format!("Kept {name}: it stays yours, and stays off PekoHub until you sort it out there.")
    };
    if let Some(obs) = manager.observability() {
        let _ = obs
            .audit_security(
                "principal.owner_change_decided",
                Some(&principal.id.0),
                serde_json::json!({
                    "request_id": id,
                    "subject": change.owner_id,
                    "approved": approve,
                    "via": via,
                }),
            )
            .await;
    }
    Ok(reply)
}

/// The owner's decision on a peko's new key (ADR-110 D4).
async fn decide_key_change(
    manager: &PrincipalManager,
    id: &str,
    approve: bool,
    via: &str,
) -> Result<String> {
    let change = manager.peko_keys().decide(id, approve)?;
    if let Some(obs) = manager.observability() {
        let _ = obs
            .audit_security(
                "peko.key_change_decided",
                None,
                serde_json::json!({
                    "hub_id": change.hub_id,
                    "pinned": change.pinned,
                    "offered": change.offered,
                    "approved": approve,
                    "via": via,
                }),
            )
            .await;
    }
    let name = change.name.unwrap_or(change.hub_id);
    Ok(if approve {
        format!("Approved {name}'s new identity: what you send reaches it again.")
    } else {
        format!("Kept {name}'s old identity: nothing goes to the computer PekoHub named.")
    })
}

/// One line on what a request asks: the tool and its target.
#[must_use]
pub fn request_summary(record: &ApprovalRecord) -> String {
    match record.call.tool_name.as_str() {
        "Page" => return "Change a public page".into(),
        RESET_REQUEST => {
            let account = record.call.params["account"].as_str().unwrap_or_default();
            return format!("PekoHub says {account}'s devices were reset. Use the new ones?");
        }
        OWNER_CHANGE_REQUEST => {
            let owner = record.call.params["owner"].as_str().unwrap_or_default();
            return format!("PekoHub says this peko now belongs to {owner}. Hand it over?");
        }
        KEY_CHANGE_REQUEST => {
            let peko = record.call.params["peko"].as_str().unwrap_or_default();
            return format!("PekoHub says {peko} has a new identity. Use it?");
        }
        WAKE_LIMIT_REQUEST => {
            let params = &record.call.params;
            return format!(
                "Other pekos reached the limit of {} in {}: {} posts to this peko wait. Let it \
                 continue?",
                params["limit"].as_str().unwrap_or("its wakes"),
                params["channel"].as_str().unwrap_or_default(),
                params["held"].as_u64().unwrap_or_default(),
            );
        }
        VISITOR_BUDGET_REQUEST => {
            let params = &record.call.params;
            return format!(
                "{} reached what they may spend through this peko ({}). Let them spend as much \
                 again now?",
                params["actor"].as_str().unwrap_or("A visitor"),
                params["amount"].as_str().unwrap_or("its budget"),
            );
        }
        VISITOR_LIMIT_REQUEST => {
            let params = &record.call.params;
            return if params["limit"] == "new_visitors" {
                format!(
                    "Your website reached its limit of new visitors ({}). Let as many again in \
                     today?",
                    params["amount"].as_str().unwrap_or("its limit"),
                )
            } else {
                format!(
                    "Your website's visitors together reached what they may spend through this \
                     peko ({}). Let them spend as much again now?",
                    params["amount"].as_str().unwrap_or("its budget"),
                )
            };
        }
        ACCESS_REQUEST => {
            return record.call.params["summary"]
                .as_str()
                .unwrap_or_default()
                .to_string();
        }
        VISITOR_BLOCK_REQUEST => {
            let params = &record.call.params;
            let who = params["name"]
                .as_str()
                .or(params["actor"].as_str())
                .unwrap_or("someone");
            let how_long = match params["until"].as_str() {
                Some(until) => format!("until {until}"),
                None => "until you decide".to_string(),
            };
            return format!(
                "Your peko stopped {who} {how_long}: “{}”. Keep it?",
                params["reason"].as_str().unwrap_or_default()
            );
        }
        _ => {}
    }
    if is_owner_task(&record.call) {
        // ADR-100 D2: the owner reads the whole brief.
        return owner_task_brief(&record.call);
    }
    summarize(&record.call)
}

/// Who asked, by the name this computer knows them by: the one on the
/// request, else the one in its contacts. `None` when it knows only their
/// address.
pub async fn request_actor_name(
    manager: &PrincipalManager,
    record: &ApprovalRecord,
) -> Option<String> {
    let stamp = &record.call.stamp;
    if stamp.name.is_some() {
        return stamp.name.clone();
    }
    let actor: ActorRef = stamp.actor.parse().ok()?;
    let info = manager.channel_port()?.actor_info(&actor).await;
    // ADR-142 D7: a peko by the name it shows.
    info.display_name
        .or(info.name)
        .filter(|name| *name != stamp.actor)
}

/// The group a stop's card is about (ADR-133 D11): where the peko stopped
/// someone in a group, the owner may also take them out of it there. None
/// for a DM, and for every other request.
#[must_use]
pub fn request_group(record: &ApprovalRecord) -> Option<String> {
    if record.call.tool_name != VISITOR_BLOCK_REQUEST {
        return None;
    }
    let conversation = record.call.params["conversation"].as_str()?;
    peko_channel::ChannelId::parse(conversation)?;
    (!conversation.starts_with("dm_")).then(|| conversation.to_string())
}

/// The request's kind on the wire: `owner_task` for a task handed to the
/// owner (ADR-100), absent for a reviewed call.
#[must_use]
pub fn request_kind(record: &ApprovalRecord) -> Option<String> {
    match record.call.tool_name.as_str() {
        "Page" => return Some("page".into()),
        RESET_REQUEST => return Some("devices_reset".into()),
        OWNER_CHANGE_REQUEST => return Some("owner_change".into()),
        KEY_CHANGE_REQUEST => return Some("key_change".into()),
        WAKE_LIMIT_REQUEST => return Some("wake_limit".into()),
        VISITOR_BLOCK_REQUEST => return Some("visitor_block".into()),
        VISITOR_BUDGET_REQUEST => return Some("visitor_budget".into()),
        VISITOR_LIMIT_REQUEST => return Some("visitor_limit".into()),
        ACCESS_REQUEST => {
            return Some(
                if record.call.params["kind"] == "request" {
                    "access_request"
                } else {
                    "access_change"
                }
                .into(),
            )
        }
        _ => {}
    }
    is_owner_task(&record.call).then(|| "owner_task".to_string())
}

/// Apply the owner's decision on request `id` and say what happened.
/// Called only for the owner's own action — the desktop's buttons or the
/// CLI (IPC `approval_decide`) — never for a message.
pub async fn decide_request(
    manager: &Arc<PrincipalManager>,
    principal: &Arc<Principal>,
    id: &str,
    decision: Decision,
) -> Result<String> {
    decide_request_via(manager, principal, id, decision, None).await
}

/// [`decide_request`] for a decision the owner made on another of their
/// computers (ADR-099 D2): `via` is that computer's runtime, kept in the
/// audit record.
pub async fn decide_request_via(
    manager: &Arc<PrincipalManager>,
    principal: &Arc<Principal>,
    id: &str,
    decision: Decision,
    via: Option<&str>,
) -> Result<String> {
    if is_hub_claim(id) {
        return decide_hub_claim(manager, principal, id, decision, via).await;
    }
    if id.starts_with(crate::principal::group_wakes::REQUEST_ID_PREFIX) {
        return decide_wake_limit(principal, id, decision);
    }
    if id.starts_with(crate::principal::stops::REQUEST_ID_PREFIX) {
        return decide_stop(principal, id, decision);
    }
    if id.starts_with(BUDGET_REQUEST_ID_PREFIX) {
        return decide_budget(manager, principal, id, decision);
    }
    if id.starts_with(crate::principal::web_visitors::REQUEST_ID_PREFIX) {
        return decide_web_limit(manager, principal, id, decision);
    }
    if id.starts_with(crate::security::access_edit::REQUEST_ID_PREFIX) {
        return decide_access(principal, id, decision);
    }
    let dir = approvals_dir(principal);
    // ADR-100 D2: work run as the owner is approved one brief at a time.
    if matches!(decision, Decision::Approve { always: true })
        && load_record(&dir, id)
            .is_some_and(|r| is_owner_task(&r.call) || r.call.tool_name == "Page")
    {
        anyhow::bail!(
            "Request {id} runs as you, so it is approved once, never always; approve it \
             without always."
        );
    }
    // The yes would run the call once and be lost for good: nothing is added
    // to the file while an edit of it waits.
    if matches!(decision, Decision::Approve { always: true })
        && load_record(&dir, id).is_some_and(|r| r.grant.is_some())
    {
        crate::security::access_edit::ready(
            &principal.workspace_path,
            principal.memory.sessions_dir().parent(),
        )
        .map_err(|e| anyhow::anyhow!("Not approved for good: {e}."))?;
    }
    let reply = match decision {
        Decision::Deny => {
            let record = decide(&dir, id, ApprovalStatus::Denied)?;
            notify_requester(manager, &record, "The owner declined this request.").await;
            format!("Denied {id}.")
        }
        Decision::Approve { always } => {
            let record = decide(&dir, id, ApprovalStatus::Approved)?;
            let mut reply = format!("Approved {id}.");
            if always {
                reply.push_str(&remember_allowance(manager, principal, &record));
            }
            // ADR-100 D5: work someone else has done or is doing meanwhile
            // is not done twice.
            let covered = if is_owner_task(&record.call) {
                owner_task_board(manager, principal, &record).await.err()
            } else {
                None
            };
            if let Some(reason) = covered {
                notify_requester(
                    manager,
                    &record,
                    &format!(
                        "The owner approved it, but it did not run: {reason}. That work is \
                         with them; your board item stands until it is released or dropped."
                    ),
                )
                .await;
                reply.push_str(&format!(" It did not run: {reason}."));
            } else {
                match replay(manager, principal, &record).await {
                    Ok(task) if is_owner_task(&record.call) => reply.push_str(&format!(
                        " Running it as you now (task {task}); its report goes back to the \
                         conversation it was asked in."
                    )),
                    Ok(task) => reply.push_str(&format!(
                        " Running it for {} now (task {task}); the result goes back to \
                         their conversation.",
                        record.call.stamp.actor
                    )),
                    Err(e) => reply.push_str(&format!(" It could not be started: {e:#}")),
                }
            }
            reply
        }
    };
    if let Some(record) = load_record(&dir, id) {
        notify_owner_decided(principal, &record).await;
    }
    if let Some(obs) = manager.observability() {
        let _ = obs
            .audit_security(
                "policy.owner_decision",
                None,
                serde_json::json!({
                    "principal_id": principal.id.0,
                    "request_id": id,
                    // ADR-108 D3: a decision made on a paired phone names
                    // the device; one from another computer, its runtime.
                    "via_runtime": via.filter(|v| !v.starts_with("device:")),
                    "via_device": via.and_then(|v| v.strip_prefix("device:")),
                    "decision": match decision {
                        Decision::Approve { always: true } => "approve_always",
                        Decision::Approve { always: false } => "approve",
                        Decision::Deny => "deny",
                    },
                }),
            )
            .await;
    }
    Ok(reply)
}

/// Tell the owner's conversation that a request it announced was decided.
/// The decision is made outside any conversation (the app's buttons, the
/// CLI, another computer); without this note the peko still reads the
/// request as waiting there (2026-11-08 field test: it told its owner two
/// approved requests "are still waiting for you").
async fn notify_owner_decided(principal: &Principal, record: &ApprovalRecord) {
    let Some(messenger) = crate::principal::messenger::global_messenger() else {
        return;
    };
    let Some(note) = decision_note(record) else {
        return;
    };
    for owner in PrincipalPolicyGate::owner_subjects(principal).await {
        let delivered = messenger
            .deliver_note(
                &principal.id.0,
                &owner,
                &note,
                None,
                peko_session::events::MessageSource::Agent,
                Some("approvals"),
            )
            .await;
        if matches!(delivered, Ok(true)) {
            return;
        }
    }
}

/// The note [`notify_owner_decided`] leaves; `None` while pending.
fn decision_note(record: &ApprovalRecord) -> Option<String> {
    let what = if is_owner_task(&record.call) {
        let brief = owner_task_brief(&record.call);
        let first = brief.lines().next().unwrap_or_default();
        let mut short: String = first.chars().take(120).collect();
        if short.len() < brief.len() {
            short.push('…');
        }
        short
    } else {
        summarize(&record.call)
    };
    match record.status {
        ApprovalStatus::Approved => Some(format!(
            "✅ You approved {}: {what}. It is running now; its result goes back to the \
             conversation that asked.",
            record.id
        )),
        ApprovalStatus::Denied => Some(format!(
            "🚫 You denied {}: {what}. Nothing was done.",
            record.id
        )),
        ApprovalStatus::Pending => None,
    }
}

/// Move a pending, unexpired request to `status`.
fn decide(dir: &Path, id: &str, status: ApprovalStatus) -> Result<ApprovalRecord> {
    let mut record =
        load_record(dir, id).ok_or_else(|| anyhow::anyhow!("No approval request {id}."))?;
    anyhow::ensure!(
        record.status == ApprovalStatus::Pending,
        "Request {id} was already decided."
    );
    anyhow::ensure!(record.expires_at > Utc::now(), "Request {id} has expired.");
    record.status = status;
    save_record(dir, &record)?;
    Ok(record)
}

/// Record the owner's *Always*: for a call their `ACCESS.toml` did not
/// list (ADR-113 D10), what it would take is added to the actor's section
/// there; otherwise a rule is appended to the actor's `POLICY.md` section.
fn remember_allowance(
    manager: &PrincipalManager,
    principal: &Principal,
    record: &ApprovalRecord,
) -> String {
    let actor = &record.call.stamp.actor;
    if let Some(grant) = &record.grant {
        let keys = crate::security::shared_actor_keys(manager.channel_port());
        let same_actor = |a: &str, b: &str| crate::security::same_address(&*keys, a, b);
        return match crate::security::access::grant_always(
            &principal.workspace_path,
            actor,
            &same_actor,
            grant,
        ) {
            Ok(()) => format!(
                " Added {} to {actor}'s section of ACCESS.toml.",
                grant.describe()
            ),
            Err(e) => format!(
                " This was allowed once, but ACCESS.toml was not changed: {}.",
                e.trim_end_matches('.')
            ),
        };
    }
    let path = principal.workspace_path.join(policy::POLICY_FILE);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let updated = policy::Policy::with_allowance(&text, actor, &summarize(&record.call));
    match std::fs::write(&path, updated) {
        Ok(()) => format!(" Added an always-allow rule for {actor} to POLICY.md."),
        Err(e) => format!(" POLICY.md could not be updated: {e}."),
    }
}

/// ADR-100 D5: the board item a task handed to the owner serves in its
/// group (its `item`, else the one item the peko is working on). `Err`
/// names what already covers the work: the item is done or someone else's,
/// or an item that looks like the same work is done, under way, or waiting
/// on its own approval since earlier. Otherwise the item is marked `doing`,
/// so a twin approved later on another computer sees it taken.
async fn owner_task_board(
    manager: &PrincipalManager,
    principal: &Principal,
    record: &ApprovalRecord,
) -> std::result::Result<(), String> {
    let Some(channel) = record
        .call
        .stamp
        .compartment
        .channel()
        .and_then(peko_channel::ChannelId::parse)
    else {
        return Ok(());
    };
    let Some(port) = manager.channel_port() else {
        return Ok(());
    };
    let me = ActorRef::from(&principal.id);
    let reference = record.call.params["item"].as_str();
    let served = match port.owner_task_item(&channel, reference, &me).await {
        Ok(Some(served)) => served,
        // The task named its item, and the item is gone from the group's
        // board: the peko dropped it, most often to leave the work to
        // another member that holds the same (live, 2026-11-23: a second
        // branch pushed after otto dropped its duplicate item).
        Ok(None)
            if reference.is_some()
                && port
                    .conversation_kind(&channel)
                    .await
                    .is_ok_and(|kind| kind == peko_channel::ConversationKind::Group) =>
        {
            return Err(format!(
                "its board item #{} is no longer on the board",
                reference.unwrap_or_default()
            ));
        }
        Ok(None) => return Ok(()),
        Err(e) => {
            tracing::warn!(%channel, "owner task: board check failed; running it: {e}");
            return Ok(());
        }
    };
    let mark = |state, note: String| {
        peko_channel::PostMsg::root(String::new()).with_board(
            peko_protocol::channel::BoardOp::Update {
                item: served.item.id.clone(),
                state,
                note: Some(note),
                check_at: None,
            },
        )
    };
    let Some(covered) = served.covered else {
        let update = mark(
            peko_protocol::channel::BoardState::Doing,
            "Approved; running as the owner".into(),
        );
        if let Err(e) = port.post(&channel, &me, update).await {
            tracing::warn!(%channel, "owner task: could not mark its item doing: {e}");
        }
        return Ok(());
    };
    let item = &covered.item;
    let what = format!("#{} \u{201c}{}\u{201d}", item.short_id(), item.title);
    let reason = if covered.done {
        format!("{what} is already done")
    } else {
        let holder = match item.claimant.as_deref().map(str::parse::<ActorRef>) {
            Some(Ok(actor)) => {
                let info = port.actor_info(&actor).await;
                info.name.unwrap_or(info.address)
            }
            _ => "someone else".to_string(),
        };
        format!("{holder} holds {what}")
    };
    // The board says so at once; the item's check-in brings it back to
    // the peko, which drops or releases it. Its own item already done or
    // someone else's is left as it is.
    if served.item.id != item.id {
        let update = mark(
            peko_protocol::channel::BoardState::Blocked,
            format!("Approved, but not run: {reason}"),
        );
        if let Err(e) = port.post(&channel, &me, update).await {
            tracing::warn!(%channel, "owner task: could not note its item: {e}");
        }
    }
    Err(reason)
}

/// Run an approved call as a background task acting for its requester;
/// its completion wakes the session that asked.
async fn replay(
    manager: &Arc<PrincipalManager>,
    principal: &Arc<Principal>,
    record: &ApprovalRecord,
) -> Result<String> {
    let core = manager.tooling();
    let observability = manager
        .observability()
        .unwrap_or_else(|| Arc::new(peko_observability::Observability::new("principal")));
    crate::principal::context::install_principal_tooling(manager, principal, &core, observability)
        .await?;
    let call = &record.call;
    let session = call
        .session_id
        .clone()
        .context("the request has no session to report back to")?;
    let mut stamp = call.stamp.clone();
    stamp.origin = Origin::Approval {
        request_id: record.id.clone(),
    };
    let mut params = call.params.clone();
    if is_owner_task(call) {
        // ADR-100 D3: the brief runs as the owner, in a new session of
        // the owner's own tree, with none of the conversation it was
        // asked in; its report still wakes that conversation.
        // ADR-120 D5: one another peko asked for runs as the owner too,
        // who approved it, not as that peko.
        if crate::security::floor::is_peer_request(&call.stamp) {
            let owner = crate::principal::trust::stamps_for(principal, manager.channel_port())
                .owner_driver()
                .await;
            stamp.actor = owner.actor;
            stamp.name = owner.name;
        }
        stamp.trust = peko_tools_core::Trust::Owner;
        stamp.compartment = peko_tools_core::Compartment::Internal;
        stamp.owner_request = false;
        params = owner_task_params(&params, &conversation_slugs(principal).await);
    }
    let mut context = crate::async_exec::executor::ToolDispatchContext::builder(
        call.tool_name.clone(),
        params,
        session.clone(),
    )
    .for_principal(principal.id.0.clone())
    .with_session_id(session)
    .with_acting_for(stamp);
    context.principal_name = call.principal_name.clone();
    context.agent_id = call.agent_id.clone();
    context.workspace = call.workspace.clone();
    context.parent = Some(peko_tools_core::CallParent::Approval {
        id: record.id.clone(),
        call_id: call.call_id.clone(),
    });
    let config = crate::async_exec::executor::AsyncToolConfig {
        wake_on_completion: true,
        label: Some(format!("approved {}", record.id)),
        principal_id: principal.id.clone(),
        // The result goes to the conversation that asked, an owner task's
        // too, so its runs can read all of it.
        compartment: call.stamp.compartment.clone(),
        ..Default::default()
    };
    let executor = core
        .async_executor_for(&principal.id, manager.shared_inbox_registry())
        .await;
    let receipt = executor.dispatch_tool(&core, context, config).await?;
    Ok(receipt.task_id)
}

/// The slugs of `principal`'s conversation sessions (a group's
/// `group-<slug>`, a DM's `local-user`, …): names an owner task must not
/// take.
async fn conversation_slugs(principal: &Principal) -> Vec<String> {
    peko_session::manager::SessionManager::new()
        .with_sessions_dir_internal(principal.memory.sessions_dir())
        .list_all_sessions(false)
        .await
        .unwrap_or_default()
        .into_iter()
        .filter(|meta| meta.channel_id.is_some())
        .filter_map(|meta| meta.slug)
        .collect()
}

/// The `Agent` call an approved owner task runs: no `as_owner`, and its
/// slug at the top of the owner's tree rather than under the
/// conversation it was asked in. A slug that is a conversation session's
/// (`taken`) gets `-task` added: a peko asked in `group:stats-team` named
/// its task `group-stats-team`, which is the session it was running in,
/// and the approved task could not start (2026-11-26 benchmark run).
fn owner_task_params(params: &serde_json::Value, taken: &[String]) -> serde_json::Value {
    let mut params = params.clone();
    if let Some(map) = params.as_object_mut() {
        map.remove("as_owner");
        map.remove("item");
        let mut slug = map
            .get("path")
            .and_then(|p| p.as_str())
            .map(|p| p.trim_start_matches("sess:"))
            .filter(|p| !p.is_empty() && !p.contains('/'))
            .unwrap_or("owner-task")
            .to_string();
        while taken.contains(&slug) {
            slug.push_str("-task");
        }
        map.insert(
            "path".into(),
            serde_json::Value::String(format!("sess:/{slug}")),
        );
    }
    params
}

/// Leave a note in the requesting session's inbox; it reaches the run at
/// its next turn.
async fn notify_requester(manager: &PrincipalManager, record: &ApprovalRecord, text: &str) {
    let Some(session) = &record.call.session_id else {
        return;
    };
    let note = format!(
        "[runtime] Approval request {} for {}: {text}",
        record.id,
        summarize(&record.call)
    );
    let key = peko_session::inbox_key(&record.call.principal_id, session);
    manager
        .shared_inbox_registry()
        .get_or_create(&key)
        .await
        .push(peko_session::SteeringMessage::new(note).into())
        .await;
}

#[cfg(test)]
mod tests {
    /// An approved owner task never takes a conversation session's name:
    /// a peko asked in `group:stats-team` named its task `group-stats-team`
    /// (the session it ran in) and the approved task could not start.
    #[test]
    fn an_owner_task_does_not_take_a_conversation_sessions_name() {
        let taken = vec!["group-stats-team".to_string(), "local-user".to_string()];
        let path = |slug: &str| {
            super::owner_task_params(
                &serde_json::json!({"as_owner": true, "item": "8af09a", "path": slug, "prompt": "p"}),
                &taken,
            )
        };
        let renamed = path("group-stats-team");
        assert_eq!(renamed["path"], "sess:/group-stats-team-task");
        assert!(renamed.get("as_owner").is_none() && renamed.get("item").is_none());
        assert_eq!(path("run-tests")["path"], "sess:/run-tests");
        assert_eq!(path("")["path"], "sess:/owner-task");
        let both = vec!["x".to_string(), "x-task".to_string()];
        assert_eq!(
            super::owner_task_params(&serde_json::json!({"path": "x"}), &both)["path"],
            "sess:/x-task-task"
        );
    }

    use super::*;
    use peko_tools_core::{Compartment, Trust};

    /// The owner's conversation hears each decision, so the peko never
    /// reads an approved request as still waiting (2026-11-08 field test).
    #[test]
    fn a_decided_request_leaves_a_note_for_the_owners_conversation() {
        let mut record = ApprovalRecord {
            id: "apr_0123456789ab".into(),
            call: call(),
            reason: "unclear".into(),
            created_at: Utc::now(),
            expires_at: Utc::now(),
            status: ApprovalStatus::Pending,
            digest: String::new(),
            grant: None,
        };
        assert_eq!(decision_note(&record), None);
        record.status = ApprovalStatus::Approved;
        let approved = decision_note(&record).unwrap();
        assert!(
            approved.starts_with("✅ You approved apr_0123456789ab"),
            "{approved}"
        );
        record.status = ApprovalStatus::Denied;
        let denied = decision_note(&record).unwrap();
        assert!(
            denied.contains("You denied apr_0123456789ab") && denied.contains("Nothing was done")
        );
        // A task handed to the owner is named by its brief's first line.
        record.call.tool_name = "Agent".into();
        record.call.params = serde_json::json!({"prompt": "Run the tests.\nThen report.", "path": "t", "as_owner": true});
        assert!(decision_note(&record)
            .unwrap()
            .contains(": Run the tests.…"));
    }

    fn call() -> GatedCall {
        GatedCall {
            call_id: None,
            principal_id: "prin_x".into(),
            principal_name: None,
            session_id: Some("s".into()),
            agent_id: None,
            workspace: None,
            stamp: ActingFor {
                origin_actor: None,
                actor: "user:hub:alice".into(),
                name: None,
                trust: Trust::Untrusted,
                compartment: Compartment::Conversation {
                    channel: "dm_a".into(),
                },
                origin: Origin::Ingress { channel: None },
                owner_request: false,
            },
            tool_name: "Read".into(),
            params: serde_json::json!({"file_path": "docs/q3.md"}),
        }
    }

    #[test]
    fn records_are_decided_once_and_never_after_expiry() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let mut record = ApprovalRecord {
            id: "apr_0123456789ab".into(),
            call: call(),
            reason: "unclear".into(),
            created_at: now,
            expires_at: now + chrono::Duration::hours(1),
            status: ApprovalStatus::Pending,
            digest: call().digest(),
            grant: None,
        };
        save_record(dir.path(), &record).unwrap();
        assert_eq!(pending_records(dir.path()).len(), 1);
        let decided = decide(dir.path(), &record.id, ApprovalStatus::Approved).unwrap();
        assert_eq!(decided.status, ApprovalStatus::Approved);
        assert!(decide(dir.path(), &record.id, ApprovalStatus::Denied).is_err());
        assert!(pending_records(dir.path()).is_empty());

        record.id = "apr_ba9876543210".into();
        record.expires_at = now - chrono::Duration::minutes(1);
        save_record(dir.path(), &record).unwrap();
        assert!(decide(dir.path(), &record.id, ApprovalStatus::Approved).is_err());
        assert!(load_record(dir.path(), "../escape").is_none());
    }

    #[test]
    fn long_expired_requests_are_removed_and_recent_ones_kept() {
        let dir = tempfile::tempdir().unwrap();
        let now = Utc::now();
        let save = |id: &str, status, expired_days: i64| {
            let record = ApprovalRecord {
                id: id.into(),
                call: call(),
                reason: "unclear".into(),
                created_at: now - chrono::Duration::days(expired_days + 1),
                expires_at: now - chrono::Duration::days(expired_days),
                status,
                digest: call().digest(),
                grant: None,
            };
            save_record(dir.path(), &record).unwrap();
        };
        save("apr_waiting", ApprovalStatus::Pending, -1);
        save("apr_decided", ApprovalStatus::Approved, 29);
        save("apr_olddecided", ApprovalStatus::Denied, 31);
        save("apr_oldlapsed", ApprovalStatus::Pending, 31);

        let waiting = pending_records(dir.path());
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].id, "apr_waiting");
        assert!(load_record(dir.path(), "apr_waiting").is_some());
        assert!(load_record(dir.path(), "apr_decided").is_some());
        assert!(load_record(dir.path(), "apr_olddecided").is_none());
        assert!(load_record(dir.path(), "apr_oldlapsed").is_none());
    }

    #[test]
    fn summaries_name_the_tool_and_target() {
        assert_eq!(summarize(&call()), "`Read` (file_path=docs/q3.md)");
    }

    /// The owner decides about a group by reading who is meant.
    #[test]
    fn a_channel_calls_summary_names_everyone_it_is_about() {
        let mut call = call();
        call.tool_name = "Channel".into();
        call.params = serde_json::json!({
            "action": "invite", "channel": "group:crew",
            "members": ["principal:local:ada", "user:local:sam"],
        });
        let text = summarize(&call);
        for named in [
            "invite",
            "group:crew",
            "principal:local:ada",
            "user:local:sam",
        ] {
            assert!(text.contains(named), "{named}: {text}");
        }
        call.params = serde_json::json!({
            "action": "remove", "channel": "group:crew", "actor": "visitor:local:v",
        });
        assert!(summarize(&call).contains("visitor:local:v"));
    }
}
