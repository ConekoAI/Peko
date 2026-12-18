//! A registered group has no home computer (ADR-150 D6, D7, D9; phase
//! 4). A child module of `tunnel_channel_port` so it shares the port's
//! store, outbox and tunnel context.
//!
//! - **PekoHub's copy of the chain.** A member's computer hands PekoHub
//!   the group's roster chain ([`TunnelChannelPort::publish_chain`]) and
//!   PekoHub says when its copy ends somewhere new
//!   ([`TunnelChannelPort::on_chain_head`]). PekoHub stores, serves and
//!   routes; it is never believed. Every link PekoHub serves is taken
//!   only by [`TunnelChannelPort::take_hub_chain`], which is
//!   `roster_chain::accept_roster_links` with the strict device-list
//!   rule, as for a chain from any computer.
//! - **Joining without a home.** A person or a peko asks PekoHub
//!   ([`TunnelChannelPort::ask_group_join`]); PekoHub hands the request
//!   to a connected computer of the owner or an admin (any member's for
//!   a public group), which decides by the chain it holds
//!   ([`TunnelChannelPort::on_group_join_ask`],
//!   `roster_chain::join_admission`).
//! - **Invite links** are signed by the owner or an admin on any of
//!   their computers ([`TunnelChannelPort::invite_link_by_chain`]) and
//!   revoked on the chain.
//! - **A person's new computer** finds their groups in PekoHub's list,
//!   checks each chain itself and catches up from any member
//!   ([`TunnelChannelPort::join_from_hub_chain`]).
//!
//! A group held without a chain (one that never left its computer, or
//! holds someone a chain cannot name) is not joined from PekoHub.

use std::sync::Arc;
use std::time::Duration;

use peko_channel::{
    ChannelId, ChannelPort, ConversationKind, GroupInvitation, GroupVisibility, HubGroup,
    InviteLink, Registration,
};
use peko_protocol::channel::{InitialMember, RosterLink};
use peko_subject::{ActorRef, Route};
use tracing::{debug, info, warn};

use super::group_people::hub_person;
use super::group_roster::RosterTaken;
use super::{OutboxItem, TunnelChannelPort};
use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;
use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::roster_chain::{
    is_peko, is_person, join_admission, peek_invite_link, sign_invite_link, ChainVerdict,
    InviteLinkToken, Roster, RosterMember, RosterOp, SignerDevice, INVITE_LINK_VERSION,
};
use crate::tunnel::{
    sign_history, verify_group_join_ask, AccountGroup, GroupJoinAskPayload, TunnelMessage,
    GROUP_JOIN_ASK_SECS, GROUP_JOIN_ASK_VERSION,
};

/// What `from` is when a chain comes from PekoHub's copy and not from a
/// computer. It is no `did:key`, so it is nobody's home and no member's
/// computer: rule 3 of `accept_roster_links` never passes it, and no
/// route is taken from it.
pub(crate) const PEKOHUB: &str = "pekohub";

/// How long an admitting computer waits for a device list it asked for.
const LIST_WAIT: Duration = Duration::from_secs(5);

fn person_address(account: &str) -> String {
    format!("user:hub:{account}")
}

impl TunnelChannelPort {
    // ── PekoHub's copy of the chain ─────────────────────────────────────

