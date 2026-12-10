//! A group a person owns (ADR-149 D1, phase 1). A child module of
//! `tunnel_channel_port` so it shares the port's store, outbox and tunnel
//! context.
//!
//! The owner's computer is the group's home (ADR-092 D1), as a peko's
//! runtime is for a group a peko made. A person has no key of their own,
//! so what this computer sends for the group is signed by the computer
//! alone, and a receiver takes it only from a computer on the owner's
//! device list (`dispatcher::person_owned_group_invite_refusal`).
//!
//! - [`TunnelChannelPort::invite_as_person`]: this computer's person
//!   invites someone, as the group's owner or an admin.
//! - [`TunnelChannelPort::sync_person_roster`]: the roster goes to every
//!   member's computer as a `TunnelChannelInvite` whose creator, creator
//!   DID and source are the owner's `user:hub:<account>`, with no author
//!   signature ([`TunnelChannelPort::person_roster_envelope`]).
//! - A signed-out person's group works on their computer; sharing it
//!   with someone elsewhere is refused with [`NOT_SIGNED_IN`].

use super::{wire_subject, OutboxItem, TunnelChannelPort};
use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;
use peko_channel::{ChannelId, ChannelPort, ConversationKind, HubGroup, Registration};
use peko_protocol::channel::InitialMember;
use peko_subject::{ActorRef, PrincipalId, Route};
use std::sync::Arc;
use tracing::warn;

/// What a signed-out person is told when they try to share a group.
pub(crate) const NOT_SIGNED_IN: &str =
    "[not_registered] Sign in to PekoHub on this computer to share a group with someone on \
     another computer; until then the group stays here";

fn adapter(message: impl Into<String>) -> peko_channel::ChannelError {
    peko_channel::ChannelError::Adapter(message.into())
}

impl TunnelChannelPort {
    /// The group's owner, when it is this computer's person.
    pub(super) async fn person_owner_here(&self, channel: &ChannelId) -> Option<ActorRef> {
        if self.local.conversation_kind(channel).await.ok()? != ConversationKind::Group {
            return None;
        }
        let owner = self.local.group_owner(channel).await.ok()?;
        let owner = self.local.resolve_actor(&owner).await.ok()?;
        (owner.kind == "user" && owner.local_id.as_deref() == Some("local"))
            .then(|| owner.subject())
    }

