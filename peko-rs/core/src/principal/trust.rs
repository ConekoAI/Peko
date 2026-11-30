//! The principal's side of the ADR-078 trust floor: who each actor is to
//! this principal, read from its owner and its grants (ADR-081 D4).

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use peko_auth::{ActorKeys, ActorRef};
use peko_tools_core::Trust;

use crate::principal::Principal;
use crate::security::{trust_for, Stamps, TrustSource};

/// [`TrustSource`] over a live principal's configuration. Grants are
/// read on every call, so `peko permit` / `peko revoke` apply to the
/// next run without a restart.
pub(crate) struct PrincipalTrust {
    principal: Weak<Principal>,
}

impl PrincipalTrust {
    pub(crate) fn new(principal: &Arc<Principal>) -> Self {
        Self {
            principal: Arc::downgrade(principal),
        }
    }
}

#[async_trait]
impl TrustSource for PrincipalTrust {
    async fn trust_of(&self, actor: &ActorRef, keys: &(dyn ActorKeys + Sync)) -> Trust {
        let Some(principal) = self.principal.upgrade() else {
            return Trust::Untrusted;
        };
        let config = principal.config.read().await;
        let trust = trust_for(&config.owner, &config.permissions, keys, actor);
        drop(config);
        if trust == Trust::Owner {
            return trust;
        }
        // ADR-134 D6: an actor the owner gave their clearance stands as the
        // owner does.
        let access = crate::security::access::Access::load(&principal.workspace_path);
        let same_actor = |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
            (Ok(a), Ok(b)) => keys.same_actor(&a, &b),
            _ => a == b,
        };
        let address = actor.canonical_address();
        let mine = crate::security::owners::is_mine(&principal.id.0, &address, &same_actor);
        if access.error.is_none()
            && access
                .matrix
                .has_owner_clearance(&address, mine, &same_actor)
        {
            return Trust::Owner;
        }
        trust
    }

    async fn cap(&self, channel: &str) -> crate::security::matrix::Cap {
        match self.principal.upgrade() {
            Some(principal) => crate::security::access::Access::load(&principal.workspace_path)
                .matrix
                .cap(channel),
            None => crate::security::matrix::Cap::Least,
        }
    }

    async fn owner(&self) -> ActorRef {
        match self.principal.upgrade() {
            Some(principal) => principal.config.read().await.owner.clone(),
            None => ActorRef::User("local".into()),
        }
    }
}

/// The principal's stamp service.
pub(crate) fn stamps_for(
    principal: &Arc<Principal>,
    channels: Option<Arc<dyn peko_channel::ChannelPort>>,
) -> Stamps {
    Stamps::new(
        principal.id.clone(),
        Arc::new(PrincipalTrust::new(principal)),
        channels,
    )
}

/// The compartment of one of the principal's sessions (ADR-078 D3).
pub(crate) async fn session_compartment(
    principal: &Principal,
    session_id: &str,
) -> peko_tools_core::Compartment {
    let mut manager = peko_session::SessionManager::new()
        .with_sessions_dir_internal(principal.memory.sessions_dir());
    let metas = manager.list_all_sessions(false).await.unwrap_or_default();
    crate::security::compartment_of(&metas, peko_session::SessionId::from(session_id))
}

/// The stamp a cron job's run acts under in `session` (ADR-078 D5): the
/// job's creator, re-entered into the session it fires in. Refused for
/// jobs written before ADR-078 (other than the runtime's seeded jobs)
/// and for a non-owner job whose conversation is gone.
pub(crate) async fn cron_job_stamp(
    principal: &Arc<Principal>,
    channels: Option<Arc<dyn peko_channel::ChannelPort>>,
    job: &peko_cron::CronJob,
    session_id: &str,
) -> Result<peko_tools_core::ActingFor, String> {
    use peko_tools_core::ActingFor;
    let creator = match &job.created_by {
        Some(creator) => creator.clone(),
        None if crate::principal::genesis::is_seeded_job(&job.id) => ActingFor::runtime(),
        None => {
            return Err(format!(
                "job '{}' predates acting-for stamps (ADR-078); recreate it so it records \
                 whom it runs for",
                job.name
            ))
        }
    };
    let compartment = session_compartment(principal, session_id).await;
    if !creator.is_owner() && compartment != creator.compartment {
        return Err(format!(
            "job '{}' runs for {} and its conversation is gone; it cannot fire elsewhere",
            job.name, creator.actor
        ));
    }
    let stamps = stamps_for(principal, channels);
    Ok(job_stamp(&stamps, &creator, compartment, &job.id).await)
}

