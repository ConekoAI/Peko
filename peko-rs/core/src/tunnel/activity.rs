//! Who is answering, told to the other computers of a conversation
//! (ADR-140 D3).
//!
//! While a peko hosted here answers in a conversation other computers
//! hold a copy of, each of them is sent a sealed
//! `tunnel_channel_activity` frame: when the phase changes (at most once
//! a second), again every [`REPEAT_EVERY`] while the turn runs, and
//! `idle` when it ends. Nothing is queued or resent. A receiver believes
//! a statement only from the computer that hosts the member it names.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ed25519_dalek::SigningKey;
use peko_channel::{AnsweringEntry, AnsweringPhase, ChannelId, ChannelPort};
use peko_subject::{ActorRef, PrincipalId};
use serde::{Deserialize, Serialize};
use tracing::debug;

use super::TunnelChannelPort;
use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};
use crate::tunnel::TunnelMessage;

/// Version tag of an activity statement.
pub const ACTIVITY_VERSION: &str = "peko-channel-activity/1";
/// A phase change is told at most this often.
const TICK: Duration = Duration::from_secs(1);
/// A running turn is told again this often, so the receiver keeps it
/// (`peko_channel::answering::HEARD_FOR`).
const REPEAT_EVERY: Duration = Duration::from_secs(10);
/// A statement older than this is not believed.
const FRESH_FOR_SECS: i64 = 60;

/// What a `tunnel_channel_activity` frame signs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityStatement {
    pub v: String,
    pub runtime_id: String,
    pub channel_id: String,
    /// The peko's signing DID, as the conversation's copies list it.
    pub actor: String,
    /// `thinking`, `working`, `writing` or `idle`.
    pub phase: String,
    /// When the turn began.
    pub since: DateTime<Utc>,
    pub iat: i64,
}

fn phase_word(phase: Option<AnsweringPhase>) -> &'static str {
    match phase {
        Some(AnsweringPhase::Thinking) => "thinking",
        Some(AnsweringPhase::Working) => "working",
        Some(AnsweringPhase::Writing) => "writing",
        None => "idle",
    }
}

/// Sign what `actor` is doing in `channel_id` (`None`: it stopped).
#[must_use]
pub fn sign_activity(
    key: &SigningKey,
    runtime_id: &str,
    channel_id: &str,
    actor: &str,
    phase: Option<AnsweringPhase>,
    since: DateTime<Utc>,
) -> String {
    let payload = ActivityStatement {
        v: ACTIVITY_VERSION.into(),
        runtime_id: runtime_id.into(),
        channel_id: channel_id.into(),
        actor: actor.into(),
        phase: phase_word(phase).into(),
        since,
        iat: Utc::now().timestamp(),
    };
    jws_sign(
        key,
        &serde_json::to_vec(&payload).expect("activity serializes"),
    )
}

/// Check a statement that came from `source`: signed by the runtime it
/// names, which is `source`, and fresh. Returns it with its phase
/// (`None`: idle).
///
/// # Errors
///
/// It is not a statement, `source` did not sign it, or it is stale.
pub fn verify_activity(
    compact: &str,
    source: &str,
) -> Result<(ActivityStatement, Option<AnsweringPhase>), String> {
    let key = did_key_to_verifying_key(source).map_err(|e| format!("{source}: {e}"))?;
    let (_, bytes) = jws_verify(&key, compact).map_err(|e| e.to_string())?;
    let statement: ActivityStatement =
        serde_json::from_slice(&bytes).map_err(|e| format!("activity: {e}"))?;
    if statement.v != ACTIVITY_VERSION {
        return Err(format!("activity version must be {ACTIVITY_VERSION:?}"));
    }
    if statement.runtime_id != source {
        return Err("the statement names another runtime".into());
    }
    if (Utc::now().timestamp() - statement.iat).abs() > FRESH_FOR_SECS {
        return Err("the statement is stale".into());
    }
    let phase = match statement.phase.as_str() {
        "thinking" => Some(AnsweringPhase::Thinking),
        "working" => Some(AnsweringPhase::Working),
        "writing" => Some(AnsweringPhase::Writing),
        "idle" => None,
        other => return Err(format!("unknown phase {other:?}")),
    };
    Ok((statement, phase))
}