    /// Hand PekoHub this computer's chain of `channel` (ADR-150 D7).
    /// PekoHub keeps what it lacks; a group it does not know, or a chain
    /// it will not take from this computer, is only logged. If PekoHub's
    /// copy ends elsewhere, its chain is asked for and checked like any
    /// other ([`Self::take_hub_chain`]).
    pub(crate) async fn publish_chain(&self, channel: &ChannelId) {
        let Some(roster) = self.roster(channel).await else {
            return;
        };
        let group_id = self
            .local
            .hub_group(channel)
            .await
            .ok()
            .flatten()
            .map(|hub| hub.id);
        let request_id = format!("gchain_{}", uuid::Uuid::new_v4().simple());
        let answer = self
            .ask_hub(
                &request_id,
                TunnelMessage::GroupChainPublish {
                    request_id: request_id.clone(),
                    group_id: group_id.clone(),
                    channel_id: channel.as_str().into(),
                    links: roster.links().to_vec(),
                },
            )
            .await;
        match answer {
            Ok(TunnelMessage::GroupChainPublished { group_id, .. }) => {
                // PekoHub lists the group for this computer's person now:
                // their other computers look the account's groups up
                // again and join it from this chain (ADR-092 D4).
                let newly_mine = self
                    .group_rosters
                    .tell_devices
                    .lock()
                    .unwrap()
                    .remove(channel.as_str());
                if newly_mine {
                    self.tell_other_devices().await;
                }
                // A member's copy learns the group's ID here.
                if self.local.hub_group(channel).await.ok().flatten().is_none() {
                    let visibility = if roster.public() {
                        GroupVisibility::Public
                    } else {
                        GroupVisibility::InviteOnly
                    };
                    let _ = self
                        .local
                        .update_hub_group(channel, |old| {
                            old.unwrap_or(HubGroup {
                                id: group_id,
                                page: String::new(),
                                visibility,
                                links: Vec::new(),
                            })
                        })
                        .await;
                }
            }
            Ok(TunnelMessage::GroupChainRejected { message, hash, .. }) => {
                debug!(%channel, "PekoHub did not take this group's roster chain: {message}");
                // PekoHub's copy ends elsewhere: see what it holds. It
                // is taken only if it checks out and wins here.
                if hash.is_some_and(|hash| hash != roster.head().hash) {
                    if let Ok(links) = self.fetch_hub_chain(group_id.as_deref(), channel).await {
                        // Not handed back when PekoHub's branch loses
                        // here: PekoHub just refused this computer's.
                        self.take_hub_links(channel, &links, false).await;
                    }
                }
            }
            Ok(_) => {}
            Err(e) => debug!(%channel, "this group's roster chain was not handed to PekoHub: {e}"),
        }
    }

    /// After a change to a chain: hand it to PekoHub when this computer
    /// knows the group is registered there. A group it has not heard of
    /// is asked about when the tunnel comes up ([`Self::publish_chains`]).
    pub(super) async fn publish_chain_if_registered(&self, channel: &ChannelId) {
        if matches!(self.local.hub_group(channel).await, Ok(Some(_))) {
            self.publish_chain_soon(channel);
        }
    }

    /// [`Self::publish_chain`], without waiting for PekoHub.
    pub(super) fn publish_chain_soon(&self, channel: &ChannelId) {
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let port = self.clone();
        let channel = channel.clone();
        tokio::spawn(async move { port.publish_chain(&channel).await });
    }

    /// The tunnel is up: hand PekoHub the chain of every group this
    /// computer holds one for (ADR-150 D9b). A chain PekoHub already has
    /// changes nothing there.
    pub(crate) async fn publish_chains(&self) {
        let Ok(groups) = self.local.groups().await else {
            return;
        };
        for channel in groups {
            self.publish_chain(&channel).await;
        }
    }

    /// Ask PekoHub for its copy of a group's chain, from its first link.
    async fn fetch_hub_chain(
        &self,
        group_id: Option<&str>,
        channel: &ChannelId,
    ) -> anyhow::Result<Vec<RosterLink>> {
        let request_id = format!("gchain_{}", uuid::Uuid::new_v4().simple());
        match self
            .ask_hub(
                &request_id,
                TunnelMessage::GroupChainRequest {
                    request_id: request_id.clone(),
                    group_id: group_id.map(str::to_owned),
                    channel_id: channel.as_str().into(),
                    from_seq: None,
                },
            )
            .await?
        {
            TunnelMessage::GroupChain {
                channel_id,
                from_seq: 0,
                links,
                ..
            } if channel_id == channel.as_str() => Ok(links),
            other => anyhow::bail!("unexpected answer from PekoHub: {other:?}"),
        }
    }

