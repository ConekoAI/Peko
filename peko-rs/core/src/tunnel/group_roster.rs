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
//! Every group that reaches a second computer runs on its chain (ADR-150
//! §4.4): the owner's computer starts it before anything leaves
//! ([`TunnelChannelPort::share_chain`]), signed on that computer for a
//! person and with the peko's own key for a peko. A group with a member
//! no chain can name (a signed-out person, another person on this
//! computer, a visitor) is not shared; one that never leaves its
//! computer needs no chain, and nothing of it crosses.
//!
//! A peko's computer makes its copy of a group from the chain alone: a
//! chain for a group not held here is taken when it checks out, names a
//! peko hosted here, and comes from a member's computer
//! ([`TunnelChannelPort::on_group_roster`], then the host's admission).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use peko_channel::{ChannelId, ChannelPort, ConversationKind, GroupRosterView, Registration};
use peko_protocol::channel::{InitialMember, RosterLink};
use peko_subject::{ActorRef, PrincipalId, Route};
use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use super::OutboxItem;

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
}

/// A frame of a chain that only says what changed: sent to every
/// member's computer after a change, not queued. A frame queued for a
/// peko's computer ([`OutboxItem::Roster`]) has the outbox's own id and
/// is confirmed.
const PLAIN_FRAME: &str = "groster_";

/// The code a refusal to share a group starts with, for clients.
pub(crate) const NOT_SHAREABLE: &str = "[group_not_shareable]";

/// What came of a `tunnel_group_roster` frame.
#[derive(Debug)]
pub(crate) enum RosterArrival {
    /// Handled here. `confirm`: the frame was queued for this computer
    /// and is answered with a receipt.
    Done { channel: ChannelId, confirm: bool },
    /// The chain names pekos hosted here that are not in this computer's
    /// copy of the group yet (it may not hold the group at all). Each is
    /// admitted, or declines with a `leave`, by the host
    /// (`TunnelHost::group_copy_from_chain`).
    Join(GroupChainCopy),
}

/// A group's chain that names pekos hosted here, checked: it passed
/// [`accept_roster_links`], and came from a member's computer.
#[derive(Debug, Clone)]
pub struct GroupChainCopy {
    pub channel: ChannelId,
    /// The computer that handed it over.
    pub source_runtime_id: String,
    pub roster: Arc<Roster>,
    /// Where `source_runtime_id` reaches the chain's members.
    pub routes: Vec<InitialMember>,
    /// The signing DIDs of the pekos hosted here that the chain names
    /// and that are not in this computer's copy yet.
    pub pekos: Vec<String>,
    /// The frame's id, confirmed once the copy is made.
    pub request_id: String,
}