impl TunnelChannelPort {
    /// Tell the other computers of each conversation what the pekos
    /// answering here are doing, until the engine stops.
    pub(super) async fn run_activity(self) {
        // What each computer was last told: phase and when.
        let mut told: HashMap<(String, String), (AnsweringPhase, DateTime<Utc>, Instant)> =
            HashMap::new();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // A turn starting or ending is told at once; a phase change
            // waits for the tick.
            tokio::select! {
                _ = tick.tick() => {}
                () = self.answering.changed() => {}
            }
            let running = self.answering.local();
            if running.is_empty() && told.is_empty() {
                continue;
            }
            let mut live: HashSet<(String, String)> = HashSet::new();
            for AnsweringEntry {
                channel,
                actor,
                phase,
                since,
            } in running
            {
                let key = (channel.clone(), actor.clone());
                let due = told.get(&key).is_none_or(|(was, began, at)| {
                    *was != phase || *began != since || at.elapsed() >= REPEAT_EVERY
                });
                if due {
                    self.tell_activity(&channel, &actor, Some(phase), since)
                        .await;
                    told.insert(key.clone(), (phase, since, Instant::now()));
                }
                live.insert(key);
            }
            let ended: Vec<_> = told
                .keys()
                .filter(|key| !live.contains(*key))
                .cloned()
                .collect();
            for key in ended {
                if let Some((_, since, _)) = told.remove(&key) {
                    self.tell_activity(&key.0, &key.1, None, since).await;
                }
            }
        }
    }

    /// Send one statement about the local peko `principal` in `channel`
    /// to each other computer the conversation's posts go to. Best
    /// effort: with no tunnel, no key or no remote member it does nothing.
    pub(super) async fn tell_activity(
        &self,
        channel: &str,
        principal: &str,
        phase: Option<AnsweringPhase>,
        since: DateTime<Utc>,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(channel_id) = ChannelId::parse(channel) else {
            return;
        };
        let Ok(members) = self.local.list_remote_members(&channel_id).await else {
            return;
        };
        if members.is_empty() {
            return;
        }
        let Some(did) = ctx
            .principal_keys
            .did_for_principal(&PrincipalId(principal.to_string()))
            .await
        else {
            return;
        };
        let mut runtimes: HashSet<String> = HashSet::new();
        for member in members {
            let runtime = self
                .linked_runtime(&ctx, &member.principal_id, false)
                .await
                .unwrap_or(member.runtime_id);
            if runtime != ctx.caller_runtime_id {
                runtimes.insert(runtime);
            }
        }
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        for runtime in runtimes {
            if !self.routes_allowed(&channel_id, &runtime).await {
                continue;
            }
            let statement = sign_activity(
                &ctx.signing_key,
                &ctx.caller_runtime_id,
                channel,
                &did,
                phase,
                since,
            );
            let msg = TunnelMessage::TunnelChannelActivity {
                request_id: format!("act_{}", uuid::Uuid::new_v4().simple()),
                source_runtime_id: ctx.caller_runtime_id.clone(),
                recipient_runtime_id: runtime.clone(),
                statement,
            };
            if let Err(e) = handle.send(msg) {
                debug!(recipient = %runtime, "activity not sent: {e}");
            }
        }
    }

    /// Another computer said what a peko it hosts is doing (ADR-140 D3).
    /// Believed only when `source` signed it and hosts that member of
    /// this computer's copy of the conversation.
    pub(crate) async fn on_activity(&self, source: &str, compact: &str) {
        let (statement, phase) = match verify_activity(compact, source) {
            Ok(verified) => verified,
            Err(e) => {
                debug!(runtime = %source, "ignoring activity that does not verify: {e}");
                return;
            }
        };
        let Some(channel) = ChannelId::parse(&statement.channel_id) else {
            return;
        };
        let hosted = match self
            .local
            .is_remote_member(&channel, source, &statement.actor)
            .await
        {
            Ok(true) => true,
            Ok(false) => self.follow_link(&channel, source, &statement.actor).await,
            Err(_) => false,
        };
        if !hosted {
            debug!(
                runtime = %source,
                channel = %statement.channel_id,
                "ignoring activity about a member that computer does not host here"
            );
            return;
        }
        let actor = self
            .local
            .actor_info(&ActorRef::Principal(statement.actor.clone().into()))
            .await
            .address;
        self.answering
            .heard(&statement.channel_id, &actor, phase, statement.since);
    }

    /// Who is answering in the conversations of this computer, each peko
    /// named by its address (ADR-140 D4).
    pub(crate) async fn answering_now(&self) -> Vec<AnsweringEntry> {
        let local: HashSet<(String, String)> = self
            .answering
            .local()
            .into_iter()
            .map(|entry| (entry.channel, entry.actor))
            .collect();
        let mut out = Vec::new();
        for mut entry in self.answering.list() {
            if local.contains(&(entry.channel.clone(), entry.actor.clone())) {
                entry.actor = self
                    .local
                    .actor_info(&ActorRef::Principal(entry.actor.clone().into()))
                    .await
                    .address;
            }
            out.push(entry);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::verifying_key_to_did_key;

    fn key() -> (SigningKey, String) {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let did = verifying_key_to_did_key(&key.verifying_key());
        (key, did)
    }

    #[test]
    fn a_statement_round_trips_with_its_phase() {
        let (key, did) = key();
        let since = Utc::now();
        let compact = sign_activity(
            &key,
            &did,
            "chan_a",
            "did:key:zPeko",
            Some(AnsweringPhase::Working),
            since,
        );
        let (statement, phase) = verify_activity(&compact, &did).unwrap();
        assert_eq!(statement.channel_id, "chan_a");
        assert_eq!(statement.actor, "did:key:zPeko");
        assert_eq!(phase, Some(AnsweringPhase::Working));

        let idle = sign_activity(&key, &did, "chan_a", "did:key:zPeko", None, since);
        assert_eq!(verify_activity(&idle, &did).unwrap().1, None);
    }

    #[test]
    fn a_statement_another_computer_signed_is_refused() {
        let (key, did) = key();
        let other = verifying_key_to_did_key(&SigningKey::from_bytes(&[9u8; 32]).verifying_key());
        let compact = sign_activity(&key, &did, "chan_a", "did:key:zPeko", None, Utc::now());
        assert!(verify_activity(&compact, &other).is_err());
        // Signed by `key` but naming the other runtime.
        let forged = sign_activity(&key, &other, "chan_a", "did:key:zPeko", None, Utc::now());
        assert!(verify_activity(&forged, &did).is_err());
    }

    #[test]
    fn a_stale_statement_is_refused() {
        let (key, did) = key();
        let payload = ActivityStatement {
            v: ACTIVITY_VERSION.into(),
            runtime_id: did.clone(),
            channel_id: "chan_a".into(),
            actor: "did:key:zPeko".into(),
            phase: "thinking".into(),
            since: Utc::now(),
            iat: Utc::now().timestamp() - 600,
        };
        let compact = jws_sign(&key, &serde_json::to_vec(&payload).unwrap());
        assert_eq!(
            verify_activity(&compact, &did).unwrap_err(),
            "the statement is stale"
        );
    }
}
