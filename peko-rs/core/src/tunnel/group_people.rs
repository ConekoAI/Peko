//! People as members of groups (ADR-092 D2). A child module of
//! `tunnel_channel_port` so it shares the port's store, outbox and
//! tunnel context.
//!
//! - The home invites a person by Hub account
//!   ([`TunnelChannelPort::invite_person`]): the roster records them and
//!   PekoHub delivers a `tunnel_group_invitation` to each of their
//!   runtimes.
//! - Each of those runtimes keeps it as a pending invitation until the
//!   person answers ([`TunnelChannelPort::answer_group_invitation`]),
//!   which joins the group here and tells the home (`tunnel_group_join`).
//! - The home records the answering runtime as the person's route and
//!   sends the roster to every route ([`TunnelChannelPort::sync_group_roster`]);
//!   a roster addressed to the person keeps their copy current
//!   ([`TunnelChannelPort::on_person_roster`]).

use super::{OutboxItem, TunnelChannelPort};
use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;
use crate::tunnel::{
    did_key_to_verifying_key, sign_history, verify_group_invitation, verify_group_join,
    GroupInvitationPayload, GroupJoinPayload, TunnelMessage, GROUP_INVITATION_VERSION,
    GROUP_JOIN_VERSION,
};
use peko_channel::{ChannelId, ChannelPort, ConversationKind, GroupInvitation, Registration};
use peko_protocol::channel::InitialMember;
use peko_subject::{ActorRef, PrincipalId};
use std::sync::Arc;
use tracing::{debug, warn};

/// `user:hub:<account>`.
fn person_address(account: &str) -> String {
    format!("user:hub:{account}")
}

/// The Hub account of a person on the tunnel, if `address` is one.
pub(super) fn hub_person(address: &str) -> Option<(ActorRef, String)> {
    match address.parse::<ActorRef>() {
        Ok(person @ ActorRef::User(_))
            if person.is_hub_route() && person.canonical_address() == address =>
        {
            let account = person.route()?.id().to_string();
            Some((person, account))
        }
        _ => None,
    }
}

impl TunnelChannelPort {
    /// The account this runtime's local user is registered under.
    async fn local_account(&self) -> Option<String> {
        self.local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_id
    }

    /// Whether `actor` is a person reached through other runtimes (not
    /// this runtime's local user).
    pub(super) async fn is_remote_person(&self, actor: &ActorRef) -> bool {
        matches!(actor, ActorRef::User(_))
            && actor.is_hub_route()
            && self.local.actor_info(actor).await.local_id.as_deref() != Some("local")
    }

    // ── The home ────────────────────────────────────────────────────────

    /// Invite a person to a group at its home (ADR-092 D2): the roster
    /// records them, and their runtimes get an invitation to answer.
    /// The caller already checked the roster change.
    pub(super) async fn invite_person(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        inviter: &ActorRef,
        person: &ActorRef,
    ) -> peko_channel::Result<()> {
        let account = person
            .route()
            .filter(|r| r.is_hub())
            .map(|r| r.id().to_string())
            .ok_or_else(|| {
                peko_channel::ChannelError::Adapter("A person is invited by Hub account".into())
            })?;
        self.local
            .register_actor(
                person,
                Some(&account),
                None,
                None,
                None,
                Registration::Registered,
            )
            .await?;
        self.local.invite_as(channel, inviter, person).await?;
        // ADR-150 D6: the `add` link first; the invitation carries the
        // chain with it.
        self.roster_settle(channel, Some(inviter), None)
            .await
            .map_err(peko_channel::ChannelError::Adapter)?;
        self.send_queued(
            ctx,
            &person_address(&account),
            OutboxItem::GroupInvitation {
                channel: channel.clone(),
                account,
            },
        )
        .await
        .map_err(peko_channel::ChannelError::Adapter)
    }