    /// This computer's person (`inviter`) adds `invitee` to a group they
    /// own or are an admin of (ADR-149 D1): a peko or person on this
    /// computer at once; a person elsewhere by their PekoHub account, a
    /// peko elsewhere by its PekoHub ID.
    pub(super) async fn invite_as_person(
        &self,
        channel: &ChannelId,
        inviter: &ActorRef,
        invitee: &ActorRef,
    ) -> peko_channel::Result<()> {
        let me = self.local.actor_info(inviter).await;
        if me.kind != "user" || me.local_id.as_deref() != Some("local") {
            return Err(adapter(
                "Only a peko hosted here or this computer's person invites",
            ));
        }
        if self.local.conversation_kind(channel).await? != ConversationKind::Group {
            return Err(adapter(
                "a DM keeps its two members; create a group to add someone",
            ));
        }
        let ctx = self.ctx.read().await.clone();
        self.check_roster_change(channel, inviter, ctx.as_deref())
            .await?;

        let known = self.local.actor_info(invitee).await;
        let remote_person = self.is_remote_person(invitee).await;
        if !remote_person && (known.local_id.is_some() || !invitee.is_hub_route()) {
            // Someone on this computer.
            self.local
                .invite_as(channel, inviter, &known.subject())
                .await?;
            if let Some(ctx) = ctx {
                self.sync_group_roster(&ctx, channel)
                    .await
                    .map_err(|e| adapter(e.to_string()))?;
            }
            return Ok(());
        }

        // Someone elsewhere: through PekoHub, as a DM with a person is.
        let Some(ctx) = ctx else {
            return Err(adapter(NOT_SIGNED_IN));
        };
        if self
            .local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_id
            .is_none()
        {
            return Err(adapter(NOT_SIGNED_IN));
        }
        if remote_person {
            return self.invite_person(&ctx, channel, inviter, invitee).await;
        }
        if !matches!(invitee, ActorRef::Principal(_)) {
            return Err(adapter(
                "Invite a person by their PekoHub account (user:hub:<id>), or a peko",
            ));
        }
        let hub_id = known
            .hub_id
            .clone()
            .or_else(|| {
                invitee
                    .route()
                    .filter(|r| r.is_hub())
                    .map(|r| r.id().to_owned())
            })
            .ok_or_else(|| adapter("Unknown peko; name it by its PekoHub ID"))?;
        let resolution = ctx
            .directory
            .resolve_by_hub_id_for_user(&hub_id, None)
            .await
            .map_err(|e| adapter(e.to_string()))?;
        if resolution.hub_id != hub_id {
            return Err(adapter("Directory substituted a different actor"));
        }
        let hosted_here = resolution.runtime_id == ctx.caller_runtime_id;
        let subject = if hosted_here {
            let id = PrincipalId(resolution.local_id.clone());
            let actor = self
                .local
                .resolve_actor(&format!("principal:local:{}", id.0))
                .await?;
            if actor.identity_key != resolution.identity_key
                || ctx.principal_keys.did_for_principal(&id).await.as_deref()
                    != Some(resolution.agent_did.as_str())
            {
                return Err(adapter(
                    "Directory local identity does not match the hosted peko",
                ));
            }
            ActorRef::from(&id)
        } else {
            ActorRef::Principal(Route::hub(hub_id.clone()))
        };
        let actor = self
            .local
            .register_actor(
                &subject,
                Some(&hub_id),
                Some(&resolution.agent_did),
                Some(&resolution.identity_key),
                None,
                if resolution.exposure == crate::tunnel::hub_directory::ResolvedExposure::Public {
                    Registration::Public
                } else {
                    Registration::Private
                },
            )
            .await?;
        self.local
            .invite_as(channel, inviter, &actor.subject())
            .await?;
        if !hosted_here {
            self.add_remote_member(channel, &resolution.runtime_id, &resolution.agent_did)
                .await?;
        }
        self.sync_group_roster(&ctx, channel)
            .await
            .map_err(|e| adapter(e.to_string()))
    }

    /// Send a person-owned group's roster to every route: each remote
    /// peko's runtime and each computer a person joined from.
    pub(super) async fn sync_person_roster(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
    ) -> anyhow::Result<()> {
        for member in self.local.list_remote_members(channel).await? {
            self.send_queued(
                ctx,
                &member.runtime_id,
                OutboxItem::PersonRoster {
                    channel: channel.clone(),
                    invitee: member.principal_id,
                },
            )
            .await
            .map_err(|e| anyhow::anyhow!(e))?;
        }
        Ok(())
    }