impl GroupChainCopy {
    /// Whether the frame was queued for this computer (and so is
    /// answered with a receipt).
    #[must_use]
    pub fn confirmed(&self) -> bool {
        !self.request_id.starts_with(PLAIN_FRAME)
    }
}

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
                    // A route kept by a peko's signing DID (a remote row).
                    .or_else(|| actor.route().map(|r| r.id().to_string()))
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
        links: &[RosterLink],
    ) -> ChainVerdict {
        accept_roster_links(
            channel.as_str(),
            Held::Nothing,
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
        // What a copy without a chain records (rule 3, the upgrade rule):
        // its owner, and the signing key its registry holds for a peko
        // owner.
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
        let verdict = accept_roster_links(
            channel.as_str(),
            match &held {
                Some(roster) => Held::Chain(roster),
                None => Held::Unchained {
                    owner: &owner,
                    owner_key: owner_key.as_deref(),
                },
            },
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
    pub(crate) async fn adopt_roster(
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
        let ahead_before = (*roster).clone();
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
            // ADR-150 §4.4: a peko added on another computer gets its
            // copy from the chain, queued until that computer has it.
            self.queue_peko_copies(channel, &roster, Some(&ahead_before))
                .await;
            // ADR-150 D7: PekoHub keeps a registered group's chain.
            self.publish_chain_if_registered(channel).await;
        }
        Ok(())
    }

    /// Queue `roster`, `channel`'s chain, for the computer of each peko on
    /// it hosted elsewhere that `before` did not name (every one, with
    /// `before` `None`). That computer makes its copy of the group from it
    /// (ADR-150 §4.4), or takes it for a copy it holds without a chain.
    pub(super) async fn queue_peko_copies(
        &self,
        channel: &ChannelId,
        roster: &Roster,
        before: Option<&Roster>,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let rows = self
            .local
            .list_remote_members(channel)
            .await
            .unwrap_or_default();
        let mut queued: Vec<String> = Vec::new();
        for member in roster.members().filter(|m| is_peko(&m.address)) {
            if before.is_some_and(|before| before.is_member(&member.address)) {
                continue;
            }
            let runtime = rows
                .iter()
                .find(|r| r.principal_id == member.address)
                .map(|r| r.runtime_id.clone())
                .or_else(|| member.runtime.clone());
            let Some(runtime) = runtime.filter(|r| *r != ctx.caller_runtime_id) else {
                continue;
            };
            if queued.contains(&runtime) {
                continue;
            }
            if let Err(e) = self
                .send_queued(
                    &ctx,
                    &runtime,
                    OutboxItem::Roster {
                        channel: channel.clone(),
                    },
                )
                .await
            {
                warn!(%channel, recipient = %runtime, "a peko's computer was not handed the group: {e}");
            }
            queued.push(runtime);
        }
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

    /// A group a person here owns starts its chain when it is created
    /// (ADR-150 D2), when this computer can sign for them; a peko's group
    /// gets its chain when it is first shared ([`Self::share_chain`]).
    /// Returns whether the group has a chain now.
    pub(super) async fn start_roster(&self, channel: &ChannelId) -> bool {
        if self.roster(channel).await.is_some() {
            return true;
        }
        if self.person_owner_here(channel).await.is_none() {
            return false;
        }
        match self.mint_chain(channel, None).await {
            Ok(()) => true,
            Err(why) => {
                debug!(%channel, "this group stays on this computer for now: {why}");
                false
            }
        }
    }

    /// ADR-150 §4.4: every group that reaches a second computer runs on
    /// its chain, started before anything leaves this one: the first
    /// invitation of someone elsewhere, adding a peko hosted elsewhere,
    /// registering on PekoHub (`registering`: with this visibility,
    /// `true` = public), minting a link. Returns the chain, started here
    /// when the group had none (and then handed to every computer the
    /// copy already reaches, queued for each peko's).
    ///
    /// # Errors
    ///
    /// The group cannot be shared, in words for the person or peko that
    /// tried: its owner is not on this computer or not signed in here, or
    /// someone in it cannot be named by a chain (they are named, with
    /// what to do).
    pub(super) async fn share_chain(
        &self,
        channel: &ChannelId,
        registering: Option<bool>,
    ) -> Result<Arc<Roster>, String> {
        if let Some(roster) = self.roster(channel).await {
            return Ok(roster);
        }
        Box::pin(self.mint_chain(channel, registering)).await?;
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| "the group's roster chain was not kept".to_string())?;
        info!(%channel, "this group now has a roster chain");
        self.push_roster(channel, &[]).await;
        self.queue_peko_copies(channel, &roster, None).await;
        Ok(roster)
    }

    /// Whether `channel`'s owner is a peko hosted here, with its key.
    async fn peko_owner_here(&self, channel: &ChannelId) -> bool {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return false;
        };
        let Ok(owner) = self.local.group_owner(channel).await else {
            return false;
        };
        let Ok(info) = self.local.resolve_actor(&owner).await else {
            return false;
        };
        match info.local_id.filter(|_| info.kind == "principal") {
            Some(local_id) => ctx
                .principal_keys
                .did_for_principal(&PrincipalId(local_id))
                .await
                .is_some(),
            None => false,
        }
    }

    /// Who in `channel` a chain cannot name: each one's name, and why.
    async fn unnameable_members(&self, channel: &ChannelId) -> Vec<String> {
        let mut out = Vec::new();
        for subject in ChannelPort::list_members(self, channel)
            .await
            .unwrap_or_default()
        {
            if self.roster_address(None, &subject).await.is_some() {
                continue;
            }
            let info = self.local.actor_info(&subject).await;
            let name = info
                .display_name
                .clone()
                .or_else(|| info.name.clone())
                .unwrap_or_else(|| info.address.clone());
            let why = match &subject {
                ActorRef::Visitor(_) => "a visitor",
                ActorRef::User(_) if info.local_id.as_deref() == Some("local") => {
                    "you, not signed in to PekoHub"
                }
                ActorRef::User(_) => "a person on this computer without a PekoHub account",
                _ => "a peko without a signing key",
            };
            out.push(format!("{name} ({why})"));
        }
        out
    }

    /// Start `channel`'s chain on this computer, from who is in it now:
    /// the `create` link, an `add` per member, an `admin` per admin. A
    /// person's group is signed on this computer's key in their account's
    /// name, a peko's with the peko's own key. `registering`: the
    /// visibility it is about to be registered with on PekoHub.
    ///
    /// # Errors
    ///
    /// Why it cannot be (see [`Self::share_chain`]).
    pub(crate) async fn mint_chain(
        &self,
        channel: &ChannelId,
        registering: Option<bool>,
    ) -> Result<(), String> {
        let ctx = self
            .ctx
            .read()
            .await
            .clone()
            .ok_or_else(|| super::person_group::NOT_SIGNED_IN.to_string())?;
        let name = self
            .local
            .channel_name(channel)
            .await
            .map_err(|e| e.to_string())?;
        let public = match registering {
            Some(public) => public,
            None => matches!(
                self.local.hub_group(channel).await,
                Ok(Some(hub)) if hub.visibility == peko_channel::GroupVisibility::Public
            ),
        };
        // Who owns it, and the key that signs for them here.
        let (owner, first, key) = if let Some(owner) = self.person_owner_here(channel).await {
            let info = self.local.actor_info(&owner).await;
            let address = info
                .hub_address()
                .filter(|a| is_person(a))
                .ok_or_else(|| super::person_group::NOT_SIGNED_IN.to_string())?;
            match self.signer_device(&address, &ctx.caller_runtime_id) {
                SignerDevice::On => {}
                SignerDevice::ListNotHeld => {
                    self.ask_device_list(&address).await;
                    return Err(
                        "This computer is still fetching your PekoHub account's list \
                                of computers; try again in a moment"
                            .into(),
                    );
                }
                SignerDevice::RemovedAt(_) | SignerDevice::Never => {
                    return Err("This computer is not on your PekoHub account's list of \
                                computers; sign in again on it"
                        .into())
                }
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
            (owner, payload, Arc::clone(&ctx.signing_key))
        } else {
            let owner = self
                .local
                .group_owner(channel)
                .await
                .map_err(|e| e.to_string())?;
            let not_here = || {
                format!(
                    "This group's owner ({owner}) is not on this computer: only their \
                     computer can share the group the first time"
                )
            };
            let info = self
                .local
                .resolve_actor(&owner)
                .await
                .map_err(|_| not_here())?;
            let local_id = info
                .local_id
                .clone()
                .filter(|_| info.kind == "principal")
                .ok_or_else(not_here)?;
            let did = ctx
                .principal_keys
                .did_for_principal(&PrincipalId(local_id))
                .await
                .filter(|did| is_peko(did))
                .ok_or_else(not_here)?;
            let key = ctx
                .principal_keys
                .signing_key_for_did(&did)
                .await
                .ok_or_else(not_here)?;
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
            (info.subject(), payload, key)
        };
        // Everyone in it must be named on the chain: a copy follows its
        // chain, and would drop whoever it does not name.
        let blockers = self.unnameable_members(channel).await;
        if !blockers.is_empty() {
            return Err(format!(
                "{NOT_SHAREABLE} This group can't be shared yet: {} can't be on a shared \
                 group's member list. Remove them from the group, or have them sign in to \
                 PekoHub, then try again",
                blockers.join(", ")
            ));
        }
        let address = first.by.clone();
        let mut ahead = Roster::replay(channel.as_str(), &[sign_link(&key, &first)])
            .map_err(|e| format!("the group's first link does not fold: {e:?}"))?;
        if let Some(why) = self
            .sign_pending_adds(channel, &mut ahead, Some(&owner), None)
            .await
        {
            return Err(why);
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
        match self
            .take_roster(channel, &ctx.caller_runtime_id, ahead.links(), &[])
            .await
        {
            RosterTaken::Taken => {
                self.publish_chain_if_registered(channel).await;
                Ok(())
            }
            other => Err(format!("the group's roster chain was not kept: {other:?}")),
        }
    }

    /// ADR-150 §4.4, when the engine starts: a group made before every
    /// shared group had a chain gets one from its owner's computer, from
    /// who is in it now, when it already reaches another computer (or is
    /// on PekoHub). It is handed to the computers the copy reaches, queued
    /// for each peko's; their copies take it once, by the upgrade rule of
    /// `accept_roster_links`. A person's group goes from the computer that
    /// group's roster came from before, so that two of their computers do
    /// not each start one. A group that cannot have a chain (someone in it
    /// a chain cannot name) stays on this computer, and nothing of it
    /// crosses any more.
    pub(crate) async fn mint_rosters(&self) {
        let Ok(groups) = self.local.groups().await else {
            return;
        };
        let me = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone());
        for channel in groups {
            if self.roster(&channel).await.is_some() {
                continue;
            }
            let shared = matches!(self.local.hub_group(&channel).await, Ok(Some(_)))
                || self
                    .local
                    .list_remote_members(&channel)
                    .await
                    .is_ok_and(|rows| !rows.is_empty());
            if !shared {
                continue;
            }
            if self.person_owner_here(&channel).await.is_some() {
                let home = self.local.legacy_group_home(&channel).await.ok().flatten();
                if home.is_some() && home != me {
                    continue;
                }
            } else if !self.peko_owner_here(&channel).await {
                debug!(%channel, "this group's chain comes from its owner's computer");
                continue;
            }
            match self.share_chain(&channel, None).await {
                Ok(_) => {}
                Err(why) => warn!(
                    %channel,
                    "this group has no roster chain, so it stays on this computer and no \
                     longer syncs with others: {why}"
                ),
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

    /// The `tunnel_group_roster` frame of this copy's chain of `channel`
    /// for `peer`, under `request_id`.
    pub(super) async fn roster_envelope(
        &self,
        ctx: &crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx,
        request_id: &str,
        channel: &ChannelId,
        peer: &str,
    ) -> Result<TunnelMessage, String> {
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| format!("{channel} has no roster chain here"))?;
        let statement = GroupRosterStatement {
            v: GROUP_ROSTER_VERSION.into(),
            runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            channel_id: channel.as_str().to_string(),
            links: roster.links().to_vec(),
            routes: self.route_rows(channel, &roster).await,
            iat: chrono::Utc::now().timestamp(),
        };
        Ok(TunnelMessage::TunnelGroupRoster {
            request_id: request_id.to_string(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            statement: jws_sign(
                &ctx.signing_key,
                &serde_json::to_vec(&statement).expect("roster serializes"),
            ),
        })
    }

    /// Hand `peer` this copy's chain of `channel`, once (not queued).
    pub(super) async fn send_roster(&self, channel: &ChannelId, peer: &str) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let request_id = format!("{PLAIN_FRAME}{}", uuid::Uuid::new_v4().simple());
        let Ok(msg) = self.roster_envelope(&ctx, &request_id, channel, peer).await else {
            return;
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

    /// Another computer handed over a roster chain (ADR-150 D2). For a
    /// group held here it is taken only through [`Self::take_roster`]; a
    /// sender whose chain lost a fork, or is behind, is handed this
    /// copy's. A chain that names pekos hosted here that are not in this
    /// copy (or for a group not held here at all) goes back to the caller
    /// as [`RosterArrival::Join`], once it checks out and comes from a
    /// member's computer (ADR-150 §4.4).
    pub(crate) async fn on_group_roster(
        &self,
        source: &str,
        request_id: &str,
        compact: &str,
    ) -> Option<RosterArrival> {
        let ctx = self.ctx.read().await.clone()?;
        let key = did_key_to_verifying_key(source).ok()?;
        let Ok((_, bytes)) = jws_verify(&key, compact) else {
            debug!(%source, "a group roster failed verification");
            return None;
        };
        let statement = serde_json::from_slice::<GroupRosterStatement>(&bytes).ok()?;
        if statement.v != GROUP_ROSTER_VERSION
            || statement.runtime_id != source
            || statement.recipient_runtime_id != ctx.caller_runtime_id
            || (chrono::Utc::now().timestamp() - statement.iat).abs() > FRESH_FOR_SECS
        {
            debug!(%source, "a group roster is not for this computer, or stale");
            return None;
        }
        let channel = ChannelId::parse(&statement.channel_id)
            .filter(|c| c.as_str() == statement.channel_id)?;
        let confirm = !request_id.starts_with(PLAIN_FRAME);
        let held = matches!(
            self.local.conversation_kind(&channel).await,
            Ok(ConversationKind::Group)
        );
        if held {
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
                RosterTaken::Unchanged => {}
                RosterTaken::Waiting | RosterTaken::Refused(_) => return None,
            }
            let roster = self.roster(&channel).await?;
            let pekos = self.pekos_to_admit(&channel, &roster).await;
            if pekos.is_empty() {
                return Some(RosterArrival::Done { channel, confirm });
            }
            return Some(RosterArrival::Join(GroupChainCopy {
                channel,
                source_runtime_id: source.to_string(),
                roster,
                routes: statement.routes,
                pekos,
                request_id: request_id.to_string(),
            }));
        }
        if self.local.conversation_kind(&channel).await.is_ok() {
            // Held, as something else than a group.
            return None;
        }
        // Not held here: a copy is made only for a peko hosted here that
        // the chain names, from a chain that checks out, handed over by a
        // member's computer.
        let roster = match self.check_offered_roster(&channel, &statement.links) {
            ChainVerdict::Taken { roster, .. } => Arc::new(*roster),
            ChainVerdict::Wait { account } | ChainVerdict::Refused { account, .. } => {
                // Asked for; the sender queues it again until it is taken.
                self.ask_device_list(&account).await;
                return None;
            }
            other => {
                debug!(%channel, %source, "a chain for a group not held here was refused: {other:?}");
                return None;
            }
        };
        let pekos = self.pekos_to_admit(&channel, &roster).await;
        if pekos.is_empty() {
            debug!(%channel, %source, "a chain for a group not held here names no peko hosted here");
            return None;
        }
        if !self.offered_by_member(&roster, source) {
            self.audit_roster_refused(
                &channel,
                source,
                "a chain for a group not held here came from a computer no member is on",
            )
            .await;
            return None;
        }
        Some(RosterArrival::Join(GroupChainCopy {
            channel,
            source_runtime_id: source.to_string(),
            roster,
            routes: statement.routes,
            pekos,
            request_id: request_id.to_string(),
        }))
    }

    /// The pekos hosted here that `roster` names and that are not in this
    /// computer's copy of `channel` (there may be no copy).
    async fn pekos_to_admit(&self, channel: &ChannelId, roster: &Roster) -> Vec<String> {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return Vec::new();
        };
        let here = self.local.list_members(channel).await.unwrap_or_default();
        let mut out = Vec::new();
        for member in roster.members().filter(|m| is_peko(&m.address)) {
            if ctx
                .principal_keys
                .signing_key_for_did(&member.address)
                .await
                .is_none()
            {
                continue;
            }
            let mut joined = false;
            for subject in &here {
                if self.local.signing_did_of(subject).as_deref() == Some(member.address.as_str()) {
                    joined = true;
                    break;
                }
            }
            if !joined {
                out.push(member.address.clone());
            }
        }
        out
    }

    /// Whether `source` is a member's computer by `roster` alone: on a
    /// person member's device list (held here), or where the chain says a
    /// peko member is.
    fn offered_by_member(&self, roster: &Roster, source: &str) -> bool {
        roster.members().any(|m| {
            if is_person(&m.address) {
                self.signer_device(&m.address, source) == SignerDevice::On
            } else {
                m.runtime.as_deref() == Some(source)
            }
        })
    }

    /// A peko hosted here was not admitted to a group whose chain named
    /// it: it leaves, with a `leave` link signed with its key, handed to
    /// `source` (and, for a group held here, to every member's computer).
    pub(crate) async fn decline_from_chain(&self, copy: &GroupChainCopy, peko: &str) {
        let leave = RosterOp::Leave { successor: None };
        if self.roster(&copy.channel).await.is_some() {
            if let Err(e) = self.sign_roster_link(&copy.channel, peko, leave).await {
                debug!(channel = %copy.channel, "the peko's leave was not signed: {e}");
                return;
            }
            self.push_roster(&copy.channel, std::slice::from_ref(&copy.source_runtime_id))
                .await;
            return;
        }
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let mut ahead = (*copy.roster).clone();
        if let Err(e) = self.sign_onto(&mut ahead, peko, leave).await {
            debug!(channel = %copy.channel, "the peko's leave was not signed: {e}");
            return;
        }
        let statement = GroupRosterStatement {
            v: GROUP_ROSTER_VERSION.into(),
            runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: copy.source_runtime_id.clone(),
            channel_id: copy.channel.as_str().to_string(),
            links: ahead.links().to_vec(),
            routes: Vec::new(),
            iat: chrono::Utc::now().timestamp(),
        };
        let msg = TunnelMessage::TunnelGroupRoster {
            request_id: format!("{PLAIN_FRAME}{}", uuid::Uuid::new_v4().simple()),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: copy.source_runtime_id.clone(),
            statement: jws_sign(
                &ctx.signing_key,
                &serde_json::to_vec(&statement).expect("roster serializes"),
            ),
        };
        if let Err(e) = handle.send(msg) {
            debug!(channel = %copy.channel, "the peko's leave was not sent: {e}");
        }
    }

    /// ADR-150 D6: whether `roster`, the chain that names the peko `peko`
    /// (its signing DID), answers `request`, that peko's request to join
    /// with a link. All of these hold:
    ///
    /// - the link's maker is the owner or an admin at the chain's head,
    ///   and the peko is a member there, added by an `add` that names the
    ///   link's nonce;
    /// - when the maker is an admin, that `add` is signed by the maker:
    ///   anyone can start a chain of their own and make someone an admin
    ///   in it, but no one else can sign as that admin.
    ///
    /// A request with no link (a join by ID) answers nothing.
    pub(crate) fn chain_answers_join_request(
        roster: &Roster,
        request: &peko_channel::PekoJoinRequest,
        peko: &str,
    ) -> bool {
        let (Some(by), Some(nonce)) = (request.link_by.as_deref(), request.link_nonce.as_deref())
        else {
            return false;
        };
        let by_owner = roster.owner() == Some(by);
        (by_owner || roster.admins().any(|a| a == by))
            && roster.is_member(peko)
            && roster.payloads().iter().any(|link| {
                matches!(&link.op, RosterOp::Add { member, link: Some(n) }
                    if member.address == peko && n == nonce)
                    && (by_owner || link.by == by)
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
                "This group cannot be handed over yet: it has no signed roster (a group gets one \
                 once it is shared with another computer or registered on PekoHub, with \
                 everyone in it on PekoHub)",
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