    /// Build and sign the invitation for `account` from the group's
    /// current roster.
    pub(super) async fn group_invitation_envelope(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        request_id: &str,
        channel: &ChannelId,
        account: &str,
    ) -> Result<TunnelMessage, String> {
        let person = person_address(account);
        let name = self
            .local
            .channel_name(channel)
            .await
            .map_err(|e| format!("read group name ({channel}): {e}"))?;
        let owner = self
            .local
            .group_owner(channel)
            .await
            .map_err(|e| format!("read group owner ({channel}): {e}"))?;
        let inviter = self
            .local
            .resolve_actor(&owner)
            .await
            .ok()
            .and_then(|a| a.hub_address())
            .unwrap_or(owner);
        let members = self.roster_rows(ctx, channel, &person, &person).await?;
        let members_bytes =
            serde_json::to_vec(&members).map_err(|e| format!("serialize roster: {e}"))?;
        let iat = chrono::Utc::now().timestamp();
        let payload = GroupInvitationPayload {
            v: GROUP_INVITATION_VERSION.into(),
            request_id: request_id.into(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_account: person.clone(),
            channel_id: channel.as_str().into(),
            name: name.clone(),
            inviter: inviter.clone(),
            initial_members_b64u: GroupInvitationPayload::members_b64u_of(&members_bytes),
            iat,
            exp: iat + 300,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        Ok(TunnelMessage::TunnelGroupInvitation {
            request_id: request_id.into(),
            source_runtime_id: payload.source_runtime_id,
            recipient_account: person,
            channel_id: payload.channel_id,
            name,
            inviter,
            initial_members: members,
            signature,
            roster: match self.roster(channel).await {
                Some(roster) => roster.links().to_vec(),
                None => Vec::new(),
            },
        })
    }

    /// A person answered, from `source_runtime_id` (ADR-092 D2). PekoHub
    /// relayed it only from a runtime registered to their account. On
    /// accept, that runtime becomes their route and every member gets
    /// the roster; on decline, they leave the roster.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn on_group_join(
        &self,
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        source_principal_did: String,
        channel_id: String,
        accept: bool,
        signature: String,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        if recipient_runtime_id != ctx.caller_runtime_id {
            return;
        }
        let verified = did_key_to_verifying_key(&source_runtime_id)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .and_then(|key| verify_group_join(&key, &signature));
        let agrees = verified.as_ref().is_ok_and(|p| {
            p.request_id == request_id
                && p.source_runtime_id == source_runtime_id
                && p.recipient_runtime_id == recipient_runtime_id
                && p.source_principal_did == source_principal_did
                && p.channel_id == channel_id
                && p.accept == accept
        });
        if !agrees {
            warn!(request_id, "group join failed verification; dropped");
            return;
        }
        let name = verified.ok().and_then(|p| p.name);
        let Some((person, account)) = hub_person(&source_principal_did) else {
            return;
        };

        let channel = ChannelId(channel_id);
        if let Err(e) = self
            .apply_group_join(
                &ctx,
                &channel,
                &person,
                &account,
                &source_runtime_id,
                accept,
                name.as_deref(),
            )
            .await
        {
            debug!(%channel, "group join not applied: {e}");
            return;
        }
        self.send_receipt(&source_runtime_id, &channel, vec![request_id])
            .await;
    }

    async fn apply_group_join(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        person: &ActorRef,
        account: &str,
        route: &str,
        accept: bool,
        name: Option<&str>,
    ) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.local.conversation_kind(channel).await? == ConversationKind::Group,
            "not a group"
        );
        // ADR-150 D6: a chain-backed group's invitation is answered to
        // whichever member's computer sent it; the chain says who was
        // invited.
        let roster = self.roster(channel).await;
        let home = self.local.group_home(channel).await?;
        anyhow::ensure!(
            roster.is_some() || home.is_none_or(|h| h.runtime == ctx.caller_runtime_id),
            "this runtime is not the group's home"
        );
        let address = self.local.actor_info(person).await.address;
        let mut invited = false;
        for member in self.local.list_members(channel).await? {
            if self.local.actor_info(&member).await.address == address {
                invited = true;
            }
        }
        if let Some(roster) = &roster {
            invited = roster.is_member(&person_address(account));
            anyhow::ensure!(
                self.person_route_allowed(&person_address(account), route)
                    .await,
                "the answering computer is not on {address}'s device list"
            );
        }
        anyhow::ensure!(invited, "{address} was not invited");
        // The group names them as PekoHub does (the home's own person
        // keeps the name it has here).
        if accept && name.is_some() && self.local_account().await.as_deref() != Some(account) {
            self.local
                .register_actor(
                    person,
                    Some(account),
                    None,
                    None,
                    name,
                    Registration::Registered,
                )
                .await?;
        }
        self.outbox
            .forget_for(&person_address(account), channel)
            .await;
        if accept {
            if !self
                .local
                .is_remote_member(channel, route, &person_address(account))
                .await?
            {
                self.local
                    .add_remote_member(channel, route, &person_address(account))
                    .await?;
            }
            self.sync_group_roster(ctx, channel).await
        } else {
            // ADR-150 D2: declined: whoever here may takes them off the
            // chain again.
            if roster.is_some() {
                if let Err(e) = self
                    .roster_append_here(
                        channel,
                        crate::tunnel::roster_chain::RosterOp::Remove {
                            member: person_address(account),
                        },
                    )
                    .await
                {
                    debug!(%channel, "a declined invitation stays on the roster chain: {e}");
                }
            }
            self.local.leave_actor(channel, person).await?;
            self.report_group_roster(ctx, channel).await;
            Ok(())
        }
    }

    /// Send the group's roster to every route: each remote principal's
    /// runtime, and each runtime a person joined from (ADR-092 D2). Signed
    /// by the group's owner when it is a peko hosted here.
    pub(super) async fn sync_group_roster(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
    ) -> anyhow::Result<()> {
        // ADR-150 D2: a chain-backed group hands every member's computer
        // its chain. Only the computer older runtimes know as its home
        // also sends them the roster they understand.
        // ADR-150 D9: a group that now reaches another computer, or is
        // on PekoHub, gets its chain when its owner is here.
        if self.roster(channel).await.is_none() {
            // Boxed: this rarely-taken path would otherwise grow every
            // future that syncs a roster.
            Box::pin(self.start_roster(channel)).await;
        }
        let chain = self.roster(channel).await.is_some();
        if chain {
            self.roster_settle(channel, None, None)
                .await
                .map_err(|e| anyhow::anyhow!(e))?;
            if !self.is_home_here(channel).await {
                self.push_roster(channel, &[]).await;
                self.report_group_roster(ctx, channel).await;
                return Ok(());
            }
        }
        // ADR-150 D1: a person's group sends its roster as its owner,
        // signed by this computer.
        if self.person_owner_here(channel).await.is_some() {
            self.sync_person_roster(ctx, channel).await?;
            // The chain after the roster older runtimes follow: a copy
            // that roster just made takes its chain from this computer.
            if chain {
                self.push_roster(channel, &[]).await;
            }
            self.report_group_roster(ctx, channel).await;
            return Ok(());
        }
        // Deprecated (ADR-150 D9): a peko's group at its home also sends
        // the home-signed roster below, for runtimes that do not know
        // chains; a copy that holds the chain confirms it and changes
        // nothing by it.
        let owner = self.local.group_owner(channel).await?;
        let owner = self.local.resolve_actor(&owner).await?;
        let Some(local_id) = owner.local_id.filter(|_| owner.kind == "principal") else {
            // A chain-backed group handed to an owner elsewhere: older
            // runtimes get no more home-signed rosters (ADR-150 §4.2).
            if chain {
                self.push_roster(channel, &[]).await;
                self.report_group_roster(ctx, channel).await;
                return Ok(());
            }
            anyhow::bail!("the group's owner is not a peko hosted here");
        };
        let inviter = PrincipalId(local_id);
        let creator_did = ctx
            .principal_keys
            .did_for_principal(&inviter)
            .await
            .ok_or_else(|| anyhow::anyhow!("the owner's signing key is unavailable"))?;
        for member in self.local.list_remote_members(channel).await? {
            self.send_queued(
                ctx,
                &member.runtime_id,
                OutboxItem::Invite {
                    channel: channel.clone(),
                    inviter: inviter.clone(),
                    creator_did: creator_did.clone(),
                    invitee: PrincipalId(member.principal_id),
                },
            )
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        }
        // The chain after the roster older runtimes follow: a copy that
        // roster just made takes its chain from this computer.
        if chain {
            self.push_roster(channel, &[]).await;
        }
        // ADR-092 D6: PekoHub hears who is in a registered group.
        self.report_group_roster(ctx, channel).await;
        Ok(())
    }

    // ── The person's runtime ────────────────────────────────────────────

    /// An invitation arrived for this runtime's person (ADR-092 D2): keep
    /// it for their answer. A group they are already in takes the roster.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn on_group_invitation(
        &self,
        request_id: String,
        source_runtime_id: String,
        recipient_account: String,
        channel_id: String,
        name: String,
        inviter: String,
        initial_members: Vec<InitialMember>,
        signature: String,
        roster: Vec<peko_protocol::channel::RosterLink>,
    ) {
        let Some(account) = self.local_account().await else {
            return;
        };
        if recipient_account != person_address(&account) {
            return;
        }
        let members_bytes = serde_json::to_vec(&initial_members).unwrap_or_default();
        let verified = did_key_to_verifying_key(&source_runtime_id)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .and_then(|key| verify_group_invitation(&key, &signature));
        let agrees = verified.as_ref().is_ok_and(|p| {
            p.request_id == request_id
                && p.source_runtime_id == source_runtime_id
                && p.recipient_account == recipient_account
                && p.channel_id == channel_id
                && p.name == name
                && p.inviter == inviter
                && p.initial_members_b64u == GroupInvitationPayload::members_b64u_of(&members_bytes)
        });
        if !agrees {
            warn!(request_id, "group invitation failed verification; dropped");
            return;
        }
        // ADR-150 D1: an invitation in a person's name comes from one of
        // that person's computers (ADR-111 D5), as their posts do. One
        // that carries a roster chain is vouched for by the chain
        // instead: it must come from a member's computer (checked when
        // the person answers, `join_by_roster`).
        if roster.is_empty()
            && hub_person(&inviter).is_some()
            && !self
                .person_route_allowed(&inviter, &source_runtime_id)
                .await
        {
            warn!(
                request_id,
                "group invitation from a computer not on its inviter's device list; dropped"
            );
            return;
        }
        let Some(channel) = ChannelId::parse(&channel_id) else {
            return;
        };
        if self
            .local
            .remote_dm_account(&channel)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some(account.as_str())
        {
            // Already in it: the home resends until an answer reaches it.
            return;
        }
        // ADR-150 D6: an invitation that carries a roster chain holds
        // only when the chain checks out and names this person a member.
        // A chain that waits for a device list is kept: the list was
        // asked for, and the chain is checked again when they answer.
        if !roster.is_empty() {
            use crate::tunnel::roster_chain::ChainVerdict;
            match self.check_offered_roster(&channel, &source_runtime_id, &roster) {
                ChainVerdict::Taken { roster: chain, .. } => {
                    if !chain.is_member(&person_address(&account)) {
                        warn!(request_id, "a group invitation whose roster chain does not name this person; dropped");
                        return;
                    }
                }
                ChainVerdict::Wait { account: signer }
                | ChainVerdict::Refused {
                    account: signer, ..
                } => self.ask_device_list(&signer).await,
                other => {
                    warn!(request_id, "a group invitation whose roster chain does not check out; dropped: {other:?}");
                    return;
                }
            }
        }
        let invitation = GroupInvitation {
            channel,
            name,
            inviter,
            home_runtime: source_runtime_id,
            account,
            initial_members,
            received_at: chrono::Utc::now(),
            requested: false,
            roster,
        };
        // ADR-150 D6: the person asked to join this group (by link or
        // ID) and a computer admitted them: its invitation, with the
        // chain, is the yes. The chain is checked again as they join.
        let asked = !invitation.roster.is_empty()
            && self
                .local
                .invitations(&invitation.account)
                .await
                .unwrap_or_default()
                .iter()
                .any(|i| i.channel == invitation.channel && i.requested);
        if let Err(e) = self.local.save_invitation(&invitation).await {
            warn!("could not keep a group invitation: {e}");
            return;
        }
        if asked {
            let port = self.clone();
            let channel = invitation.channel.clone();
            tokio::spawn(async move {
                // The chain's signers' device lists were asked for above
                // and may still be on their way: the chain is checked
                // again on each try, and nothing is joined until it
                // checks out.
                let mut tries = 0;
                loop {
                    match port.answer_group_invitation(&channel, true).await {
                        Ok(()) => break,
                        Err(e) if tries < 10 => {
                            tries += 1;
                            debug!(%channel, "a group this person asked to join is not joined yet: {e}");
                            tokio::time::sleep(std::time::Duration::from_secs(3)).await;
                        }
                        Err(e) => {
                            warn!(%channel, "a group this person asked to join was not joined: {e}");
                            break;
                        }
                    }
                }
            });
        }
    }

    /// The groups this runtime's person joined from other runtimes, with
    /// their names and homes.
    ///
    /// # Errors
    ///
    /// The runtime is not registered with PekoHub.
    pub async fn person_groups(&self) -> anyhow::Result<Vec<(ChannelId, String, Option<String>)>> {
        let account = self
            .local_account()
            .await
            .ok_or_else(|| anyhow::anyhow!("Register this runtime with PekoHub first"))?;
        Ok(self.local.person_groups(&account).await?)
    }

    /// The invitations waiting for this runtime's person.
    ///
    /// # Errors
    ///
    /// The runtime is not registered with PekoHub.
    pub async fn group_invitations(&self) -> anyhow::Result<Vec<GroupInvitation>> {
        let account = self
            .local_account()
            .await
            .ok_or_else(|| anyhow::anyhow!("Register this runtime with PekoHub first"))?;
        Ok(self
            .local
            .invitations(&account)
            .await?
            .into_iter()
            .filter(|i| !i.requested)
            .collect())
    }

    /// The person answers an invitation (ADR-092 D2): accepting joins the
    /// group here and tells its home; declining tells the home and keeps
    /// nothing.
    ///
    /// # Errors
    ///
    /// No invitation to `channel` waits, or the runtime is not registered.
    pub async fn answer_group_invitation(
        &self,
        channel: &ChannelId,
        accept: bool,
    ) -> anyhow::Result<()> {
        let account = self
            .local_account()
            .await
            .ok_or_else(|| anyhow::anyhow!("Register this runtime with PekoHub first"))?;
        let ctx = self
            .ctx
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("This runtime has no PekoHub connection"))?;
        let invitation = self
            .local
            .take_invitation(channel)
            .await?
            .filter(|i| i.account == account && !i.requested)
            .ok_or_else(|| anyhow::anyhow!("No invitation to {channel} is waiting"))?;
        if accept && !invitation.roster.is_empty() {
            if let Err(e) = self.join_by_roster(&invitation, &account).await {
                // Kept, so they can answer again.
                let _ = self.local.save_invitation(&invitation).await;
                return Err(e);
            }
        } else if accept {
            self.join_as_person(&invitation.channel, &invitation, &account)
                .await?;
        }
        self.send_queued(
            &ctx,
            &invitation.home_runtime,
            OutboxItem::GroupJoin {
                channel: channel.clone(),
                accept,
            },
        )
        .await
        .map_err(|e| anyhow::anyhow!(e))
    }

    /// ADR-150 D6: join a group from an invitation that carries its
    /// roster chain. The chain is checked as any chain is
    /// (`roster_chain::accept_roster_links`) and must name this person a
    /// member; who is in the group is then what the chain says, and the
    /// invitation's rows only say where they are reached.
    async fn join_by_roster(
        &self,
        invitation: &GroupInvitation,
        account: &str,
    ) -> anyhow::Result<()> {
        use crate::tunnel::roster_chain::{ChainVerdict, RosterOp};
        let channel = &invitation.channel;
        let me = person_address(account);
        let roster = match self.check_offered_roster(
            channel,
            &invitation.home_runtime,
            &invitation.roster,
        ) {
            ChainVerdict::Taken { roster, .. } => *roster,
            ChainVerdict::Wait { account: signer }
            | ChainVerdict::Refused {
                account: signer, ..
            } => {
                self.ask_device_list(&signer).await;
                anyhow::bail!(
                    "This computer is still checking who signed this group's member list. Try again in a moment"
                );
            }
            other => anyhow::bail!("This invitation's member list does not check out ({other:?})"),
        };
        anyhow::ensure!(
            roster.is_member(&me),
            "This invitation's member list does not name you"
        );
        let first = &roster.payloads()[0];
        let RosterOp::Create { owner, .. } = &first.op else {
            anyhow::bail!("This invitation's member list does not start with the group");
        };
        // The copy: members the chain names, at the computers the
        // invitation gives; the home older runtimes ask for is where
        // the chain began.
        let mut copy = invitation.clone();
        copy.name = roster.name().to_string();
        copy.inviter.clone_from(&owner.address);
        // The inviting computer is a member's, and a row is kept only
        // for a member of the chain at a computer the chain or their
        // device list vouches for.
        let source = invitation.home_runtime.as_str();
        // The inviting computer is a member's: on a person member's
        // device list, or where the chain says a peko member is. A row
        // is kept only for a member of the chain: a peko where the chain
        // says, a person at a computer their device list does not rule
        // out (a route is checked again at every send, ADR-111 D5).
        let vouched = |address: &str, runtime: &str, strict: bool| {
            use crate::tunnel::roster_chain::{is_person, SignerDevice};
            if is_person(address) {
                roster.is_member(address)
                    && match self.signer_device(address, runtime) {
                        SignerDevice::On => true,
                        SignerDevice::ListNotHeld => !strict,
                        SignerDevice::RemovedAt(_) | SignerDevice::Never => false,
                    }
            } else {
                roster
                    .members()
                    .any(|m| m.address == address && m.runtime.as_deref() == Some(runtime))
            }
        };
        anyhow::ensure!(
            roster.members().any(|m| vouched(&m.address, source, true)),
            "This invitation does not come from a member's computer"
        );
        copy.initial_members
            .retain(|m| match m.runtime_id.as_deref() {
                Some(runtime) => vouched(&m.principal_did, runtime, false),
                None => m.principal_did == me,
            });
        copy.home_runtime = first
            .device
            .clone()
            .unwrap_or_else(|| invitation.home_runtime.clone());
        self.join_as_person(channel, &copy, account).await?;
        self.adopt_roster(
            channel,
            roster,
            &invitation.home_runtime,
            &invitation.initial_members,
        )
        .await?;
        // ADR-150 D5: what was said before comes from any member.
        let port = self.clone();
        let joined = channel.clone();
        tokio::spawn(async move {
            port.group_catch_up(&joined, None, true).await;
            port.tell_other_devices().await;
        });
        Ok(())
    }

    /// Join (or refresh) a group as this runtime's person from a roster the
    /// home signed: record each member, then the copy.
    pub(super) async fn join_as_person(
        &self,
        channel: &ChannelId,
        invitation: &GroupInvitation,
        account: &str,
    ) -> anyhow::Result<()> {
        let me = person_address(account);
        for member in &invitation.initial_members {
            if member.principal_did == me {
                continue;
            }
            self.record_member(member).await?;
        }
        let creator = self
            .local
            .resolve_actor(&invitation.inviter)
            .await
            .map(|a| a.address)
            .unwrap_or_else(|_| invitation.inviter.clone());
        // Their other devices stay as routes (ADR-092 D4), so a post from
        // one reaches the others; this runtime is not a route to itself.
        let here = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone());
        let members: Vec<InitialMember> = invitation
            .initial_members
            .iter()
            .filter(|m| {
                m.principal_did != me
                    || m.runtime_id
                        .as_ref()
                        .is_some_and(|r| Some(r) != here.as_ref())
            })
            .cloned()
            .collect();
        self.local
            .join_remote_person(
                channel,
                &invitation.name,
                &creator,
                &members,
                account,
                &invitation.home_runtime,
            )
            .await?;
        Ok(())
    }

    /// A member of a roster the home signed, in this runtime's registry.
    async fn record_member(&self, member: &InitialMember) -> anyhow::Result<()> {
        if let Some((person, account)) = hub_person(&member.principal_did) {
            self.local
                .register_actor(
                    &person,
                    Some(&account),
                    None,
                    None,
                    member.name.as_deref(),
                    Registration::Registered,
                )
                .await?;
            return Ok(());
        }
        let Some(hub_id) = member.hub_id.as_deref() else {
            return Ok(());
        };
        self.local
            .register_actor(
                &ActorRef::Principal(peko_subject::Route::hub(hub_id.to_string())),
                Some(hub_id),
                member
                    .principal_did
                    .starts_with("did:key:")
                    .then_some(member.principal_did.as_str()),
                member.identity_key.as_deref(),
                member.name.as_deref(),
                Registration::Private,
            )
            .await?;
        Ok(())
    }

    /// A roster from the group's home addressed to this runtime's person
    /// (ADR-092 D2). A group they are in takes it. A group whose
    /// invitation waits here takes it once the roster shows the person
    /// joined from another of their runtimes. Anything else is ignored:
    /// no one adds a person to a group they did not accept.
    ///
    /// Returns whether it was applied.
    pub(crate) async fn on_person_roster(
        &self,
        channel: &ChannelId,
        name: &str,
        creator: &str,
        members: &[InitialMember],
        source_runtime_id: &str,
    ) -> anyhow::Result<bool> {
        let Some(account) = self.local_account().await else {
            return Ok(false);
        };
        let me = person_address(&account);
        let joined_here = self
            .local
            .remote_dm_account(channel)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some(account.as_str());
        if !joined_here {
            // An invitation waiting here takes the roster once it shows them
            // joined from another of their runtimes; a request they made
            // here (by link, ID, or as a new device, ADR-092 D4/D5) takes
            // it as the home's yes.
            let Some(waiting) = self
                .local
                .invitations(&account)
                .await?
                .into_iter()
                .find(|i| &i.channel == channel && i.home_runtime == source_runtime_id)
            else {
                return Ok(false);
            };
            let joined_elsewhere = members
                .iter()
                .any(|m| m.principal_did == me && m.runtime_id.is_some());
            if !(waiting.requested || joined_elsewhere) {
                return Ok(false);
            }
            let _ = self.local.take_invitation(channel).await;
        }
        let invitation = GroupInvitation {
            channel: channel.clone(),
            name: name.into(),
            inviter: creator.into(),
            home_runtime: source_runtime_id.into(),
            account: account.clone(),
            initial_members: members.to_vec(),
            received_at: chrono::Utc::now(),
            requested: false,
            roster: Vec::new(),
        };
        self.join_as_person(channel, &invitation, &account).await?;
        if !joined_here {
            // ADR-092 D3: a group just joined here catches up from its home.
            let port = self.clone();
            let joined = channel.clone();
            tokio::spawn(async move {
                if let Err(e) = port.sync_history(&joined).await {
                    debug!(channel = %joined, "group catch-up skipped: {e}");
                }
                // D4: and it follows the person to their other computers.
                port.tell_other_devices().await;
            });
        }
        Ok(true)
    }

    /// Build and sign the person's answer to `channel`'s home.
    pub(super) async fn group_join_envelope(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        request_id: &str,
        channel: &ChannelId,
        home_runtime: &str,
        accept: bool,
    ) -> Result<TunnelMessage, String> {
        let account = self
            .local_account()
            .await
            .ok_or_else(|| "Human sender has no Hub identity".to_string())?;
        let iat = chrono::Utc::now().timestamp();
        let payload = GroupJoinPayload {
            v: GROUP_JOIN_VERSION.into(),
            request_id: request_id.into(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: home_runtime.into(),
            source_principal_did: person_address(&account),
            channel_id: channel.as_str().into(),
            accept,
            name: self.local.person_display_name().await,
            iat,
            exp: iat + 300,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        Ok(TunnelMessage::TunnelGroupJoin {
            request_id: request_id.into(),
            source_runtime_id: payload.source_runtime_id,
            recipient_runtime_id: payload.recipient_runtime_id,
            source_principal_did: payload.source_principal_did,
            channel_id: payload.channel_id,
            accept,
            signature,
        })
    }
}
