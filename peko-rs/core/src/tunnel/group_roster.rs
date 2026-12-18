//! A group's roster chain on this computer (ADR-150 D2, D6, D10). A
//! child module of `tunnel_channel_port` so it shares the port's store
//! and tunnel context. The chain itself, and the one function that
//! decides whether a chain is taken, are in [`crate::tunnel::roster_chain`].
//!
//! - **Held.** A chain-backed group keeps its links in `roster.json`
//!   beside `meta.json`. What the rest of the runtime reads
//!   (`members.json`, the owner and admins in `meta.json`) is made to say
//!   what the chain folds to ([`TunnelChannelPort::take_roster`]), so a
//!   group has one source of membership.
//! - **Signed here.** A change this computer's person or a peko hosted
//!   here makes is a link they sign ([`TunnelChannelPort::roster_append`]),
//!   taken through the same check as a link from elsewhere.
//! - **Carried.** Members' computers tell each other their chain head
//!   with their heads (`tunnel_group_heads`) and hand over the chain in a
//!   `tunnel_group_roster`; an invitation carries it too.
//!
//! A group a person owns and a group a peko owns both have a chain
//! (ADR-150 D9, phase 4): the owner's computer starts it, signed on that
//! computer for a person and with the peko's own key for a peko. A group
//! with a member no chain can name (a signed-out person, a visitor)
//! keeps its home-signed roster.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use peko_channel::{ChannelId, ChannelPort, ConversationKind, GroupRosterView, Registration};
use peko_protocol::channel::{InitialMember, RosterLink};
use peko_subject::{ActorRef, PrincipalId, Route};
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use super::group_people::hub_person;
use super::TunnelChannelPort;
use crate::security::device_list::ComputerStanding;
use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::roster_chain::{
    accept_roster_links, create_payload, describe, is_peko, is_person, sign_link, ChainVerdict,
    Held, Roster, RosterMember, RosterOp, RosterPayload, SignerDevice,
};
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};
use crate::tunnel::TunnelMessage;

/// Version tag of a roster statement.
pub const GROUP_ROSTER_VERSION: &str = "peko-group-roster/1";
/// A statement older than this is not believed.
const FRESH_FOR_SECS: i64 = 300;

/// What a `tunnel_group_roster` frame signs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupRosterStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient_runtime_id: String,
    pub channel_id: String,
    /// The group's roster chain from its first link.
    pub links: Vec<RosterLink>,
    /// Where the sender reaches the chain's members: taken only from a
    /// member's computer, only for members of the chain, and for a
    /// person only at a computer on their device list.
    #[serde(default)]
    pub routes: Vec<InitialMember>,
    pub iat: i64,
}

/// The chains held here, and what waits.
#[derive(Default)]
pub(super) struct GroupRosters {
    /// Each chain-backed group's verified chain, read from disk once.
    held: Mutex<HashMap<String, Arc<Roster>>>,
    /// One change to a group's chain at a time.
    locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Chains held back for a signer's device list: by account, the
    /// `(computer, group)` to ask again once it is here.
    pub(super) waiting: Mutex<HashMap<String, HashSet<(String, String)>>>,
    /// Groups whose chain came to name this computer's person: once
    /// PekoHub holds that chain, the person's other computers are told
    /// to look the account's groups up again (ADR-092 D4).
    pub(super) tell_devices: Mutex<HashSet<String>>,
    /// Chains handed over for a group not held here that a peko hosted
    /// here asked to join, checked as any chain is, by channel: what the
    /// invitation that answers the request is checked against
    /// ([`TunnelChannelPort::chain_answers_join_request`]).
    offered: Mutex<HashMap<String, Vec<Arc<Roster>>>>,
}

/// How many chains are kept for one group a peko asked to join.
const OFFERED_PER_GROUP: usize = 4;

/// What became of a chain handed to [`TunnelChannelPort::take_roster`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RosterTaken {
    /// Stored; the copy now says what it folds to.
    Taken,
    /// Nothing new.
    Unchanged,
    /// A fork the chain held here wins.
    Lost,
    /// Held back for a device list, which was asked for.
    Waiting,
    /// Not taken; the reason was logged.
    Refused(String),
}

/// Who signs a link on this computer.
pub(super) struct RosterSigner {
    pub(super) address: String,
    pub(super) device: Option<String>,
    pub(super) key: Arc<ed25519_dalek::SigningKey>,
}

fn adapter(message: impl Into<String>) -> peko_channel::ChannelError {
    peko_channel::ChannelError::Adapter(message.into())
}

/// What a link says, read without checking it (for a link this computer
/// signed itself and must sign again on a new head).
fn peek_payload(link: &RosterLink) -> Option<RosterPayload> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let segment = link.signed.split('.').nth(1)?;
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(segment).ok()?).ok()
}

impl TunnelChannelPort {
    /// The roster chain this computer holds for `channel`, when the
    /// group has one. A stored chain that no longer folds is not used.
    pub(crate) async fn roster(&self, channel: &ChannelId) -> Option<Arc<Roster>> {
        let links = self.local.roster_links(channel).await.unwrap_or_default();
        let cached = self
            .group_rosters
            .held
            .lock()
            .unwrap()
            .get(channel.as_str())
            .cloned();
        if links.is_empty() {
            // No chain, or the group is gone from this computer.
            if cached.is_some() {
                self.group_rosters
                    .held
                    .lock()
                    .unwrap()
                    .remove(channel.as_str());
            }
            return None;
        }
        if let Some(held) = cached.filter(|held| held.links() == links.as_slice()) {
            return Some(held);
        }
        match Roster::replay(channel.as_str(), &links) {
            Ok(roster) => {
                let roster = Arc::new(roster);
                self.group_rosters
                    .held
                    .lock()
                    .unwrap()
                    .insert(channel.as_str().to_string(), Arc::clone(&roster));
                Some(roster)
            }
            Err(e) => {
                warn!(%channel, "the roster chain stored here does not fold; not used: {e:?}");
                None
            }
        }
    }