    /// ADR-150 D7: take `links`, PekoHub's copy of the roster chain of
    /// `channel` from its first link. This is the only way a link
    /// PekoHub serves gets into a group this computer holds, and it is
    /// [`Self::take_roster`], so `roster_chain::accept_roster_links`,
    /// with nothing relaxed for PekoHub:
    ///
    /// - every link not held is checked by its own signature, by what
    ///   its signer may do at that point of the chain, and (a person's
    ///   link) by the signer's device list as this computer holds it,
    ///   with no first-contact allowance;
    /// - a chain that does not start with the first link held here is
    ///   refused and logged at Security severity, as is any link that
    ///   does not check out;
    /// - a shorter copy of what is held changes nothing;
    /// - a group held without a chain takes none from PekoHub (rule 3:
    ///   only from its home);
    /// - no route is taken from PekoHub.
    ///
    /// So PekoHub can withhold a chain or serve an old one, and cannot
    /// make this computer accept a change to who is in a group.
    pub(crate) async fn take_hub_chain(
        &self,
        channel: &ChannelId,
        links: &[RosterLink],
    ) -> RosterTaken {
        self.take_hub_links(channel, links, true).await
    }

    /// [`Self::take_hub_chain`]. `hand_back`: when PekoHub's branch
    /// loses a fork here, hand PekoHub this computer's chain (which it
    /// takes from an owner's or admin's computer).
    async fn take_hub_links(
        &self,
        channel: &ChannelId,
        links: &[RosterLink],
        hand_back: bool,
    ) -> RosterTaken {
        if links.is_empty() {
            return RosterTaken::Unchanged;
        }
        let taken = self.take_roster(channel, PEKOHUB, links, &[]).await;
        match &taken {
            RosterTaken::Taken => {
                debug!(%channel, "roster chain taken from PekoHub's copy");
                // Others this copy reaches may be behind too.
                self.push_roster(channel, &[]).await;
            }
            RosterTaken::Lost if hand_back => self.publish_chain_soon(channel),
            RosterTaken::Lost
            | RosterTaken::Unchanged
            | RosterTaken::Waiting
            | RosterTaken::Refused(_) => {}
        }
        taken
    }

    /// PekoHub says its copy of a group's chain ends at `seq`, `hash`
    /// (ADR-150 D7). A computer that holds another end asks for the
    /// chain and checks it ([`Self::take_hub_chain`]); one that still
    /// holds more than PekoHub afterwards hands PekoHub its own.
    pub(crate) async fn on_chain_head(
        &self,
        group_id: &str,
        channel_id: &str,
        seq: u64,
        hash: &str,
    ) {
        let Some(channel) = ChannelId::parse(channel_id).filter(|c| c.as_str() == channel_id)
        else {
            return;
        };
        let Some(roster) = self.roster(&channel).await else {
            return;
        };
        // A member's computer learns here that its group is on PekoHub,
        // and under which ID: an admin needs it to make invite links, and
        // every member's computer hands PekoHub the chain from then on.
        // The ID is PekoHub's own name for the group; nothing about who is
        // in it is taken from this.
        if !group_id.is_empty()
            && self
                .local
                .hub_group(&channel)
                .await
                .ok()
                .flatten()
                .is_none()
        {
            let visibility = if roster.public() {
                GroupVisibility::Public
            } else {
                GroupVisibility::InviteOnly
            };
            let id = group_id.to_string();
            let _ = self
                .local
                .update_hub_group(&channel, |old| {
                    old.unwrap_or(HubGroup {
                        id,
                        page: String::new(),
                        visibility,
                        links: Vec::new(),
                    })
                })
                .await;
            self.publish_chain_soon(&channel);
        }
        let head = roster.head();
        if head.seq == seq && head.hash == hash {
            return;
        }
        let group_id = self
            .local
            .hub_group(&channel)
            .await
            .ok()
            .flatten()
            .map(|hub| hub.id);
        let links = match self.fetch_hub_chain(group_id.as_deref(), &channel).await {
            Ok(links) => links,
            Err(e) => {
                debug!(%channel, "PekoHub's copy of the roster chain was not read: {e}");
                return;
            }
        };
        if self.take_hub_chain(&channel, &links).await == RosterTaken::Unchanged
            && links.len() < roster.links().len()
        {
            self.publish_chain_soon(&channel);
        }
    }