    /// Build and sign a person-owned group's roster for `invitee` on
    /// `invitee_runtime_id` (ADR-149 D1): creator, creator DID and source
    /// are the owner's PekoHub address; the owner is named on this
    /// computer; signed by this computer only.
    pub(super) async fn person_roster_envelope(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        request_id: &str,
        channel: &ChannelId,
        invitee: &str,
        invitee_runtime_id: &str,
    ) -> Result<crate::tunnel::TunnelMessage, String> {
        let owner = self
            .person_owner_here(channel)
            .await
            .ok_or_else(|| format!("{channel} is not a group this computer's person owns"))?;
        let owner = self.local.actor_info(&owner).await;
        let creator = owner
            .hub_address()
            .ok_or_else(|| NOT_SIGNED_IN.to_string())?;
        let name = self
            .local
            .channel_name(channel)
            .await
            .map_err(|e| format!("read group name ({channel}): {e}"))?;
        let created_at = self
            .local
            .channel_created_at(channel)
            .await
            .map_err(|e| format!("read group start ({channel}): {e}"))?
            .to_rfc3339();

        let mut initial_members = self
            .roster_rows(ctx, channel, invitee, invitee_runtime_id)
            .await?;
        // The owner's own other computer: `roster_rows` leaves out this
        // computer's row for the person it addresses. It is put back, so
        // that computer too knows the owner here, where the group lives.
        if !initial_members.iter().any(|m| {
            m.principal_did == creator
                && m.runtime_id.as_deref() == Some(ctx.caller_runtime_id.as_str())
        }) {
            initial_members.push(InitialMember {
                principal_did: creator.clone(),
                runtime_id: Some(ctx.caller_runtime_id.clone()),
                hub_id: owner.hub_id.clone(),
                identity_key: Some(owner.identity_key.clone()),
                name: self.local.person_display_name().await,
            });
        }
        let addressed = self.local.actor_info(&wire_subject(invitee)).await;
        initial_members.push(InitialMember {
            principal_did: invitee.to_string(),
            runtime_id: None,
            hub_id: addressed.hub_id,
            identity_key: Some(addressed.identity_key),
            name: addressed.name,
        });
        let initial_members_bytes = serde_json::to_vec(&initial_members)
            .map_err(|e| format!("serialize initial_members for roster envelope: {e}"))?;
        let kind = ConversationKind::Group;
        let signed = crate::tunnel::ChannelInviteSignedFields {
            request_id,
            source_runtime_id: &ctx.caller_runtime_id,
            recipient_runtime_id: invitee_runtime_id,
            source_principal_did: &creator,
            channel_id: channel.as_str(),
            creator: &creator,
            creator_did: &creator,
            name: &name,
            kind: kind.as_str(),
            initial_members_bytes: &initial_members_bytes,
            created_at: Some(&created_at),
        };
        let iat = chrono::Utc::now().timestamp();
        let (signature, author_signature) =
            crate::tunnel::sign_channel_invite(&ctx.signing_key, None, signed, iat, iat + 300);
        crate::tunnel::emit_forwarded_outbound(
            request_id,
            &ctx.caller_runtime_id,
            &creator,
            channel.as_str(),
            "channel_invite",
            &crate::tunnel::tunnel_channel_audit::preview_event_payload(&String::from_utf8_lossy(
                &initial_members_bytes,
            )),
        );
        Ok(crate::tunnel::TunnelMessage::TunnelChannelInvite {
            request_id: request_id.to_string(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: invitee_runtime_id.to_string(),
            source_principal_did: creator.clone(),
            channel_id: channel.as_str().to_string(),
            creator: creator.clone(),
            creator_did: creator,
            name,
            kind,
            initial_members,
            signature,
            author_signature,
        })
    }

    /// A peko on another runtime asks to join a registered group this
    /// computer's person owns (ADR-098 D2, ADR-149 D1). As
    /// `admit_peko`, with the owner's computer asking the directory for
    /// its person and no peko signing the roster.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn admit_peko_as_person(
        &self,
        ctx: &Arc<CrossRuntimeChannelCtx>,
        channel: &ChannelId,
        owner: &ActorRef,
        signing_did: &str,
        hub_id: &str,
        route: &str,
        hub: &HubGroup,
        invite: Option<&str>,
    ) -> anyhow::Result<()> {
        let resolved = ctx
            .directory
            .resolve_by_hub_id_for_user(hub_id, None)
            .await?;
        anyhow::ensure!(
            resolved.hub_id == hub_id
                && resolved.agent_did == signing_did
                && resolved.runtime_id == route,
            "the asking peko's Hub ID does not name its key and runtime"
        );
        let peko = ActorRef::Principal(Route::hub(hub_id));
        let key = self.local.key_of(&peko);
        let mut member = false;
        for m in self.local.list_members(channel).await? {
            if self.local.key_of(&m) == key {
                member = true;
            }
        }
        anyhow::ensure!(
            member || Self::link_admits(ctx, channel, hub, invite)?,
            "no live invite, and the group is not public"
        );
        if member {
            // Asked again: the roster goes out once more.
            return self.sync_person_roster(ctx, channel).await;
        }
        // Adds the member, its route, and sends the roster.
        ChannelPort::invite_as(self, channel, owner, &peko)
            .await
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        if let Some(name) = resolved.name.as_deref().filter(|n| !n.trim().is_empty()) {
            let registration = match resolved.exposure {
                crate::tunnel::hub_directory::ResolvedExposure::Public => Registration::Public,
                _ => Registration::Private,
            };
            if let Err(e) = self
                .local
                .register_actor(&peko, Some(hub_id), None, None, Some(name), registration)
                .await
            {
                warn!(%channel, "the joining peko's name is not recorded: {e}");
            }
            let _ = self
                .local
                .set_display_name(&peko, resolved.display_name.as_deref())
                .await;
            return self.sync_group_roster(ctx, channel).await;
        }
        Ok(())
    }
}
