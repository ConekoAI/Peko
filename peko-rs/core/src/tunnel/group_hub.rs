//! Groups on PekoHub (ADR-092 D4–D6, ADR-150 D6–D7). A child module of
//! `tunnel_channel_port` so it shares the port's store, outbox and
//! tunnel context.
//!
//! - A group is registered from a computer of its owner
//!   ([`TunnelChannelPort::register_group`]): PekoHub gives it a
//!   bare-number ID and a page. Only a group with a roster chain is
//!   registered, since joining goes by the chain.
//! - Its owner makes invite links on any of their computers
//!   ([`TunnelChannelPort::group_invite_link`], `group_chain_hub.rs`).
//! - A person or a peko joins by link
//!   ([`TunnelChannelPort::join_group`], [`TunnelChannelPort::join_group_as`]):
//!   PekoHub hands the request to a computer that may admit, which
//!   decides by the chain (`group_chain_hub.rs`).
//! - A person's new computer finds their groups
//!   ([`TunnelChannelPort::sync_account_groups`]) and joins each from
//!   PekoHub's copy of its chain.

use super::TunnelChannelPort;
use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;
use crate::tunnel::roster_chain::{InviteLinkToken, RosterMember, RosterOp};
use crate::tunnel::{AccountGroup, TunnelMessage};
use peko_channel::{
    ChannelId, ChannelPort, ConversationKind, GroupInvitation, GroupVisibility, HubGroup,
};
use peko_subject::{ActorRef, PrincipalId};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::debug;

/// Requests to PekoHub waiting for its answer, by request id.
pub(super) type HubPending =
    Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<TunnelMessage>>>>;

/// How long a request to PekoHub waits for its answer.
const HUB_WAIT: Duration = Duration::from_secs(15);
/// How long an invite link works unless asked otherwise, and at most.
pub const INVITE_LINK_DAYS: u32 = 7;
pub const INVITE_LINK_MAX_DAYS: u32 = 30;

/// What registering a group without a roster chain is refused with.
const NO_CHAIN: &str = "This group cannot go on PekoHub yet";

/// `user:hub:<account>`.
fn person_address(account: &str) -> String {
    format!("user:hub:{account}")
}

/// A group's ID and invite link from what a person pasted: a link
/// (`…/g/<id>?invite=<token>`), or a bare token.
fn parse_group_ref(input: &str) -> Option<(InviteLinkToken, &str)> {
    let input = input.trim();
    let invite = input
        .split_once("invite=")
        .map(|(_, rest)| rest.split(['&', '#']).next().unwrap_or_default())
        .unwrap_or(input);
    // ADR-150 D6: a link an owner signed.
    let token = crate::tunnel::roster_chain::peek_invite_link(invite)
        .filter(|token| token.v == crate::tunnel::roster_chain::INVITE_LINK_VERSION)?;
    Some((token, invite))
}

impl TunnelChannelPort {
    /// The account this runtime's local user is registered under.
    async fn hub_account(&self) -> Option<String> {
        self.local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_id
    }