    /// A chain from PekoHub's copy waited for a signer's device list,
    /// which is here now: read PekoHub's copy again and check it.
    pub(super) async fn retake_hub_chain(&self, channel: &ChannelId) {
        // A group of this account that is not here yet: join it now.
        if self.local.conversation_kind(channel).await.is_err() {
            self.sync_account_groups().await;
            return;
        }
        let group_id = self
            .local
            .hub_group(channel)
            .await
            .ok()
            .flatten()
            .map(|hub| hub.id);
        if let Ok(links) = self.fetch_hub_chain(group_id.as_deref(), channel).await {
            self.take_hub_chain(channel, &links).await;
        }
    }

    // ── A person's new computer ─────────────────────────────────────────

    /// ADR-150 D7: a group PekoHub lists for this computer's account,
    /// which is not here yet. PekoHub's copy of its chain is checked as
    /// a chain from anyone is (`accept_roster_links`, nothing held, the
    /// strict device-list rule); the group is joined only when the chain
    /// names this account a member. Its posts then come from any member
    /// (D5). PekoHub lists a group for an account only once one of that
    /// account's computers handed it the chain, so a group someone only
    /// added this person to is not joined this way.
    pub(super) async fn join_from_hub_chain(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        group: &AccountGroup,
        channel: &ChannelId,
        account: &str,
    ) -> anyhow::Result<()> {
        let links = self.fetch_hub_chain(Some(&group.group_id), channel).await?;
        anyhow::ensure!(!links.is_empty(), "PekoHub holds no roster chain for it");
        let roster = match self.check_offered_roster(channel, PEKOHUB, &links) {
            ChainVerdict::Taken { roster, .. } => *roster,
            ChainVerdict::Wait { account: signer }
            | ChainVerdict::Refused {
                account: signer, ..
            } => {
                self.ask_device_list(&signer).await;
                // Tried again when that list arrives (`retake_hub_chain`).
                self.group_rosters
                    .waiting
                    .lock()
                    .unwrap()
                    .entry(signer.clone())
                    .or_default()
                    .insert((PEKOHUB.to_string(), channel.as_str().to_string()));
                anyhow::bail!("waiting for {signer}'s device list");
            }
            other => {
                self.audit_roster_refused(channel, PEKOHUB, &format!("{other:?}"))
                    .await;
                anyhow::bail!("PekoHub's copy of its roster chain does not check out");
            }
        };
        let me = person_address(account);
        anyhow::ensure!(
            roster.is_member(&me),
            "its roster chain does not name this person"
        );
        let first = &roster.payloads()[0];
        let RosterOp::Create { owner, .. } = &first.op else {
            anyhow::bail!("its roster chain does not start with the group");
        };
        // Where members are reached: a peko where its `add` says, a
        // person at the computers of their device list held here (a
        // route is checked again at every send, ADR-111 D5).
        let mut rows = Vec::new();
        for member in roster.members() {
            if is_peko(&member.address) {
                if let Some(runtime) = member.runtime.clone() {
                    rows.push(InitialMember {
                        principal_did: member.address.clone(),
                        runtime_id: Some(runtime),
                        hub_id: member.hub_id.clone(),
                        identity_key: member.identity_key.clone(),
                        name: member.name.clone(),
                    });
                }
                continue;
            }
            let computers: Vec<String> = self
                .device_lists
                .get()
                .and_then(|lists| lists.list(&member.address))
                .map(|list| list.computers().map(|d| d.id.clone()).collect())
                .unwrap_or_default();
            if computers.is_empty() {
                self.ask_device_list(&member.address).await;
            }
            for computer in computers {
                if computer == ctx.caller_runtime_id {
                    continue;
                }
                rows.push(InitialMember {
                    principal_did: member.address.clone(),
                    runtime_id: Some(computer),
                    hub_id: None,
                    identity_key: None,
                    name: member.name.clone(),
                });
            }
        }
        let home = first
            .device
            .clone()
            .or_else(|| owner.runtime.clone())
            .unwrap_or_default();
        let invitation = GroupInvitation {
            channel: channel.clone(),
            name: roster.name().to_string(),
            inviter: owner.address.clone(),
            home_runtime: home,
            account: account.to_string(),
            initial_members: rows,
            received_at: chrono::Utc::now(),
            requested: false,
            roster: links,
        };
        self.join_as_person(channel, &invitation, account).await?;
        self.adopt_roster(channel, roster, PEKOHUB, &[]).await?;
        self.note_hub_group(channel, group).await;
        info!(%channel, "joined a group of this account from its roster chain");
        // ADR-150 D5: what was said comes from any member.
        let port = self.clone();
        let joined = channel.clone();
        tokio::spawn(async move {
            port.group_catch_up(&joined, None, true).await;
        });
        Ok(())
    }

