//! Who is answering, told to the other computers of a conversation
//! (ADR-140 D3).
//!
//! While a peko hosted here answers in a conversation other computers
//! hold a copy of, each of them is sent a sealed
//! `tunnel_channel_activity` frame: when the phase changes (at most once
//! a second), again every [`REPEAT_EVERY`] while the turn runs, and
//! `idle` when it ends. Nothing is queued or resent. A receiver believes
//! a statement only from the computer that hosts the member it names.
//!
//! People typing (ADR-161 D4) go in the same frame as a version-2
//! statement: the person's `user:hub:` address, `writing` or `idle`, and
//! an `issued_ms` that only grows. A receiver believes it only from a
//! computer on that person's device list (ADR-111), and keeps the newest
//! word of each computer.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use ed25519_dalek::SigningKey;
use peko_channel::{AnsweringEntry, AnsweringPhase, ChannelId, ChannelPort, TypingEntry};
use peko_subject::{ActorRef, PrincipalId};
use serde::{Deserialize, Serialize};
use tracing::debug;

use super::TunnelChannelPort;
use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};
use crate::tunnel::TunnelMessage;

/// Version tag of an activity statement.
pub const ACTIVITY_VERSION: &str = "peko-channel-activity/1";
/// Version tag of a statement about a person typing (ADR-161 D4). Older
/// engines refuse it, as they refuse any other version.
pub const PERSON_ACTIVITY_VERSION: &str = "peko-channel-activity/2";
/// A person typing is told again this often (`HEARD_TYPING_FOR` is 10 s).
const PERSON_REPEAT_EVERY: Duration = Duration::from_secs(5);
/// A statement about a person further than this from now, either way,
/// is not believed (ADR-161 D4).
const PERSON_FRESH_MS: i64 = 10_000;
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
    /// Version 2 only (ADR-161 D4): when the statement was made, in UTC
    /// milliseconds, larger than the last one this computer made about
    /// this person in this conversation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issued_ms: Option<i64>,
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
        issued_ms: None,
    };
    jws_sign(
        key,
        &serde_json::to_vec(&payload).expect("activity serializes"),
    )
}