    async fn hub_ctx(&self) -> anyhow::Result<Arc<CrossRuntimeChannelCtx>> {
        self.ctx
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("This runtime has no PekoHub connection"))
    }

    /// Send `message` to PekoHub and wait for the answer to `request_id`.
    pub(super) async fn ask_hub(
        &self,
        request_id: &str,
        message: TunnelMessage,
    ) -> anyhow::Result<TunnelMessage> {
        let ctx = self.hub_ctx().await?;
        let handle = ctx
            .tunnel
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Not connected to PekoHub"))?;
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.hub_pending
            .lock()
            .expect("hub pending")
            .insert(request_id.to_string(), reply);
        if let Err(e) = handle.send(message) {
            self.hub_pending
                .lock()
                .expect("hub pending")
                .remove(request_id);
            anyhow::bail!("Not connected to PekoHub: {e}");
        }
        match tokio::time::timeout(HUB_WAIT, answer).await {
            Ok(Ok(message)) => Ok(message),
            _ => {
                self.hub_pending
                    .lock()
                    .expect("hub pending")
                    .remove(request_id);
                anyhow::bail!("PekoHub did not answer; try again")
            }
        }
    }

    /// PekoHub answered request `request_id`. `false` when nothing waits
    /// for it.
    pub(crate) fn on_hub_answer(&self, request_id: &str, message: TunnelMessage) -> bool {
        let waiting = self
            .hub_pending
            .lock()
            .expect("hub pending")
            .remove(request_id);
        waiting.is_some_and(|reply| reply.send(message).is_ok())
    }

    // ── Registering, and invite links ───────────────────────────────────

    /// Register `channel` with PekoHub, or change its visibility (ADR-092
    /// D5). The caller already checked that the asker may manage it.
    ///
    /// A group without a roster chain gets one first (ADR-150 §4.4), on
    /// its owner's computer; one that cannot (someone in it a chain cannot
    /// name, or an owner not signed in here) is refused, since nobody
    /// could join it from PekoHub.
    pub(super) async fn register_on_hub(
        &self,
        channel: &ChannelId,
        visibility: GroupVisibility,
    ) -> anyhow::Result<HubGroup> {
        self.hub_ctx().await?;
        if let (Some(_), Ok(Some(hub))) = (
            self.roster(channel).await,
            self.local.hub_group(channel).await,
        ) {
            self.publish_chain_soon(channel);
            return Ok(hub);
        }
        let owner = self.local.group_owner(channel).await?;
        let owner_address = match self.local.resolve_actor(&owner).await.ok() {
            Some(a) if a.hub_address().is_some() => a.hub_address().expect("checked"),
            // ADR-150 D1: a signed-out person's group stays on their computer.
            Some(a) if a.kind == "user" => anyhow::bail!(super::person_group::NOT_SIGNED_IN),
            _ => {
                anyhow::bail!("The group's owner ({owner}) must be registered with PekoHub first")
            }
        };
        // ADR-150 §4.4: a registered group has a chain. It is registered
        // from a computer of its owner (PekoHub checks that); one without
        // a chain starts it here first.
        anyhow::ensure!(
            self.local.conversation_kind(channel).await? == ConversationKind::Group,
            "{channel} is not a group"
        );
        self.share_chain(channel)
            .await
            .map_err(|why| anyhow::anyhow!("{NO_CHAIN}: {why}"))?;
        let name = self.local.channel_name(channel).await?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let answer = self
            .ask_hub(
                &request_id,
                TunnelMessage::GroupRegister {
                    request_id: request_id.clone(),
                    channel_id: channel.as_str().into(),
                    name,
                    owner_address,
                    visibility: visibility.as_str().into(),
                },
            )
            .await?;
        let (id, page) = match answer {
            TunnelMessage::GroupRegistered {
                group_id, page_url, ..
            } => (group_id, page_url),
            TunnelMessage::GroupRegisterRejected { message, .. } => {
                anyhow::bail!("PekoHub refused: {message}")
            }
            other => anyhow::bail!("unexpected answer from PekoHub: {other:?}"),
        };
        let hub = self
            .local
            .update_hub_group(channel, |old| HubGroup {
                id,
                page,
                visibility,
                links: old.map(|o| o.links).unwrap_or_default(),
            })
            .await?;
        // ADR-150 D7: PekoHub keeps the chain of a registered group.
        self.publish_chain_soon(channel);
        Ok(hub)
    }

    /// Mint an invite link to a registered group, good for `days` (ADR-150
    /// D6). The caller already checked that the asker may manage it.
    pub(super) async fn invite_link(
        &self,
        channel: &ChannelId,
        days: u32,
    ) -> anyhow::Result<(String, i64)> {
        let roster = self.roster(channel).await.ok_or_else(|| {
            anyhow::anyhow!("Register {channel} with PekoHub first (Channel register)")
        })?;
        Box::pin(self.invite_link_by_chain(channel, &roster, days)).await
    }

    /// Stop every invite link to `channel` from working. Returns how many
    /// were live.
    pub(super) async fn revoke_links(&self, channel: &ChannelId) -> anyhow::Result<usize> {
        // ADR-150 D6: revoked links are on the roster chain, so every
        // computer that admits people agrees on them. A group without a
        // chain has no link that admits anyone.
        match self.roster(channel).await {
            Some(roster) => Box::pin(self.revoke_links_by_chain(channel, &roster)).await,
            None => Ok(0),
        }
    }

    /// Whether `joiner`, who is not in the group yet, is let in at this
    /// computer with `invite`, by the group's roster
    /// chain (ADR-150 D6, `roster_chain::join_admission`). Returns the
    /// nonce their `add` names.
    async fn invite_admits_here(
        &self,
        channel: &ChannelId,
        joiner: &str,
        invite: &str,
    ) -> anyhow::Result<Option<String>> {
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| anyhow::anyhow!("this group has no roster chain here"))?;
        let now = chrono::Utc::now().timestamp();
        crate::tunnel::roster_chain::join_admission(
            &roster,
            joiner,
            Some(invite),
            now,
            &|account, device| self.signer_device(account, device),
        )
        .map_err(|why| anyhow::anyhow!(why))
    }

    // ── The peko's runtime ──────────────────────────────────────────────

    /// A peko hosted here joins a group by its invite link, for itself (ADR-098 D2). The invitation of the computer
    /// that admits it completes it. Returns the group's channel and name.
    ///
    /// # Errors
    ///
    /// The peko is not registered, the link is invalid, PekoHub shows no
    /// such group, or this computer, which keeps the group, refuses at once.
    pub async fn join_group_as(
        &self,
        peko: &PrincipalId,
        input: &str,
    ) -> anyhow::Result<(ChannelId, String)> {
        let me = self.local.actor_info(&ActorRef::from(peko)).await;
        anyhow::ensure!(
            me.hub_id.is_some(),
            "Only a peko registered on PekoHub joins a group by link"
        );
        let ctx = self.hub_ctx().await?;
        let (token, invite, group, channel) = self.invited_group(input).await?;
        if self
            .local
            .list_members(&channel)
            .await
            .is_ok_and(|members| members.contains(&ActorRef::from(peko)))
        {
            return Ok((channel, group.name));
        }
        // The group is kept here, and someone here admits: no request
        // goes out (PekoHub would not hand this computer its own).
        if self.managed_here(&channel).await == Some(true) {
            let did = ctx
                .principal_keys
                .did_for_principal(peko)
                .await
                .ok_or_else(|| anyhow::anyhow!("peko {peko} has no signing key"))?;
            Box::pin(self.admit_here(&ctx, &channel, &did, invite, peko))
                .await
                .map_err(|e| anyhow::anyhow!("The invite link no longer works ({e})"))?;
            return Ok((channel, group.name));
        }
        anyhow::ensure!(
            group.chain,
            "{} cannot be joined: it has no roster chain on PekoHub",
            group.name
        );
        // Bind the answer to the link's maker and nonce.
        self.local
            .save_peko_join_request(&peko_channel::PekoJoinRequest {
                channel: channel.clone(),
                principal: peko.0.clone(),
                link_by: Some(token.by),
                link_nonce: Some(token.n),
                requested_at: chrono::Utc::now(),
            })
            .await?;
        // ADR-150 D6: PekoHub hands the request to a computer that admits.
        Box::pin(self.ask_group_join(
            &ctx,
            &channel,
            &group,
            Some(invite.to_owned()),
            Some(&peko.0),
        ))
        .await?;
        Ok((channel, group.name))
    }

    /// Admit `peko`, hosted here, to a group this computer keeps, by its
    /// chain: as `admit_by_chain` does, with no asking computer to check.
    async fn admit_here(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        did: &str,
        invite: &str,
        peko: &PrincipalId,
    ) -> anyhow::Result<()> {
        let nonce = self.invite_admits_here(channel, did, invite).await?;
        let roster = self
            .roster(channel)
            .await
            .ok_or_else(|| anyhow::anyhow!("this group has no roster chain here"))?;
        let add = RosterOp::Add {
            member: RosterMember::of(did),
            link: nonce.clone(),
        };
        let signer = self
            .local_signer_for(&roster, &add)
            .await
            .ok_or_else(|| anyhow::anyhow!("nobody on this computer may admit it"))?;
        let by = self.roster_subject(&RosterMember::of(signer)).await;
        self.local
            .invite_as(channel, &by, &ActorRef::from(peko))
            .await?;
        self.roster_settle(channel, Some(&by), nonce.as_deref())
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        self.sync_group_roster(ctx, channel).await
    }

    // ── The person's runtime ────────────────────────────────────────────

    /// Resolve an invitation before saving a pending join. The owner
    /// authorizes it against the roster. A Hub lookup cannot redirect it.
    async fn invited_group<'a>(
        &self,
        input: &'a str,
    ) -> anyhow::Result<(InviteLinkToken, &'a str, AccountGroup, ChannelId)> {
        let (token, invite) =
            parse_group_ref(input).ok_or_else(|| anyhow::anyhow!("Paste a group's invite link"))?;
        let group = self
            .look_up_group(&token.g, invite)
            .await?
            .ok_or_else(|| anyhow::anyhow!("This group needs a live invite link"))?;
        anyhow::ensure!(
            group.group_id == token.g && group.channel_id == token.c,
            "The group does not match the invitation"
        );
        let channel = ChannelId::parse(&group.channel_id)
            .ok_or_else(|| anyhow::anyhow!("PekoHub sent an invalid channel"))?;
        Ok((token, invite, group, channel))
    }

    /// Ask PekoHub what it shows of group `group_id`.
    async fn look_up_group(
        &self,
        group_id: &str,
        invite: &str,
    ) -> anyhow::Result<Option<AccountGroup>> {
        let request_id = uuid::Uuid::new_v4().to_string();
        match self
            .ask_hub(
                &request_id,
                TunnelMessage::GroupLookupRequest {
                    request_id: request_id.clone(),
                    group_id: group_id.into(),
                    invite: Some(invite.to_owned()),
                },
            )
            .await?
        {
            TunnelMessage::GroupLookup { group, .. } => Ok(group),
            other => anyhow::bail!("unexpected answer from PekoHub: {other:?}"),
        }
    }

    /// Join a group by its invite link
    /// (ADR-150 D6): ask PekoHub, which hands the request to a computer
    /// that admits, and keep a request that its invitation completes.
    /// Returns the group's channel and name.
    ///
    /// # Errors
    ///
    /// The runtime is not registered, the link is invalid, PekoHub
    /// shows no such group to this person, or the group is kept on this
    /// computer.
    pub async fn join_group(&self, input: &str) -> anyhow::Result<(ChannelId, String)> {
        let account = self
            .hub_account()
            .await
            .ok_or_else(|| anyhow::anyhow!("Register this runtime with PekoHub first"))?;
        let ctx = self.hub_ctx().await?;
        let (_, invite, group, channel) = self.invited_group(input).await?;
        if self
            .local
            .remote_dm_account(&channel)
            .await
            .ok()
            .flatten()
            .as_deref()
            == Some(account.as_str())
            || self.person_is_member(&channel).await
        {
            return Ok((channel, group.name));
        }
        anyhow::ensure!(
            self.managed_here(&channel).await != Some(true),
            "{} is kept on this computer; it is already here",
            group.name
        );
        anyhow::ensure!(
            group.chain,
            "{} cannot be joined: it has no roster chain on PekoHub",
            group.name
        );
        // ADR-150 D6: the request waits here for the admitting computer's
        // invitation, which carries the chain.
        self.local
            .save_invitation(&GroupInvitation {
                channel: channel.clone(),
                name: group.name.clone(),
                inviter: String::new(),
                home_runtime: String::new(),
                account: account.clone(),
                initial_members: Vec::new(),
                received_at: chrono::Utc::now(),
                requested: true,
                roster: Vec::new(),
            })
            .await?;
        Box::pin(self.ask_group_join(&ctx, &channel, &group, Some(invite.to_owned()), None))
            .await?;
        Ok((channel, group.name))
    }

    /// Whether this computer's person is a member of `channel` here.
    async fn person_is_member(&self, channel: &ChannelId) -> bool {
        let me = self.local.key_of(&ActorRef::User("local".into()));
        self.local
            .list_members(channel)
            .await
            .is_ok_and(|members| members.iter().any(|m| self.local.key_of(m) == me))
    }

    /// A person's groups follow them to a new device (ADR-092 D4,
    /// ADR-150 D7): ask PekoHub for the account's groups and join each
    /// one not here from PekoHub's copy of its chain. Called when the
    /// tunnel is ready.
    pub async fn sync_account_groups(&self) {
        let (Some(account), Ok(ctx)) = (self.hub_account().await, self.hub_ctx().await) else {
            return;
        };
        let request_id = uuid::Uuid::new_v4().to_string();
        let groups = match self
            .ask_hub(
                &request_id,
                TunnelMessage::AccountGroupsRequest {
                    request_id: request_id.clone(),
                },
            )
            .await
        {
            Ok(TunnelMessage::AccountGroups { groups, .. }) => groups,
            Ok(_) => return,
            Err(e) => {
                debug!("account groups not synced: {e}");
                return;
            }
        };
        let waiting = self.local.invitations(&account).await.unwrap_or_default();
        for group in groups {
            let Some(channel) = ChannelId::parse(&group.channel_id) else {
                continue;
            };
            if self.local.conversation_kind(&channel).await.is_ok() {
                // Here already: an owner's computer keeps its ID, for
                // invite links.
                if group.chain {
                    self.note_hub_group(&channel, &group).await;
                }
                continue;
            }
            // Only a group with a chain on PekoHub is found this way: its
            // chain is checked here, and it is caught up from any member.
            if !group.chain || waiting.iter().any(|i| i.channel == channel) {
                continue;
            }
            if let Err(e) =
                Box::pin(self.join_from_hub_chain(&ctx, &group, &channel, &account)).await
            {
                debug!(%channel, "a group of this account was not joined from its chain: {e}");
            }
        }
    }

    /// Who asks to join, as a request names them. ADR-098 D2: a peko
    /// asks by its signing DID and Hub ID; a person by their account.
    pub(super) async fn join_asker(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        peko: Option<&str>,
    ) -> Result<(String, Option<String>), String> {
        match peko {
            Some(peko) => {
                let id = PrincipalId(peko.to_string());
                let did = ctx
                    .principal_keys
                    .did_for_principal(&id)
                    .await
                    .ok_or_else(|| format!("peko {peko} has no signing key"))?;
                let hub = self
                    .local
                    .actor_info(&ActorRef::from(&id))
                    .await
                    .hub_id
                    .ok_or_else(|| format!("peko {peko} is not registered on PekoHub"))?;
                Ok((did, Some(hub)))
            }
            None => {
                let account = self
                    .hub_account()
                    .await
                    .ok_or_else(|| "Human sender has no Hub identity".to_string())?;
                Ok((person_address(&account), None))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tunnel::roster_chain::{sign_invite_link, INVITE_LINK_VERSION};

    #[test]
    fn only_an_invitation_or_token_identifies_a_group_for_joining() {
        let key = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let claims = InviteLinkToken {
            v: INVITE_LINK_VERSION.into(),
            g: "1234567890".into(),
            c: "chan_book".into(),
            by: "user:hub:6f1c2a52-58b6-4b8e-9d1c-6a3f0b6f1a01".into(),
            device: Some("did:key:z6Mkhome".into()),
            n: "n".into(),
            exp: 1,
            uses: None,
        };
        let token = sign_invite_link(&key, &claims);
        assert_eq!(
            parse_group_ref(&format!("https://pekohub.ai/g/1234567890?invite={token}")),
            Some((claims.clone(), token.as_str()))
        );
        assert_eq!(parse_group_ref(&token), Some((claims, token.as_str())));
        assert_eq!(parse_group_ref(" 1234567890 "), None);
        assert_eq!(parse_group_ref("book club"), None);
        assert_eq!(
            parse_group_ref("https://pekohub.ai/g/123?invite=junk"),
            None
        );
    }
}