    /// Keep what PekoHub calls a group this computer holds (its ID and
    /// page), so an admin here can make invite links to it.
    pub(crate) async fn note_hub_group(&self, channel: &ChannelId, group: &AccountGroup) {
        // Only for a group that is here; one already known is left alone.
        if self.local.conversation_kind(channel).await.is_err()
            || self.local.hub_group(channel).await.ok().flatten().is_some()
        {
            return;
        }
        let public = match self.roster(channel).await {
            Some(roster) => roster.public(),
            None => false,
        };
        let hub = HubGroup {
            id: group.group_id.clone(),
            page: group.page_url.clone().unwrap_or_default(),
            visibility: if public {
                GroupVisibility::Public
            } else {
                GroupVisibility::InviteOnly
            },
            links: Vec::new(),
        };
        let _ = self
            .local
            .update_hub_group(channel, |old| old.unwrap_or(hub))
            .await;
    }

    /// Whether a chain-backed group is managed on this computer: its
    /// owner or an admin is this computer's person or a peko hosted
    /// here. `None` for a group without a chain, which its home manages.
    pub async fn managed_here(&self, channel: &ChannelId) -> Option<bool> {
        let roster = self.roster(channel).await?;
        let manages = RosterOp::Settings {
            public: None,
            revoke: Vec::new(),
        };
        Some(self.local_signer_for(&roster, &manages).await.is_some())
    }

    // ── Invite links ────────────────────────────────────────────────────

    /// ADR-150 D6: an invite link to a chain-backed group, signed by
    /// whoever on this computer is its owner or an admin: this
    /// computer's person on this computer's key, or a peko hosted here
    /// on its own. Any admin's computer admits with it
    /// (`roster_chain::link_admits`).
    pub(super) async fn invite_link_by_chain(
        &self,
        channel: &ChannelId,
        roster: &Roster,
        days: u32,
    ) -> anyhow::Result<(String, i64)> {
        let hub = self.local.hub_group(channel).await?.ok_or_else(|| {
            anyhow::anyhow!("Register {channel} with PekoHub first (Channel register)")
        })?;
        let manages = RosterOp::Settings {
            public: None,
            revoke: Vec::new(),
        };
        let signer = self
            .local_signer_for(roster, &manages)
            .await
            .ok_or_else(|| {
                anyhow::anyhow!("Only the group's owner or an admin makes invite links")
            })?;
        let key = self
            .roster_signer(&signer)
            .await
            .ok_or_else(|| anyhow::anyhow!("{signer} does not sign on this computer"))?;
        let days = days.clamp(1, super::group_hub::INVITE_LINK_MAX_DAYS);
        let now = chrono::Utc::now().timestamp();
        let exp = now + i64::from(days) * 86_400;
        let token = InviteLinkToken {
            v: INVITE_LINK_VERSION.into(),
            g: hub.id.clone(),
            c: channel.as_str().into(),
            by: key.address.clone(),
            device: key.device.clone(),
            n: uuid::Uuid::new_v4().to_string(),
            exp,
            uses: None,
        };
        let compact = sign_invite_link(&key.key, &token);
        let page = if hub.page.is_empty() {
            format!("https://pekohub.ai/g/{}", hub.id)
        } else {
            hub.page.clone()
        };
        self.local
            .update_hub_group(channel, |old| {
                let mut hub = old.unwrap_or(hub);
                hub.links.retain(|l| l.exp > now);
                hub.links.push(InviteLink {
                    nonce: token.n.clone(),
                    exp,
                    revoked: false,
                });
                hub
            })
            .await?;
        Ok((format!("{page}?invite={compact}"), exp))
    }