    fn roster_lock(&self, channel: &ChannelId) -> Arc<tokio::sync::Mutex<()>> {
        Arc::clone(
            self.group_rosters
                .locks
                .lock()
                .unwrap()
                .entry(channel.as_str().to_string())
                .or_default(),
        )
    }

    /// ADR-111 D5, strict: what this computer knows of `device` on
    /// `account`'s device list.
    pub(crate) fn signer_device(&self, account: &str, device: &str) -> SignerDevice {
        match self.device_lists.get().and_then(|l| l.list(account)) {
            None => SignerDevice::ListNotHeld,
            Some(list) => match list.computer_standing(device) {
                ComputerStanding::On => SignerDevice::On,
                ComputerStanding::RemovedAt(at) => SignerDevice::RemovedAt(at),
                ComputerStanding::Never => SignerDevice::Never,
            },
        }
    }

    /// The address a chain names `actor` by: a person's PekoHub account,
    /// a peko's signing key.
    pub(crate) async fn roster_address(
        &self,
        roster: Option<&Roster>,
        actor: &ActorRef,
    ) -> Option<String> {
        let info = self.local.actor_info(actor).await;
        match info.kind.as_str() {
            "user" => info.hub_address().filter(|a| is_person(a)),
            "principal" => {
                if let (Some(local_id), Some(ctx)) = (&info.local_id, self.ctx.read().await.clone())
                {
                    if let Some(did) = ctx
                        .principal_keys
                        .did_for_principal(&PrincipalId(local_id.clone()))
                        .await
                    {
                        return Some(did);
                    }
                }
                if let Some(member) = roster.and_then(|r| {
                    r.members().find(|m| {
                        is_peko(&m.address)
                            && ((m.hub_id.is_some() && m.hub_id == info.hub_id)
                                || m.identity_key.as_deref() == Some(info.identity_key.as_str()))
                    })
                }) {
                    return Some(member.address.clone());
                }
                self.local
                    .signing_did_of(actor)
                    .or_else(|| self.local.signing_did_of(&info.subject()))
                    .or_else(|| Some(actor.canonical_address()).filter(|a| is_peko(a)))
                    .filter(|did| is_peko(did))
            }
            _ => None,
        }
    }

    /// This computer's name for a member of a chain, recording what the
    /// chain says of them.
    pub(super) async fn roster_subject(&self, member: &RosterMember) -> ActorRef {
        if let Some((person, account)) = hub_person(&member.address) {
            let known = self.local.actor_info(&person).await;
            if known.local_id.as_deref() == Some("local") {
                return known.subject();
            }
            let _ = self
                .local
                .register_actor(
                    &person,
                    Some(&account),
                    None,
                    None,
                    member.name.as_deref(),
                    Registration::Registered,
                )
                .await;
            return person;
        }
        // A peko hosted here.
        if let Some(ctx) = self.ctx.read().await.clone() {
            for actor in self.local.known_actors().await.unwrap_or_default() {
                if actor.kind != "principal" {
                    continue;
                }
                let Some(local_id) = &actor.local_id else {
                    continue;
                };
                if ctx
                    .principal_keys
                    .did_for_principal(&PrincipalId(local_id.clone()))
                    .await
                    .as_deref()
                    == Some(member.address.as_str())
                {
                    return actor.subject();
                }
            }
        }
        if let Some(hub_id) = member.hub_id.as_deref() {
            let subject = ActorRef::Principal(Route::hub(hub_id.to_string()));
            let _ = self
                .local
                .register_actor(
                    &subject,
                    Some(hub_id),
                    Some(&member.address),
                    member.identity_key.as_deref(),
                    member.name.as_deref(),
                    Registration::Private,
                )
                .await;
            return self.local.actor_info(&subject).await.subject();
        }
        ActorRef::Principal(member.address.clone().into())
    }

    /// Whether `runtime` is a computer of a member of `roster`: a
    /// computer on a person member's device list (held here), or the
    /// computer the chain or this copy's routes name for a peko member.
    pub(super) async fn chain_member_computer(
        &self,
        channel: &ChannelId,
        roster: &Roster,
        runtime: &str,
    ) -> bool {
        let rows = self
            .local
            .list_remote_members(channel)
            .await
            .unwrap_or_default();
        roster.members().any(|m| {
            if is_person(&m.address) {
                self.signer_device(&m.address, runtime) == SignerDevice::On
            } else {
                m.runtime.as_deref() == Some(runtime)
                    || rows
                        .iter()
                        .any(|r| r.runtime_id == runtime && r.principal_id == m.address)
            }
        })
    }