/// The stamp a job created by `creator` runs under in `compartment`.
///
/// A job a run created keeps its creator's stamp, re-derived at fire time
/// and only ever lowered (ADR-081 D8). A job the runtime seeded (the
/// keepalive, check-ins) acts for what it answers: in a conversation, its
/// counterpart at the conversation's ceiling, never the owner on the
/// runtime's own say (ADR-134 D2); in the internal tree, the owner.
pub(crate) async fn job_stamp(
    stamps: &Stamps,
    creator: &peko_tools_core::ActingFor,
    compartment: peko_tools_core::Compartment,
    job_id: &str,
) -> peko_tools_core::ActingFor {
    use peko_tools_core::Origin;
    let origin = Origin::Cron {
        job_id: job_id.to_string(),
    };
    if creator.origin == Origin::Runtime {
        return stamps.natural(compartment, origin).await;
    }
    // ADR-081 D8: trust is re-derived at fire time and only ever
    // lowered, so revoking a grant or changing the owner reaches
    // jobs that already exist. A group counterpart is no actor; the
    // conversation's ceiling caps it below.
    let mut driver = crate::security::Driver::from(creator);
    if let Ok(actor) = creator.actor.parse::<ActorRef>() {
        driver.trust = driver.trust.min(stamps.trust_of(&actor).await);
    }
    stamps.enter(&driver, compartment, origin).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use peko_channel::{ChannelPort, CreateOpts};
    use peko_tools_core::{ActingFor, Compartment, Trust};

    /// ADR-134 §6: the runtime's own job firing in a group its owner is in
    /// acts for the group, never as the owner's request. Before, it was
    /// entered as the owner and read as `owner_request`, so it could hand
    /// work to the owner (`Agent as_owner`) though nobody spoke.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_runtime_job_in_a_group_is_not_the_owners_request() {
        let tmp = tempfile::tempdir().unwrap();
        let manager = crate::principal::PrincipalManager::with_path_resolver(
            crate::common::paths::PathResolver::with_dirs(
                tmp.path().join("config"),
                tmp.path().join("data"),
                tmp.path().join("cache"),
            ),
            Arc::new(crate::principal::DefaultPrincipalMemoryFactory),
            Arc::new(crate::principal::DefaultPrincipalRouterFactory),
            crate::async_exec::executor::standalone_inbox_registry(),
        );
        let mut pekos = Vec::new();
        for name in ["desk", "helper"] {
            pekos.push(
                manager
                    .create(serde_json::from_value(serde_json::json!({ "name": name })).unwrap())
                    .await
                    .unwrap(),
            );
        }
        let (desk, helper) = (&pekos[0], &pekos[1]);
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: tmp.path().join("channels"),
                shared_dir: None,
            },
        ));
        let owner = desk.config.read().await.owner.clone();
        let group = port
            .create(&desk.id, CreateOpts::runtime("crew"))
            .await
            .unwrap();
        port.invite(&group, &desk.id, &owner).await.unwrap();
        port.invite(&group, &desk.id, &ActorRef::from(&helper.id))
            .await
            .unwrap();
        let stamps = stamps_for(desk, Some(Arc::clone(&port)));
        let room = Compartment::Conversation {
            channel: group.as_str().into(),
        };

        let keepalive = job_stamp(&stamps, &ActingFor::runtime(), room.clone(), "keepalive").await;
        assert!(!keepalive.owner_request, "{keepalive:?}");
        assert_eq!(keepalive.actor, group.as_str());
        assert_eq!(keepalive.trust, Trust::Untrusted);

        // The owner's own job there is still the owner's request.
        let owner_actor = port.actor_info(&owner).await.address;
        let mine = ActingFor {
            origin_actor: None,
            actor: owner_actor.clone(),
            name: None,
            trust: Trust::Owner,
            compartment: Compartment::Internal,
            origin: peko_tools_core::Origin::Ingress { channel: None },
            owner_request: false,
        };
        let job = job_stamp(&stamps, &mine, room.clone(), "summary").await;
        assert!(job.owner_request && job.actor == owner_actor, "{job:?}");

        // ADR-134 D6/D9: an actor the owner gave their clearance stands as
        // the owner; a conversation the owner uncapped caps no one.
        let helper_address = port.actor_info(&ActorRef::from(&helper.id)).await.address;
        assert_eq!(
            stamps.trust_of(&ActorRef::from(&helper.id)).await,
            Trust::Untrusted
        );
        assert_eq!(stamps.ceiling(&room).await, Trust::Untrusted);
        std::fs::write(
            desk.workspace_path.join("ACCESS.toml"),
            format!(
                "version = 2\n[actor.\"{helper_address}\"]\nclearance = \"owner\"\n\
                 [conversation.\"{}\"]\ncap = \"driver\"\n",
                group.as_str()
            ),
        )
        .unwrap();
        assert_eq!(
            stamps.trust_of(&ActorRef::from(&helper.id)).await,
            Trust::Owner
        );
        assert_eq!(stamps.ceiling(&room).await, Trust::Owner);
        // The group itself is no one: its own turns stay untrusted, and an
        // actor with the owner's clearance is not the owner's request.
        let keepalive = job_stamp(&stamps, &ActingFor::runtime(), room.clone(), "keepalive").await;
        assert_eq!(keepalive.trust, Trust::Untrusted, "{keepalive:?}");
        let driver = crate::security::Driver {
            actor: helper_address,
            name: None,
            trust: Trust::Owner,
        };
        let helper_turn = stamps
            .enter(
                &driver,
                room.clone(),
                peko_tools_core::Origin::Ingress { channel: None },
            )
            .await;
        assert!(
            helper_turn.is_owner() && !helper_turn.owner_request,
            "{helper_turn:?}"
        );

        // In the internal tree the runtime's job acts for the owner.
        let trunk = job_stamp(&stamps, &ActingFor::runtime(), Compartment::Internal, "k").await;
        assert!(trunk.is_owner() && !trunk.owner_request);
    }
}