    /// ADR-150 D6: stop the invite links to a chain-backed group this
    /// computer knows of: the ones made here, and every one the chain
    /// shows admitted someone. One `settings` link, so every computer
    /// that admits refuses them alike. Returns how many were live.
    pub(super) async fn revoke_links_by_chain(
        &self,
        channel: &ChannelId,
        roster: &Roster,
    ) -> anyhow::Result<usize> {
        let now = chrono::Utc::now().timestamp();
        let mut nonces: Vec<String> = roster
            .used_links()
            .filter(|nonce| !roster.link_revoked(nonce))
            .map(str::to_owned)
            .collect();
        if self.local.hub_group(channel).await?.is_some() {
            self.local
                .update_hub_group(channel, |old| {
                    let mut hub = old.expect("registered");
                    hub.links.retain(|l| l.exp > now);
                    for link in &mut hub.links {
                        if !link.revoked && !nonces.contains(&link.nonce) {
                            nonces.push(link.nonce.clone());
                        }
                        link.revoked = true;
                    }
                    hub
                })
                .await?;
        }
        nonces.retain(|nonce| !roster.link_revoked(nonce));
        if nonces.is_empty() {
            return Ok(0);
        }
        let live = nonces.len();
        self.roster_append_here(
            channel,
            RosterOp::Settings {
                public: None,
                revoke: nonces,
            },
        )
        .await
        .map_err(|e| anyhow::anyhow!(e))?;
        Ok(live)
    }

    // ── Joining: the asker ──────────────────────────────────────────────