    /// A member's computer this copy had no route to showed up: route
    /// the person members whose device list it is on at it, so posts
    /// written here reach it.
    pub(super) async fn note_member_computer(
        &self,
        channel: &ChannelId,
        roster: &Roster,
        runtime: &str,
    ) {
        let me = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone());
        if me.as_deref() == Some(runtime) {
            return;
        }
        for member in roster.members().filter(|m| is_person(&m.address)) {
            if self.signer_device(&member.address, runtime) != SignerDevice::On {
                continue;
            }
            if !self
                .local
                .is_remote_member(channel, runtime, &member.address)
                .await
                .unwrap_or(true)
            {
                let _ = self
                    .local
                    .add_remote_member(channel, runtime, &member.address)
                    .await;
            }
        }
    }

    pub(super) async fn audit_roster_refused(&self, channel: &ChannelId, from: &str, why: &str) {
        warn!(%channel, %from, "a roster chain was refused: {why}");
        if let Some(observability) = self.observability.get() {
            let _ = observability
                .audit_security(
                    "group.roster_refused",
                    None,
                    serde_json::json!({
                        "channel": channel.as_str(),
                        "from": from,
                        "reason": why,
                    }),
                )
                .await;
        }
    }

    /// Run a chain through [`accept_roster_links`] for a group this
    /// computer does not hold (an invitation's chain). Nothing is
    /// stored.
    pub(super) fn check_offered_roster(
        &self,
        channel: &ChannelId,
        from: &str,
        links: &[RosterLink],
    ) -> ChainVerdict {
        accept_roster_links(
            channel.as_str(),
            Held::Nothing,
            from,
            links,
            &|account, device| self.signer_device(account, device),
        )
    }

    /// Take `links`, a roster chain of group `channel` that the computer
    /// `from` handed over (or that this computer just signed), through
    /// [`accept_roster_links`], and act on the verdict: store what
    /// passed and make this copy say what it folds to; ask for a device
    /// list that is missing; log a refusal. `routes` are where `from`
    /// reaches the chain's members.
    pub(crate) async fn take_roster(
        &self,
        channel: &ChannelId,
        from: &str,
        links: &[RosterLink],
        routes: &[InitialMember],
    ) -> RosterTaken {
        let me = self
            .local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_address();
        let lock = self.roster_lock(channel);
        let guard = lock.lock().await;
        let was_member = match (&me, self.roster(channel).await) {
            (Some(me), Some(roster)) => roster.is_member(me),
            _ => false,
        };
        let (taken, dropped) = self.take_roster_locked(channel, from, links, routes).await;
        drop(guard);
        if let (RosterTaken::Taken, Some(me), false) = (&taken, &me, was_member) {
            if self
                .roster(channel)
                .await
                .is_some_and(|roster| roster.is_member(me))
            {
                self.group_rosters
                    .tell_devices
                    .lock()
                    .unwrap()
                    .insert(channel.as_str().to_string());
            }
        }
        if !dropped.is_empty() {
            info!(
                %channel,
                dropped = dropped.len(),
                "another branch of the roster chain won; this copy follows it"
            );
            self.sign_again(channel, dropped).await;
            // ADR-150 D7: PekoHub's copy follows the branch that won.
            self.publish_chain_if_registered(channel).await;
        }
        taken
    }

    /// [`Self::take_roster`] with the group's roster lock held. Returns
    /// the held links a winning fork replaced.
    async fn take_roster_locked(
        &self,
        channel: &ChannelId,
        from: &str,
        links: &[RosterLink],
        routes: &[InitialMember],
    ) -> (RosterTaken, Vec<RosterLink>) {
        let none = Vec::new();
        match self.local.conversation_kind(channel).await {
            Ok(ConversationKind::Group) => {}
            _ => {
                return (
                    RosterTaken::Refused("no such group is held here".into()),
                    none,
                )
            }
        }
        let held = self.roster(channel).await;
        // What a copy without a chain records (rule 3): its owner, the
        // signing key its registry holds for a peko owner, and its home.
        let (owner, owner_key) = match self.local.group_owner(channel).await {
            Ok(owner) => match self.local.resolve_actor(&owner).await {
                Ok(actor) if actor.kind == "principal" => (
                    actor.hub_address().unwrap_or(owner),
                    self.roster_address(None, &actor.subject()).await,
                ),
                Ok(actor) => (actor.hub_address().unwrap_or(owner), None),
                Err(_) => (owner, None),
            },
            Err(_) => (String::new(), None),
        };
        let home = self
            .local
            .group_home(channel)
            .await
            .ok()
            .flatten()
            .map(|h| h.runtime);
        let verdict = accept_roster_links(
            channel.as_str(),
            match &held {
                Some(roster) => Held::Chain(roster),
                None => Held::Legacy {
                    owner: &owner,
                    owner_key: owner_key.as_deref(),
                    home: home.as_deref(),
                },
            },
            from,
            links,
            &|account, device| self.signer_device(account, device),
        );
        let taken = match verdict {
            ChainVerdict::Taken { roster, dropped } => {
                if let Err(e) = self.adopt_roster(channel, *roster, from, routes).await {
                    warn!(%channel, "a roster chain could not be stored: {e}");
                    RosterTaken::Refused("it could not be stored".into())
                } else {
                    return (RosterTaken::Taken, dropped);
                }
            }
            ChainVerdict::Unchanged => {
                if let Some(roster) = held {
                    self.take_routes(channel, &roster, from, routes).await;
                }
                RosterTaken::Unchanged
            }
            ChainVerdict::Lost => RosterTaken::Lost,
            ChainVerdict::Wait { account } => {
                self.ask_device_list(&account).await;
                self.group_rosters
                    .waiting
                    .lock()
                    .unwrap()
                    .entry(account)
                    .or_default()
                    .insert((from.to_string(), channel.as_str().to_string()));
                RosterTaken::Waiting
            }
            ChainVerdict::Refused { account, reason } => {
                // The list held here may lag behind its account.
                self.ask_device_list(&account).await;
                debug!(%channel, %from, "a roster chain was not taken: {reason}");
                RosterTaken::Refused(reason)
            }
            ChainVerdict::Forged(why) => {
                self.audit_roster_refused(channel, from, &why).await;
                RosterTaken::Refused(why)
            }
        };
        (taken, none)
    }

    /// Keep a chain [`accept_roster_links`] passed, and make this copy
    /// say what it folds to.
    pub(super) async fn adopt_roster(
        &self,
        channel: &ChannelId,
        roster: Roster,
        from: &str,
        routes: &[InitialMember],
    ) -> peko_channel::Result<()> {
        self.local
            .write_roster_links(channel, roster.links())
            .await?;
        let roster = Arc::new(roster);
        self.group_rosters
            .held
            .lock()
            .unwrap()
            .insert(channel.as_str().to_string(), Arc::clone(&roster));
        self.settle_copy(channel, &roster, from, routes).await;
        Ok(())
    }

    /// Make this copy say what `roster` folds to: name, owner, admins,
    /// and nobody on it who is not a member; then the routes.
    async fn settle_copy(
        &self,
        channel: &ChannelId,
        roster: &Roster,
        from: &str,
        routes: &[InitialMember],
    ) {
        let mut members = Vec::new();
        for member in roster.members() {
            members.push(self.roster_subject(member).await);
        }
        let mut admins = Vec::new();
        let mut owner = None;
        for member in roster.members() {
            let subject = self.roster_subject(member).await;
            if roster.owner() == Some(member.address.as_str()) {
                owner = Some(subject);
            } else if roster.admins().any(|a| a == member.address) {
                admins.push(subject);
            }
        }
        let view = GroupRosterView {
            name: roster.name().to_string(),
            owner,
            admins,
            members,
            // Only for a copy that records no home yet: the computer the
            // first link was signed on (a person's group) or names for
            // its owner (a peko's), never whoever handed the chain over
            // when the chain itself says.
            home: {
                let first = &roster.payloads()[0];
                let named = match &first.op {
                    RosterOp::Create { owner, .. } => owner.runtime.clone(),
                    _ => None,
                };
                first
                    .device
                    .clone()
                    .or(named)
                    .unwrap_or_else(|| from.to_string())
            },
        };
        match self.local.apply_group_roster(channel, &view).await {
            Ok(gone) if !gone.is_empty() => {
                info!(%channel, "no longer in the group by its roster chain: {}", gone.join(", "));
            }
            Ok(_) => {}
            Err(e) => warn!(%channel, "this copy could not follow its roster chain: {e}"),
        }
        self.take_routes(channel, roster, from, routes).await;
        self.reach_roster_people(channel, roster).await;
    }

    /// Record where members are reached. A peko member is reached where
    /// the link that added it says. A person member is reached at the
    /// computers `from` names, when `from` is itself a member's computer
    /// and each named computer passes the check a route gets
    /// ([`Self::person_route_allowed`]).
    async fn take_routes(
        &self,
        channel: &ChannelId,
        roster: &Roster,
        from: &str,
        routes: &[InitialMember],
    ) {
        let Some(me) = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone())
        else {
            return;
        };
        let rows = self
            .local
            .list_remote_members(channel)
            .await
            .unwrap_or_default();
        for member in roster.members().filter(|m| is_peko(&m.address)) {
            let Some(runtime) = member.runtime.as_deref().filter(|r| *r != me) else {
                continue;
            };
            let hosted_here = match self.ctx.read().await.clone() {
                Some(ctx) => ctx
                    .principal_keys
                    .signing_key_for_did(&member.address)
                    .await
                    .is_some(),
                None => false,
            };
            if hosted_here || rows.iter().any(|r| r.principal_id == member.address) {
                continue;
            }
            let _ = self
                .local
                .add_remote_member(channel, runtime, &member.address)
                .await;
        }
        if from != me && !self.chain_member_computer(channel, roster, from).await {
            return;
        }
        for row in routes {
            let Some(runtime) = row.runtime_id.as_deref().filter(|r| *r != me) else {
                continue;
            };
            // As a route is used for a live post (ADR-111 D5): once the
            // person's list is held only a computer on it; before that
            // the list is asked for, and checked again at every send.
            if !is_person(&row.principal_did)
                || !roster.is_member(&row.principal_did)
                || !self.person_route_allowed(&row.principal_did, runtime).await
            {
                continue;
            }
            if !self
                .local
                .is_remote_member(channel, runtime, &row.principal_did)
                .await
                .unwrap_or(true)
            {
                let _ = self
                    .local
                    .add_remote_member(channel, runtime, &row.principal_did)
                    .await;
            }
        }
    }

    /// Links this computer signed were on a branch that lost a fork
    /// (ADR-150 D2: "its signer's computer is told to try again on the
    /// new head"): sign each again on the chain that won, when it still
    /// applies there.
    async fn sign_again(&self, channel: &ChannelId, dropped: Vec<RosterLink>) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let mut signed = false;
        for link in dropped {
            let Some(payload) = peek_payload(&link) else {
                continue;
            };
            let mine = match &link.device {
                Some(device) => *device == ctx.caller_runtime_id,
                None => ctx
                    .principal_keys
                    .signing_key_for_did(&link.by)
                    .await
                    .is_some(),
            };
            if !mine || matches!(payload.op, RosterOp::Create { .. }) {
                continue;
            }
            let what = describe(&payload);
            match self.sign_roster_link(channel, &link.by, payload.op).await {
                Ok(_) => {
                    info!(%channel, "signed again on the new head: {what}");
                    signed = true;
                }
                Err(e) => info!(%channel, "not signed again ({what}): {e}"),
            }
        }
        if signed {
            self.push_roster(channel, &[]).await;
        }
    }

    /// Who signs for `address` on this computer: its own person, on this
    /// computer's key, or a peko hosted here, on its own.
    pub(super) async fn roster_signer(&self, address: &str) -> Option<RosterSigner> {
        let ctx = self.ctx.read().await.clone()?;
        if is_person(address) {
            let me = self
                .local
                .actor_info(&ActorRef::User("local".into()))
                .await
                .hub_address()?;
            return (me == address).then(|| RosterSigner {
                address: me,
                device: Some(ctx.caller_runtime_id.clone()),
                key: Arc::clone(&ctx.signing_key),
            });
        }
        let key = ctx.principal_keys.signing_key_for_did(address).await?;
        Some(RosterSigner {
            address: address.to_string(),
            device: None,
            key,
        })
    }

    /// Sign `op` as `address` (this computer's person, or a peko hosted
    /// here) on the head of `channel`'s chain, and take it as any link
    /// is taken.
    async fn sign_roster_link(
        &self,
        channel: &ChannelId,
        address: &str,
        op: RosterOp,
    ) -> Result<Arc<Roster>, String> {
        let me = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone())
            .unwrap_or_default();
        let lock = self.roster_lock(channel);
        let _guard = lock.lock().await;
        let held = self
            .roster(channel)
            .await
            .ok_or_else(|| format!("{channel} has no roster chain"))?;
        let mut next = (*held).clone();
        self.sign_onto(&mut next, address, op).await?;
        match self
            .take_roster_locked(channel, &me, next.links(), &[])
            .await
            .0
        {
            RosterTaken::Taken => {
                // ADR-150 D7: PekoHub keeps a registered group's chain.
                self.publish_chain_if_registered(channel).await;
                self.roster(channel)
                    .await
                    .ok_or_else(|| "the chain was not kept".to_string())
            }
            RosterTaken::Unchanged => Ok(held),
            RosterTaken::Waiting => Err(
                "this computer does not hold its own person's device list yet; try again in a \
                 moment"
                    .into(),
            ),
            RosterTaken::Refused(why) => Err(why),
            RosterTaken::Lost => Err("the link was not taken".into()),
        }
    }

    /// `by` (this computer's person, or a peko hosted here) changes a
    /// chain-backed group's roster: one signed link, then every member's
    /// computer is handed the chain.
    ///
    /// # Errors
    ///
    /// The group has no chain, `by` does not sign here, or the chain
    /// does not allow `by` that change.
    pub(crate) async fn roster_append(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        op: RosterOp,
    ) -> Result<Arc<Roster>, String> {
        // Those who are members before the change hear of it too (a
        // removed member learns they were removed).
        let before = self.roster_recipients(channel).await;
        self.roster_append_telling(channel, by, op, &before).await
    }

    /// [`Self::roster_append`], handing the chain to `also` as well (the
    /// computers members were reached at before the change).
    pub(super) async fn roster_append_telling(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        op: RosterOp,
        also: &[String],
    ) -> Result<Arc<Roster>, String> {
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| format!("{channel} has no roster chain"))?;
        let address = self
            .roster_address(Some(&roster), by)
            .await
            .ok_or_else(|| format!("{by} has no address a roster chain can name"))?;
        let roster = self.sign_roster_link(channel, &address, op).await?;
        self.push_roster(channel, also).await;
        Ok(roster)
    }

    /// [`Self::roster_append`] by whoever on this computer the chain
    /// allows `op`.
    ///
    /// # Errors
    ///
    /// Nobody here may, or the link was not taken.
    pub(super) async fn roster_append_here(
        &self,
        channel: &ChannelId,
        op: RosterOp,
    ) -> Result<(), String> {
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| format!("{channel} has no roster chain"))?;
        let signer = self
            .local_signer_for(&roster, &op)
            .await
            .ok_or_else(|| "nobody on this computer may sign that".to_string())?;
        let before = self.roster_recipients(channel).await;
        self.sign_roster_link(channel, &signer, op).await?;
        self.push_roster(channel, &before).await;
        Ok(())
    }

    /// The first actor on this computer the chain allows `op`: its
    /// person, else a peko hosted here.
    pub(super) async fn local_signer_for(&self, roster: &Roster, op: &RosterOp) -> Option<String> {
        let ctx = self.ctx.read().await.clone()?;
        let mut candidates = Vec::new();
        if let Some(me) = self
            .local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_address()
        {
            candidates.push(me);
        }
        for member in roster.members().filter(|m| is_peko(&m.address)) {
            if ctx
                .principal_keys
                .signing_key_for_did(&member.address)
                .await
                .is_some()
            {
                candidates.push(member.address.clone());
            }
        }
        candidates
            .into_iter()
            .find(|address| roster.may(address, op).is_ok())
    }

    /// After this computer added someone to a chain-backed group's rows
    /// (an invitation, a join it admitted): the `add` link for everyone
    /// on this copy the chain does not name yet, signed by `by` when
    /// given and allowed, else by whoever here may. A row nobody here
    /// may sign for is taken off again.
    ///
    /// # Errors
    ///
    /// Someone was added whom nobody on this computer may add.
    pub(super) async fn roster_settle(
        &self,
        channel: &ChannelId,
        by: Option<&ActorRef>,
        link: Option<&str>,
    ) -> Result<(), String> {
        let Some(roster) = self.roster(channel).await else {
            return Ok(());
        };
        let me = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone())
            .unwrap_or_default();
        // The links are signed one after the other and taken together:
        // this copy follows its chain at every link it takes, and would
        // take someone off whose link is still to come.
        let mut ahead = (*roster).clone();
        let mut refused = self.sign_pending_adds(channel, &mut ahead, by, link).await;
        let changed = ahead.links().len() > roster.links().len();
        let mut roster = roster;
        if changed {
            match self.take_roster(channel, &me, ahead.links(), &[]).await {
                RosterTaken::Taken | RosterTaken::Unchanged => {
                    if let Some(taken) = self.roster(channel).await {
                        roster = taken;
                    }
                }
                other => refused = Some(format!("the links were not taken: {other:?}")),
            }
        }
        if let Some(why) = refused {
            // Whoever is on this copy without a link goes again.
            self.settle_copy(channel, &roster, &me, &[]).await;
            return Err(why);
        }
        if changed {
            self.push_roster(channel, &[]).await;
            // ADR-150 D7: PekoHub keeps a registered group's chain.
            self.publish_chain_if_registered(channel).await;
        }
        Ok(())
    }

    /// Sign onto `ahead` (a chain not yet taken) an `add` for everyone
    /// on this copy of `channel` it does not name, by `by` when given
    /// and allowed, else by whoever here may. Returns why someone could
    /// not be added, if anyone.
    async fn sign_pending_adds(
        &self,
        channel: &ChannelId,
        ahead: &mut Roster,
        by: Option<&ActorRef>,
        link: Option<&str>,
    ) -> Option<String> {
        let rows = self
            .local
            .list_remote_members(channel)
            .await
            .unwrap_or_default();
        let subjects = match ChannelPort::list_members(self, channel).await {
            Ok(subjects) => subjects,
            Err(e) => return Some(e.to_string()),
        };
        let mut refused = None;
        for subject in subjects {
            let Some(address) = self.roster_address(Some(ahead), &subject).await else {
                refused = Some(format!(
                    "{subject} is neither a person on PekoHub nor a peko with a key"
                ));
                continue;
            };
            if ahead.is_member(&address) {
                continue;
            }
            let info = self.local.actor_info(&subject).await;
            // Where a peko is reached: its route here, or this computer
            // when it is hosted here.
            let hosted_here = match self.ctx.read().await.clone() {
                Some(ctx) if is_peko(&address) => ctx
                    .principal_keys
                    .signing_key_for_did(&address)
                    .await
                    .map(|_| ctx.caller_runtime_id.clone()),
                _ => None,
            };
            let member = RosterMember {
                runtime: rows
                    .iter()
                    .find(|r| r.principal_id == address)
                    .map(|r| r.runtime_id.clone())
                    .or(hosted_here)
                    .filter(|_| is_peko(&address)),
                hub_id: info.hub_id.clone().filter(|_| is_peko(&address)),
                identity_key: Some(info.identity_key.clone()).filter(|_| is_peko(&address)),
                name: info.name.clone(),
                address,
            };
            let op = RosterOp::Add {
                member,
                link: link.map(str::to_owned),
            };
            let preferred = match by {
                Some(by) => self
                    .roster_address(Some(ahead), by)
                    .await
                    .filter(|a| ahead.may(a, &op).is_ok()),
                None => None,
            };
            let signer = match preferred {
                Some(signer) => Some(signer),
                None => self.local_signer_for(ahead, &op).await,
            };
            let Some(signer) = signer else {
                refused = Some(
                    "only the group's owner or an admin adds members (in a public group, any \
                     member adds a person)"
                        .to_string(),
                );
                continue;
            };
            if let Err(e) = self.sign_onto(ahead, &signer, op).await {
                refused = Some(e);
            }
        }
        refused
    }

    /// Sign `op` as `signer` onto `ahead`, a chain not yet taken.
    async fn sign_onto(
        &self,
        ahead: &mut Roster,
        signer: &str,
        op: RosterOp,
    ) -> Result<(), String> {
        let key = self
            .roster_signer(signer)
            .await
            .ok_or_else(|| format!("{signer} does not sign on this computer"))?;
        ahead.may(&key.address, &op)?;
        let payload = ahead.next_payload(&key.address, key.device.as_deref(), op);
        let mut links = ahead.links().to_vec();
        links.push(sign_link(&key.key, &payload));
        *ahead = Roster::replay(ahead.group(), &links)
            .map_err(|e| format!("the link does not follow: {e:?}"))?;
        Ok(())
    }

    /// A group whose owner is on this computer starts its chain (ADR-150
    /// D2, D9): the `create` link, then an `add` for everyone already on
    /// this copy and an `admin` for each of its admins (a new group has
    /// neither). A person's group is signed on this computer's key, in
    /// their account's name; a peko's with the peko's own key.
    ///
    /// Nothing happens, and the group works as before, when: this
    /// computer is not the group's home; the owner is a person without a
    /// PekoHub account, or this computer does not hold its own person's
    /// device list yet; the owner is a peko not hosted here or without a
    /// key; or (a peko's group) the group is neither registered on
    /// PekoHub nor has a member on another computer, or someone on this
    /// copy cannot be named by a chain, since following the chain would
    /// take them off the copy. It gets its chain later
    /// ([`Self::mint_rosters`], or when it first reaches another
    /// computer).
    pub(super) async fn start_roster(&self, channel: &ChannelId) -> bool {
        self.start_roster_with(channel, None).await
    }

    /// [`Self::start_roster`]. `registering`: the group is about to be
    /// registered on PekoHub with this visibility (`true` = public), so
    /// it counts as shared already.
    pub(super) async fn start_roster_with(
        &self,
        channel: &ChannelId,
        registering: Option<bool>,
    ) -> bool {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return false;
        };
        if self.roster(channel).await.is_some() || !self.is_home_here(channel).await {
            return false;
        }
        let Ok(name) = self.local.channel_name(channel).await else {
            return false;
        };
        let public = match registering {
            Some(public) => public,
            None => matches!(
                self.local.hub_group(channel).await,
                Ok(Some(hub)) if hub.visibility == peko_channel::GroupVisibility::Public
            ),
        };
        // Who owns it, and the key that signs for them here.
        let (owner, first, key, strict) = if let Some(owner) = self.person_owner_here(channel).await
        {
            let info = self.local.actor_info(&owner).await;
            let Some(address) = info.hub_address().filter(|a| is_person(a)) else {
                return false;
            };
            if self.signer_device(&address, &ctx.caller_runtime_id) != SignerDevice::On {
                return false;
            }
            let payload = create_payload(
                channel.as_str(),
                RosterMember {
                    name: self.local.person_display_name().await,
                    ..RosterMember::of(address)
                },
                Some(&ctx.caller_runtime_id),
                &name,
                public,
            );
            (owner, payload, Arc::clone(&ctx.signing_key), false)
        } else {
            // ADR-150 D9: a peko hosted here signs with its own key. A
            // group that never left this computer and is not on PekoHub
            // needs no chain: it may hold people no chain can name (a
            // signed-out person, another local user).
            let shared = registering.is_some()
                || matches!(self.local.hub_group(channel).await, Ok(Some(_)))
                || self
                    .local
                    .list_remote_members(channel)
                    .await
                    .is_ok_and(|rows| !rows.is_empty());
            if !shared {
                return false;
            }
            let Ok(owner) = self.local.group_owner(channel).await else {
                return false;
            };
            let Ok(info) = self.local.resolve_actor(&owner).await else {
                return false;
            };
            let Some(local_id) = info.local_id.clone().filter(|_| info.kind == "principal") else {
                return false;
            };
            let Some(did) = ctx
                .principal_keys
                .did_for_principal(&PrincipalId(local_id))
                .await
                .filter(|did| is_peko(did))
            else {
                return false;
            };
            let Some(key) = ctx.principal_keys.signing_key_for_did(&did).await else {
                return false;
            };
            let payload = create_payload(
                channel.as_str(),
                RosterMember {
                    address: did,
                    hub_id: info.hub_id.clone(),
                    identity_key: Some(info.identity_key.clone()),
                    name: info.name.clone(),
                    runtime: Some(ctx.caller_runtime_id.clone()),
                },
                None,
                &name,
                public,
            );
            (info.subject(), payload, key, true)
        };
        let address = first.by.clone();
        let Ok(mut ahead) = Roster::replay(channel.as_str(), &[sign_link(&key, &first)]) else {
            return false;
        };
        if let Some(why) = self
            .sign_pending_adds(channel, &mut ahead, Some(&owner), None)
            .await
        {
            if strict {
                debug!(%channel, "this group keeps its home-signed roster: {why}");
                return false;
            }
            warn!(%channel, "a member of this group is not on its roster chain: {why}");
        }
        for admin in self.local.group_admins(channel).await.unwrap_or_default() {
            let Ok(actor) = self.local.resolve_actor(&admin).await else {
                continue;
            };
            let Some(member) = self.roster_address(Some(&ahead), &actor.subject()).await else {
                continue;
            };
            if let Err(e) = self
                .sign_onto(&mut ahead, &address, RosterOp::Admin { member })
                .await
            {
                debug!(%channel, "an admin was not put on the roster chain: {e}");
            }
        }
        let started = self
            .take_roster(channel, &ctx.caller_runtime_id, ahead.links(), &[])
            .await
            == RosterTaken::Taken;
        if started {
            self.publish_chain_if_registered(channel).await;
        }
        started
    }

    /// ADR-150 D9: a group whose owner is on this computer and that was
    /// made before chains gets one, from its current roster: `create`,
    /// an `add` per member, an `admin` per admin. Only on the owner's
    /// computer (the home its members know), only for a group that has
    /// no chain. Members take it once, from this computer, under rule 3
    /// of `accept_roster_links`.
    pub(crate) async fn mint_rosters(&self) {
        let Ok(groups) = self.local.groups().await else {
            return;
        };
        for channel in groups {
            if self.roster(&channel).await.is_some() {
                continue;
            }
            if self.start_roster(&channel).await {
                info!(%channel, "this group now has a roster chain");
                self.push_roster(&channel, &[]).await;
            }
        }
    }

    /// The other computers this copy reaches the group's members at.
    async fn roster_recipients(&self, channel: &ChannelId) -> Vec<String> {
        let me = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone())
            .unwrap_or_default();
        self.member_computers(channel, &me).await
    }

    /// Where this copy reaches the group's members, for another
    /// member's computer.
    async fn route_rows(&self, channel: &ChannelId, roster: &Roster) -> Vec<InitialMember> {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        if let Some(me) = self
            .local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_address()
            .filter(|me| roster.is_member(me))
        {
            out.push(InitialMember {
                principal_did: me,
                runtime_id: Some(ctx.caller_runtime_id.clone()),
                hub_id: None,
                identity_key: None,
                name: self.local.person_display_name().await,
            });
        }
        for row in self
            .local
            .list_remote_members(channel)
            .await
            .unwrap_or_default()
        {
            if is_person(&row.principal_id) && roster.is_member(&row.principal_id) {
                out.push(InitialMember {
                    principal_did: row.principal_id,
                    runtime_id: Some(row.runtime_id),
                    hub_id: None,
                    identity_key: None,
                    name: None,
                });
            }
        }
        out
    }

    /// Hand `peer` this copy's chain of `channel`.
    pub(super) async fn send_roster(&self, channel: &ChannelId, peer: &str) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let Some(roster) = self.roster(channel).await else {
            return;
        };
        let statement = GroupRosterStatement {
            v: GROUP_ROSTER_VERSION.into(),
            runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            channel_id: channel.as_str().to_string(),
            links: roster.links().to_vec(),
            routes: self.route_rows(channel, &roster).await,
            iat: chrono::Utc::now().timestamp(),
        };
        let msg = TunnelMessage::TunnelGroupRoster {
            request_id: format!("groster_{}", uuid::Uuid::new_v4().simple()),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            statement: jws_sign(
                &ctx.signing_key,
                &serde_json::to_vec(&statement).expect("roster serializes"),
            ),
        };
        if let Err(e) = handle.send(msg) {
            debug!(recipient = %peer, "group roster not sent: {e}");
        }
    }

    /// Hand the chain to every member's computer this copy reaches, and
    /// to `also` (computers that were members' before a change).
    pub(crate) async fn push_roster(&self, channel: &ChannelId, also: &[String]) {
        let mut peers = self.roster_recipients(channel).await;
        for peer in also {
            if !peers.contains(peer) {
                peers.push(peer.clone());
            }
        }
        for peer in peers {
            self.send_roster(channel, &peer).await;
        }
    }

    /// Another computer handed over a roster chain (ADR-150 D2). It is
    /// taken only for a group held here, and only through
    /// [`Self::take_roster`]. A sender whose chain lost a fork, or is
    /// behind, is handed this copy's.
    pub(crate) async fn on_group_roster(&self, source: &str, compact: &str) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Ok(key) = did_key_to_verifying_key(source) else {
            return;
        };
        let Ok((_, bytes)) = jws_verify(&key, compact) else {
            debug!(%source, "a group roster failed verification");
            return;
        };
        let Ok(statement) = serde_json::from_slice::<GroupRosterStatement>(&bytes) else {
            return;
        };
        if statement.v != GROUP_ROSTER_VERSION
            || statement.runtime_id != source
            || statement.recipient_runtime_id != ctx.caller_runtime_id
            || (chrono::Utc::now().timestamp() - statement.iat).abs() > FRESH_FOR_SECS
        {
            debug!(%source, "a group roster is not for this computer, or stale");
            return;
        }
        let Some(channel) =
            ChannelId::parse(&statement.channel_id).filter(|c| c.as_str() == statement.channel_id)
        else {
            return;
        };
        // ADR-150 D6: a group a peko here asked to join, not here yet.
        if self.local.conversation_kind(&channel).await.is_err() {
            self.keep_offered_chain(&channel, source, &statement.links)
                .await;
            return;
        }
        self.group_rosters
            .offered
            .lock()
            .unwrap()
            .remove(channel.as_str());
        match self
            .take_roster(&channel, source, &statement.links, &statement.routes)
            .await
        {
            RosterTaken::Taken => {
                debug!(%channel, %source, "roster chain taken from a member's copy");
                if let Some(roster) = self.roster(&channel).await {
                    if self.chain_member_computer(&channel, &roster, source).await {
                        self.note_member_computer(&channel, &roster, source).await;
                    }
                }
                // Others this copy reaches may be behind too.
                self.push_roster(&channel, &[]).await;
            }
            RosterTaken::Lost => {
                // Its branch lost here: it takes this one and signs again.
                if let Some(roster) = self.roster(&channel).await {
                    if self.chain_member_computer(&channel, &roster, source).await {
                        self.send_roster(&channel, source).await;
                    }
                }
            }
            RosterTaken::Unchanged | RosterTaken::Waiting | RosterTaken::Refused(_) => {}
        }
    }

    /// A chain `source` handed over for `channel`, which is not held
    /// here: kept, once it checks out (`accept_roster_links`, nothing
    /// held), only while a peko here waits to join that group. The
    /// invitation that answers the peko is checked against it.
    pub(crate) async fn keep_offered_chain(
        &self,
        channel: &ChannelId,
        source: &str,
        links: &[RosterLink],
    ) {
        if self.local.peko_join_requests_for(channel).await.is_empty() {
            return;
        }
        let roster = match self.check_offered_roster(channel, source, links) {
            ChainVerdict::Taken { roster, .. } => Arc::new(*roster),
            ChainVerdict::Wait { account } => {
                self.ask_device_list(&account).await;
                return;
            }
            other => {
                debug!(%channel, %source, "a chain for a group a peko asked to join was refused: {other:?}");
                return;
            }
        };
        let mut offered = self.group_rosters.offered.lock().unwrap();
        let kept = offered.entry(channel.as_str().to_string()).or_default();
        // One chain per first link: the longest.
        if let Some(same) = kept
            .iter_mut()
            .find(|held| held.links().first() == roster.links().first())
        {
            if roster.links().len() > same.links().len() {
                *same = roster;
            }
            return;
        }
        if kept.len() >= OFFERED_PER_GROUP {
            kept.remove(0);
        }
        kept.push(roster);
    }

    /// ADR-150 D6: whether an invitation to `request`'s group from its
    /// owner `owner` (the invitation's creator, as the invitation was
    /// verified) answers the peko `peko`'s request. Only a chain handed
    /// over for that group can say so, and only when all of these hold:
    ///
    /// - the chain's owner is `owner`, so it is that group's chain (its
    ///   first link is signed by the owner, which no one else can sign);
    /// - the link's maker is the owner or an admin at its head, and the
    ///   peko is a member there, added by an `add` that names the link's
    ///   nonce;
    /// - when the maker is an admin, that `add` is signed by the maker:
    ///   anyone can start a chain of their own and make someone an admin
    ///   in it, but no one else can sign as that admin.
    ///
    /// A request with no link (an older runtime's, or a join by ID)
    /// answers nothing.
    pub(crate) fn chain_answers_join_request(
        &self,
        request: &peko_channel::PekoJoinRequest,
        owner: &str,
        peko: &str,
    ) -> bool {
        let (Some(by), Some(nonce)) = (request.link_by.as_deref(), request.link_nonce.as_deref())
        else {
            return false;
        };
        let offered = self.group_rosters.offered.lock().unwrap();
        let Some(chains) = offered.get(request.channel.as_str()) else {
            return false;
        };
        chains.iter().any(|roster| {
            let by_owner = roster.owner() == Some(by);
            roster.owner() == Some(owner)
                && (by_owner || roster.admins().any(|a| a == by))
                && roster.is_member(peko)
                && roster.payloads().iter().any(|link| {
                    matches!(&link.op, RosterOp::Add { member, link: Some(n) }
                        if member.address == peko && n == nonce)
                        && (by_owner || link.by == by)
                })
        })
    }

    /// A signer's device list arrived: ask again for the chains held
    /// back for it.
    pub(super) async fn roster_on_device_list(&self, account: &str) -> Vec<(String, String)> {
        self.group_rosters
            .waiting
            .lock()
            .unwrap()
            .remove(account)
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    /// ADR-150 D10: `by` hands a chain-backed group to `to`.
    ///
    /// # Errors
    ///
    /// The group has no chain, or the chain does not allow it.
    pub(crate) async fn transfer_group_here(
        &self,
        channel: &ChannelId,
        by: &ActorRef,
        to: &ActorRef,
    ) -> peko_channel::Result<()> {
        let roster = self.roster(channel).await.ok_or_else(|| {
            adapter(
                "This group's roster is still kept by one computer; it can be handed over once \
                 it has a signed roster (a group a person owns, on an up-to-date computer)",
            )
        })?;
        let to = self
            .roster_address(Some(&roster), to)
            .await
            .ok_or_else(|| adapter("A group is handed to a person on PekoHub or a peko"))?;
        self.roster_append(channel, by, RosterOp::Transfer { to })
            .await
            .map(|_| ())
            .map_err(adapter)
    }
}
