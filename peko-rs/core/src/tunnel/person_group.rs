//! A group a person owns (ADR-150 D1). A child module of
//! `tunnel_channel_port` so it shares the port's store, outbox and tunnel
//! context.
//!
//! A person has no key of their own: the links of their group's roster
//! chain are signed on one of their computers, in their account's name
//! (ADR-150 D2), and a receiver takes them only when that computer is on
//! their device list.
//!
//! - [`TunnelChannelPort::invite_as_person`]: this computer's person
//!   invites someone, as the group's owner or an admin.
//! - A signed-out person's group works on their computer; sharing it
//!   with someone elsewhere is refused with [`NOT_SIGNED_IN`].

use super::TunnelChannelPort;
use peko_channel::{ChannelId, ChannelPort, ConversationKind, Registration};
use peko_subject::{ActorRef, PrincipalId, Route};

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
    /// own or are an admin of (ADR-150 D1): a peko or person on this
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
        self.check_roster_change(channel, inviter).await?;
        let ctx = self.ctx.read().await.clone();

        let known = self.local.actor_info(invitee).await;
        let remote_person = self.is_remote_person(invitee).await;
        if !remote_person && (known.local_id.is_some() || !invitee.is_hub_route()) {
            // Someone on this computer: their link, in a group that has a
            // chain, is signed by the caller (`invite_as`).
            self.local
                .invite_as(channel, inviter, &known.subject())
                .await?;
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
        // ADR-150 §4.4: a peko elsewhere makes its copy from the chain.
        if !hosted_here {
            self.share_chain(channel, None).await.map_err(adapter)?;
        }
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
        // Their `add` is signed by the caller (`invite_as`), which hands
        // the chain to their computer.
        Ok(())
    }
}