/// Sign that the person `person` (`user:hub:<id>`) is typing in
/// `channel_id` since `since` (`writing`), or stopped (ADR-161 D4).
#[must_use]
pub fn sign_person_activity(
    key: &SigningKey,
    runtime_id: &str,
    channel_id: &str,
    person: &str,
    writing: bool,
    since: DateTime<Utc>,
    issued_ms: i64,
) -> String {
    let payload = ActivityStatement {
        v: PERSON_ACTIVITY_VERSION.into(),
        runtime_id: runtime_id.into(),
        channel_id: channel_id.into(),
        actor: person.into(),
        phase: if writing { "writing" } else { "idle" }.into(),
        since,
        iat: issued_ms.div_euclid(1000),
        issued_ms: Some(issued_ms),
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
    if statement.runtime_id != source {
        return Err("the statement names another runtime".into());
    }
    if statement.v == PERSON_ACTIVITY_VERSION {
        // ADR-161 D4: a person, writing or not, at a time close to now.
        if !statement.actor.starts_with("user:hub:") {
            return Err("a person's statement must name a PekoHub account".into());
        }
        let Some(issued_ms) = statement.issued_ms else {
            return Err("a person's statement must say when it was made".into());
        };
        if (Utc::now().timestamp_millis() - issued_ms).abs() > PERSON_FRESH_MS {
            return Err("the statement is stale".into());
        }
        let phase = match statement.phase.as_str() {
            "writing" => Some(AnsweringPhase::Writing),
            "idle" => None,
            other => return Err(format!("a person cannot be {other:?}")),
        };
        return Ok((statement, phase));
    }
    if statement.v != ACTIVITY_VERSION {
        return Err(format!("activity version must be {ACTIVITY_VERSION:?}"));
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
        // ADR-161 D4: the person typing, by (channel, person): since when,
        // and when last told; and when anything was last said about them,
        // and the last `issued_ms`.
        let mut told_people: HashMap<(String, String), (DateTime<Utc>, Instant)> = HashMap::new();
        let mut said_people: HashMap<(String, String), (Instant, i64)> = HashMap::new();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            // A turn starting or ending is told at once; a phase change
            // waits for the tick.
            tokio::select! {
                _ = tick.tick() => {}
                () = self.answering.changed() => {}
            }
            self.tell_people_typing(&mut told_people, &mut said_people)
                .await;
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
        let Some((ctx, handle, runtimes)) = self.activity_destinations(channel).await else {
            return;
        };
        let Some(did) = ctx
            .principal_keys
            .did_for_principal(&PrincipalId(principal.to_string()))
            .await
        else {
            return;
        };
        for runtime in runtimes {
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

    /// The computers a statement about `channel` goes to: each other
    /// computer its posts go to, by a route that may be used. `None` with
    /// no tunnel or nobody elsewhere.
    async fn activity_destinations(
        &self,
        channel: &str,
    ) -> Option<(
        std::sync::Arc<crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx>,
        crate::tunnel::TunnelHandle,
        Vec<String>,
    )> {
        let ctx = self.ctx.read().await.clone()?;
        let channel_id = ChannelId::parse(channel)?;
        let members = self.local.list_remote_members(&channel_id).await.ok()?;
        if members.is_empty() {
            return None;
        }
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
        let handle = ctx.tunnel.read().await.clone()?;
        let mut allowed = Vec::new();
        for runtime in runtimes {
            if self.routes_allowed(&channel_id, &runtime).await {
                allowed.push(runtime);
            }
        }
        Some((ctx, handle, allowed))
    }

    /// ADR-161 D4: tell the other computers of each conversation that this
    /// computer's person is typing there: at once when they start (at most
    /// once a second for one conversation), every five seconds while they
    /// type, and `idle` as soon as they stop. A person without a PekoHub
    /// account is not told about.
    pub(super) async fn tell_people_typing(
        &self,
        told: &mut HashMap<(String, String), (DateTime<Utc>, Instant)>,
        said: &mut HashMap<(String, String), (Instant, i64)>,
    ) {
        let typing = self.answering.local_people_typing();
        if typing.is_empty() && told.is_empty() {
            return;
        }
        let mut live: HashSet<(String, String)> = HashSet::new();
        for TypingEntry {
            channel,
            actor,
            started,
        } in typing
        {
            if !actor.starts_with("user:hub:") {
                continue;
            }
            let key = (channel.clone(), actor.clone());
            live.insert(key.clone());
            let due = match told.get(&key) {
                Some((since, at)) => *since != started || at.elapsed() >= PERSON_REPEAT_EVERY,
                // A start right after a stop waits for the next second.
                None => said.get(&key).is_none_or(|(at, _)| at.elapsed() >= TICK),
            };
            if due {
                self.tell_person(&channel, &actor, true, started, said)
                    .await;
                told.insert(key, (started, Instant::now()));
            }
        }
        let ended: Vec<_> = told
            .keys()
            .filter(|key| !live.contains(*key))
            .cloned()
            .collect();
        for key in ended {
            if let Some((since, _)) = told.remove(&key) {
                self.tell_person(&key.0, &key.1, false, since, said).await;
            }
        }
        said.retain(|_, (at, _)| at.elapsed() < Duration::from_mins(1));
    }

    /// Send one statement about this computer's person.
    async fn tell_person(
        &self,
        channel: &str,
        person: &str,
        writing: bool,
        since: DateTime<Utc>,
        said: &mut HashMap<(String, String), (Instant, i64)>,
    ) {
        let key = (channel.to_string(), person.to_string());
        let issued_ms = Utc::now()
            .timestamp_millis()
            .max(said.get(&key).map_or(0, |(_, last)| last + 1));
        said.insert(key, (Instant::now(), issued_ms));
        let Some((ctx, handle, runtimes)) = self.activity_destinations(channel).await else {
            return;
        };
        for runtime in runtimes {
            let statement = sign_person_activity(
                &ctx.signing_key,
                &ctx.caller_runtime_id,
                channel,
                person,
                writing,
                since,
                issued_ms,
            );
            let msg = TunnelMessage::TunnelChannelActivity {
                request_id: format!("act_{}", uuid::Uuid::new_v4().simple()),
                source_runtime_id: ctx.caller_runtime_id.clone(),
                recipient_runtime_id: runtime.clone(),
                statement,
            };
            if let Err(e) = handle.send(msg) {
                debug!(recipient = %runtime, "typing not sent: {e}");
            }
        }
    }

    /// Another computer said one of its people is typing (ADR-161 D4).
    /// Believed only about a person of this conversation, not this
    /// computer's own, from a computer on that person's device list, by a
    /// route that may be used; and only when newer than its last word.
    async fn on_person_activity(&self, source: &str, statement: &ActivityStatement, writing: bool) {
        let Some(channel) = ChannelId::parse(&statement.channel_id) else {
            return;
        };
        let person = statement.actor.as_str();
        let own = self
            .local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_address();
        if own.as_deref() == Some(person) {
            return;
        }
        let member = self
            .local
            .list_remote_members(&channel)
            .await
            .is_ok_and(|members| members.iter().any(|m| m.principal_id == person));
        if !member || !self.routes_allowed(&channel, source).await {
            debug!(runtime = %source, channel = %statement.channel_id, "ignoring typing about someone not in this conversation");
            return;
        }
        match self.person_device_strict(person, source) {
            Some(true) => {}
            Some(false) => {
                debug!(runtime = %source, %person, "ignoring typing from a computer not on that person's list");
                return;
            }
            None => {
                self.ask_device_list(person).await;
                return;
            }
        }
        if let Some(issued_ms) = statement.issued_ms {
            self.answering
                .heard_typing(source, &statement.channel_id, person, writing, issued_ms);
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
        if statement.v == PERSON_ACTIVITY_VERSION {
            self.on_person_activity(source, &statement, phase.is_some())
                .await;
            return;
        }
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

    /// Who is typing in the conversations of this computer (ADR-161):
    /// pekos writing, here or heard, and people other computers said are
    /// typing, each named by its address. The person of this computer is
    /// not among them.
    pub(crate) async fn typing_now(&self) -> Vec<TypingEntry> {
        let local: HashSet<(String, String)> = self
            .answering
            .local()
            .into_iter()
            .map(|entry| (entry.channel, entry.actor))
            .collect();
        let mut out = Vec::new();
        for mut entry in self.answering.writing() {
            if local.contains(&(entry.channel.clone(), entry.actor.clone())) {
                entry.actor = self
                    .local
                    .actor_info(&ActorRef::Principal(entry.actor.clone().into()))
                    .await
                    .address;
            }
            out.push(entry);
        }
        out.extend(self.answering.people_typing());
        out.sort_by(|a, b| {
            (&a.channel, a.started, &a.actor).cmp(&(&b.channel, b.started, &b.actor))
        });
        out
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
            issued_ms: None,
        };
        let compact = jws_sign(&key, &serde_json::to_vec(&payload).unwrap());
        assert_eq!(
            verify_activity(&compact, &did).unwrap_err(),
            "the statement is stale"
        );
    }

    /// ADR-161 D4: a version-1 statement is signed as before, so older
    /// engines keep believing pekos.
    #[test]
    fn a_pekos_statement_carries_no_time_in_milliseconds() {
        let (key, did) = key();
        let compact = sign_activity(&key, &did, "chan_a", "did:key:zPeko", None, Utc::now());
        let (_, bytes) = jws_verify(&key.verifying_key(), &compact).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(raw["v"], ACTIVITY_VERSION);
        assert!(raw.get("issued_ms").is_none());
    }

    #[test]
    fn a_person_typing_round_trips_as_version_2() {
        let (key, did) = key();
        let now = Utc::now();
        let compact = sign_person_activity(
            &key,
            &did,
            "chan_a",
            "user:hub:maya",
            true,
            now,
            now.timestamp_millis(),
        );
        let (statement, phase) = verify_activity(&compact, &did).unwrap();
        assert_eq!(statement.v, PERSON_ACTIVITY_VERSION);
        assert_eq!(statement.actor, "user:hub:maya");
        assert_eq!(phase, Some(AnsweringPhase::Writing));
        assert_eq!(statement.issued_ms, Some(now.timestamp_millis()));

        let stop = sign_person_activity(
            &key,
            &did,
            "chan_a",
            "user:hub:maya",
            false,
            now,
            now.timestamp_millis() + 1,
        );
        assert_eq!(verify_activity(&stop, &did).unwrap().1, None);
    }

    #[test]
    fn a_person_statement_is_refused_unless_it_names_an_account_and_is_recent() {
        let (key, did) = key();
        let now = Utc::now();
        let local = sign_person_activity(
            &key,
            &did,
            "chan_a",
            "user:local:me",
            true,
            now,
            now.timestamp_millis(),
        );
        assert!(verify_activity(&local, &did).is_err());
        let stale = sign_person_activity(
            &key,
            &did,
            "chan_a",
            "user:hub:maya",
            true,
            now,
            now.timestamp_millis() - 11_000,
        );
        assert_eq!(
            verify_activity(&stale, &did).unwrap_err(),
            "the statement is stale"
        );
        let ahead = sign_person_activity(
            &key,
            &did,
            "chan_a",
            "user:hub:maya",
            true,
            now,
            now.timestamp_millis() + 11_000,
        );
        assert!(verify_activity(&ahead, &did).is_err());
        // A person is writing or nothing.
        let payload = ActivityStatement {
            v: PERSON_ACTIVITY_VERSION.into(),
            runtime_id: did.clone(),
            channel_id: "chan_a".into(),
            actor: "user:hub:maya".into(),
            phase: "thinking".into(),
            since: now,
            iat: now.timestamp(),
            issued_ms: Some(now.timestamp_millis()),
        };
        let thinking = jws_sign(&key, &serde_json::to_vec(&payload).unwrap());
        assert!(verify_activity(&thinking, &did).is_err());
    }
}