    /// ADR-150 D6: ask to join a registered group that has no home.
    /// PekoHub hands the request to a computer that admits, or keeps it
    /// until one connects. `peko` is the peko hosted here that asks for
    /// itself; otherwise this computer's person asks.
    pub(super) async fn ask_group_join(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        group: &AccountGroup,
        invite: Option<String>,
        peko: Option<&str>,
    ) -> anyhow::Result<()> {
        let (source_principal_did, source_hub_id) = self
            .join_asker(ctx, peko)
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        let request_id = format!("gask_{}", uuid::Uuid::new_v4().simple());
        let iat = chrono::Utc::now().timestamp();
        let payload = GroupJoinAskPayload {
            v: GROUP_JOIN_ASK_VERSION.into(),
            request_id: request_id.clone(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            source_principal_did,
            group_id: group.group_id.clone(),
            channel_id: channel.as_str().into(),
            invite,
            source_hub_id,
            name: self.local.person_display_name().await,
            iat,
            exp: iat + GROUP_JOIN_ASK_SECS,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        let answer = self
            .ask_hub(
                &request_id,
                TunnelMessage::GroupJoinAsk {
                    request_id: request_id.clone(),
                    source_runtime_id: payload.source_runtime_id,
                    source_principal_did: payload.source_principal_did,
                    group_id: payload.group_id,
                    channel_id: payload.channel_id,
                    invite: payload.invite,
                    source_hub_id: payload.source_hub_id,
                    signature,
                },
            )
            .await?;
        match answer {
            TunnelMessage::GroupJoinAsked {
                delivered, waiting, ..
            } if delivered || waiting => Ok(()),
            TunnelMessage::GroupJoinAsked { message, .. } => anyhow::bail!(
                "{}",
                message.unwrap_or_else(|| "PekoHub could not pass the request on".into())
            ),
            other => anyhow::bail!("unexpected answer from PekoHub: {other:?}"),
        }
    }

    // ── Joining: the computer that admits ───────────────────────────────

    /// ADR-150 D6: PekoHub handed this computer a request to join a
    /// group. PekoHub's handing it over admits nobody: the request must
    /// be signed by the computer it names, and
    /// [`Self::admit_by_chain`] decides by the chain held here.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn on_group_join_ask(
        &self,
        request_id: String,
        source_runtime_id: String,
        source_principal_did: String,
        group_id: String,
        channel_id: String,
        invite: Option<String>,
        source_hub_id: Option<String>,
        signature: String,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        if source_runtime_id == ctx.caller_runtime_id {
            return;
        }
        let verified = did_key_to_verifying_key(&source_runtime_id)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .and_then(|key| verify_group_join_ask(&key, &signature));
        let agrees = verified.as_ref().is_ok_and(|p| {
            p.request_id == request_id
                && p.source_runtime_id == source_runtime_id
                && p.source_principal_did == source_principal_did
                && p.group_id == group_id
                && p.channel_id == channel_id
                && p.invite == invite
                && p.source_hub_id == source_hub_id
        });
        if !agrees {
            warn!(request_id, "group join ask failed verification; dropped");
            return;
        }
        let name = verified.ok().and_then(|p| p.name);
        let Some(channel) = ChannelId::parse(&channel_id).filter(|c| c.as_str() == channel_id)
        else {
            return;
        };
        if let Err(e) = Box::pin(self.admit_by_chain(
            &ctx,
            &channel,
            &source_principal_did,
            &source_runtime_id,
            invite.as_deref(),
            source_hub_id.as_deref(),
            name.as_deref(),
        ))
        .await
        {
            info!(%channel, asker = %source_principal_did, "a request to join was refused: {e}");
        }
    }

    /// Wait a moment for `account`'s device list when it is not held
    /// (it was asked for). The strict rule is not relaxed: without the
    /// list nobody is admitted, and they ask again.
    async fn await_device_list(&self, account: &str) {
        let held = || {
            self.device_lists
                .get()
                .is_some_and(|lists| lists.list(account).is_some())
        };
        if held() {
            return;
        }
        self.ask_device_list(account).await;
        let until = tokio::time::Instant::now() + LIST_WAIT;
        while !held() && tokio::time::Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// ADR-150 D6: admit `joiner`, who asked from the computer `route`
    /// with `invite` (or without one), to the chain-backed group
    /// `channel`, by the chain this computer holds. The caller verified
    /// that `route` signed the request. Nothing PekoHub said is used.
    ///
    /// Someone is admitted only when **all** of these hold:
    ///
    /// 1. This computer holds the group with a roster chain.
    /// 2. The asker is who they say, from a computer of theirs:
    ///    - a person: `route` is on their device list as this computer
    ///      holds it (strict; the list is asked for and waited for
    ///      briefly, never assumed);
    ///    - a peko: the directory says its PekoHub ID names that signing
    ///      key, hosted on `route`.
    /// 3. `roster_chain::join_admission` lets them in by the chain: they
    ///    are on it already; or their invite link is signed by someone
    ///    who is the owner or an admin now, on a computer of that
    ///    person's device list, is not expired, not revoked on the
    ///    chain, and within its count on the chain; or, without a link,
    ///    the chain says the group is public.
    /// 4. Someone on this computer may sign their `add` at the chain's
    ///    head (`Roster::may`): the owner or an admin, or in a public
    ///    group any member for a person. The `add` names the link's
    ///    nonce, and is taken through `accept_roster_links` like any
    ///    link.
    pub(super) async fn admit_by_chain(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        joiner: &str,
        route: &str,
        invite: Option<&str>,
        hub_id: Option<&str>,
        name: Option<&str>,
    ) -> anyhow::Result<()> {
        // 1. The group, with its chain.
        anyhow::ensure!(
            self.local.conversation_kind(channel).await.ok() == Some(ConversationKind::Group),
            "no such group is held here"
        );
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| anyhow::anyhow!("this group has no roster chain here"))?;

        // 2. The asker, from a computer of theirs.
        let peko = if is_person(joiner) {
            anyhow::ensure!(hub_id.is_none(), "a person asks by their account alone");
            self.await_device_list(joiner).await;
            anyhow::ensure!(
                self.signer_device(joiner, route) == SignerDevice::On,
                "the asking computer is not on {joiner}'s device list"
            );
            None
        } else if is_peko(joiner) {
            let hub_id = hub_id.ok_or_else(|| anyhow::anyhow!("a peko asks with its Hub ID"))?;
            let resolved = ctx
                .directory
                .resolve_by_hub_id_for_user(hub_id, None)
                .await?;
            anyhow::ensure!(
                resolved.hub_id == hub_id
                    && resolved.agent_did == joiner
                    && resolved.runtime_id == route,
                "the asking peko's Hub ID does not name its key and computer"
            );
            Some(resolved)
        } else {
            anyhow::bail!("only a person on PekoHub or a peko asks to join");
        };

        // 3. The chain decides. A link's maker is checked on their
        // device list, which is asked for when it is not here.
        if let Some(maker) = invite.and_then(peek_invite_link).map(|token| token.by) {
            if is_person(&maker) {
                self.await_device_list(&maker).await;
            }
        }
        let now = chrono::Utc::now().timestamp();
        let nonce = join_admission(&roster, joiner, invite, now, &|account, device| {
            self.signer_device(account, device)
        })
        .map_err(|e| anyhow::anyhow!(e))?;

        // 4. Their `add`, signed here by whoever may.
        let subject = match &peko {
            None => hub_person(joiner)
                .map(|(person, _)| person)
                .ok_or_else(|| anyhow::anyhow!("no account"))?,
            Some(resolved) => ActorRef::Principal(Route::hub(resolved.hub_id.clone())),
        };
        if !roster.is_member(joiner) {
            let member = RosterMember {
                runtime: peko.as_ref().map(|_| route.to_string()),
                hub_id: peko.as_ref().map(|r| r.hub_id.clone()),
                identity_key: peko.as_ref().map(|r| r.identity_key.clone()),
                name: match &peko {
                    Some(resolved) => resolved.name.clone(),
                    None => name.map(str::to_owned),
                },
                address: joiner.to_string(),
            };
            let add = RosterOp::Add {
                member: member.clone(),
                link: nonce.clone(),
            };
            // The link's maker signs the `add` when they sign here: a
            // peko's computer takes its own request as answered only by
            // the maker's signature, or the owner's (ADR-150 D6).
            let maker = invite.and_then(peek_invite_link).map(|token| token.by);
            let signer = match maker {
                Some(maker)
                    if roster.may(&maker, &add).is_ok()
                        && self.roster_signer(&maker).await.is_some() =>
                {
                    Some(maker)
                }
                _ => self.local_signer_for(&roster, &add).await,
            }
            .ok_or_else(|| anyhow::anyhow!("nobody on this computer may admit them"))?;
            let by = self.roster_subject(&RosterMember::of(signer)).await;
            match &peko {
                None => {
                    let account = joiner.trim_start_matches("user:hub:");
                    let mine = self
                        .local
                        .actor_info(&ActorRef::User("local".into()))
                        .await
                        .hub_id
                        .as_deref()
                        == Some(account);
                    self.local
                        .register_actor(
                            &subject,
                            Some(account),
                            None,
                            None,
                            name.filter(|_| !mine),
                            Registration::Registered,
                        )
                        .await?;
                }
                Some(resolved) => {
                    let registration = match resolved.exposure {
                        crate::tunnel::hub_directory::ResolvedExposure::Public => {
                            Registration::Public
                        }
                        _ => Registration::Private,
                    };
                    self.local
                        .register_actor(
                            &subject,
                            Some(&resolved.hub_id),
                            Some(&resolved.agent_did),
                            Some(&resolved.identity_key),
                            resolved.name.as_deref(),
                            registration,
                        )
                        .await?;
                }
            }
            let subject = self.local.actor_info(&subject).await.subject();
            self.local.invite_as(channel, &by, &subject).await?;
            if peko.is_some()
                && !self
                    .local
                    .is_remote_member(channel, route, joiner)
                    .await
                    .unwrap_or(true)
            {
                self.local.add_remote_member(channel, route, joiner).await?;
            }
            self.roster_settle(channel, Some(&by), nonce.as_deref())
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
        }
        if peko.is_none() {
            // Their computer is told with the chain, as an invitation
            // they already said yes to: it checks the chain itself.
            if !self
                .local
                .is_remote_member(channel, route, joiner)
                .await
                .unwrap_or(true)
            {
                self.local.add_remote_member(channel, route, joiner).await?;
            }
            self.send_queued(
                ctx,
                joiner,
                OutboxItem::GroupInvitation {
                    channel: channel.clone(),
                    account: joiner.trim_start_matches("user:hub:").to_string(),
                },
            )
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        }
        self.sync_group_roster(ctx, channel).await
    }
}
