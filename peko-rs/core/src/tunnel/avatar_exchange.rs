//! A peko's picture between computers (ADR-137 D5). A child module of
//! `tunnel_channel_port` so it shares the port's store and tunnel
//! context.
//!
//! - The asking side ([`TunnelChannelPort::fetch_avatar`]) finds the
//!   computer hosting the peko, asks it for the picture by hash, and
//!   accepts only the answer it is waiting for, with bytes that hash to
//!   the name asked for.
//! - The host checks the request
//!   ([`TunnelChannelPort::verified_avatar_request`]); the daemon decides
//!   whether the asker may see the peko and finds the picture; the port
//!   signs and sends the answer ([`TunnelChannelPort::answer_avatar`]).
//!
//! Both messages are sealed and go by whichever path the router picks
//! (ADR-125 D6): a direct link when one is up, PekoHub's relay otherwise.

use super::TunnelChannelPort;
use crate::principal::avatar::Picture;
use crate::tunnel::{
    did_key_to_verifying_key, sign_history, verify_avatar, verify_avatar_request, AvatarPayload,
    AvatarRequestPayload, TunnelHandle, TunnelMessage, AVATAR_REQUEST_VERSION, AVATAR_VERSION,
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use peko_channel::ChannelPort;
use peko_subject::ActorRef;
use std::time::Duration;
use tracing::{debug, warn};

/// How long the asking side waits for the host's answer.
const AVATAR_WAIT: Duration = Duration::from_secs(15);

/// A request waiting for its answer.
pub(super) struct PendingAvatar {
    host: String,
    hash: String,
    reply: tokio::sync::oneshot::Sender<Result<Picture, String>>,
}

/// A peko on another computer, as much as the app knows of it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AvatarPeko {
    /// The peko's signing DID.
    pub principal_did: Option<String>,
    /// The computer hosting it.
    pub runtime_id: Option<String>,
    /// Its PekoHub ID, to ask the directory where it is.
    pub hub_id: Option<String>,
}

impl TunnelChannelPort {
    /// The computer hosting `peko`, and its signing DID when known (an
    /// empty DID asks the host for whichever of its pekos shows the
    /// picture).
    async fn avatar_host(&self, peko: &AvatarPeko) -> anyhow::Result<(String, String)> {
        let did = peko.principal_did.clone().unwrap_or_default();
        if let Some(runtime) = peko.runtime_id.as_deref().filter(|r| !r.is_empty()) {
            return Ok((runtime.to_string(), did));
        }
        if !did.is_empty() {
            for (channel, _) in self.local.person_channels().await.unwrap_or_default() {
                let members = self
                    .local
                    .list_remote_members(&channel)
                    .await
                    .unwrap_or_default();
                if let Some(member) = members.into_iter().find(|m| m.principal_id == did) {
                    return Ok((member.runtime_id, did));
                }
            }
        }
        if let Some(hub_id) = peko.hub_id.as_deref().filter(|h| !h.is_empty()) {
            let ctx = self
                .ctx
                .read()
                .await
                .clone()
                .ok_or_else(|| anyhow::anyhow!("This runtime has no PekoHub connection"))?;
            let found =
                ctx.directory.resolve_by_hub_id(hub_id).await.map_err(|e| {
                    anyhow::anyhow!("PekoHub doesn't say where this peko is: {e:?}")
                })?;
            let did = if did.is_empty() { found.agent_did } else { did };
            return Ok((found.runtime_id, did));
        }
        anyhow::bail!("No computer is known for this peko")
    }

    /// The picture named `hash` of `peko`, from the computer hosting it.
    ///
    /// # Errors
    ///
    /// This runtime is not on PekoHub, the peko's computer is not known
    /// or does not answer, refuses, or sends bytes that are not the
    /// picture.
    pub async fn fetch_avatar(&self, peko: &AvatarPeko, hash: &str) -> anyhow::Result<Picture> {
        let ctx = self
            .ctx
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("This runtime has no PekoHub connection"))?;
        let account = self
            .local
            .actor_info(&ActorRef::User("local".into()))
            .await
            .hub_id
            .ok_or_else(|| anyhow::anyhow!("This runtime is not registered with PekoHub"))?;
        let (runtime_id, principal_did) = self.avatar_host(peko).await?;
        if runtime_id == ctx.caller_runtime_id {
            anyhow::bail!("That peko is on this computer");
        }
        let handle = ctx
            .tunnel
            .read()
            .await
            .clone()
            .ok_or_else(|| anyhow::anyhow!("Not connected to other computers"))?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let iat = chrono::Utc::now().timestamp();
        let payload = AvatarRequestPayload {
            v: AVATAR_REQUEST_VERSION.into(),
            request_id: request_id.clone(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: runtime_id.clone(),
            source_principal_did: format!("user:hub:{account}"),
            principal_did,
            hash: hash.to_string(),
            iat,
            exp: iat + 300,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.avatar_pending.lock().expect("avatar pending").insert(
            request_id.clone(),
            PendingAvatar {
                host: runtime_id,
                hash: hash.to_string(),
                reply,
            },
        );
        let sent = handle.send(TunnelMessage::TunnelAvatarGet {
            request_id: request_id.clone(),
            source_runtime_id: payload.source_runtime_id,
            recipient_runtime_id: payload.recipient_runtime_id,
            source_principal_did: payload.source_principal_did,
            principal_did: payload.principal_did,
            hash: payload.hash,
            signature,
        });
        if let Err(e) = sent {
            self.avatar_pending
                .lock()
                .expect("avatar pending")
                .remove(&request_id);
            anyhow::bail!("Not connected to other computers: {e}");
        }
        match tokio::time::timeout(AVATAR_WAIT, answer).await {
            Ok(Ok(Ok(picture))) => Ok(picture),
            Ok(Ok(Err(refusal))) => anyhow::bail!("The peko's computer answered: {refusal}"),
            _ => {
                self.avatar_pending
                    .lock()
                    .expect("avatar pending")
                    .remove(&request_id);
                anyhow::bail!("The computer hosting this peko did not answer; it may be offline")
            }
        }
    }

    /// The asking side receives an answer: accept it only for a request
    /// of ours, from the computer asked, about the picture asked for, and
    /// with bytes that are that picture.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn on_avatar(
        &self,
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
        hash: String,
        image: Option<String>,
        content_type: Option<String>,
        error: Option<String>,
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
            .and_then(|key| verify_avatar(&key, &signature));
        let agrees = verified.as_ref().is_ok_and(|p| {
            p.request_id == request_id
                && p.source_runtime_id == source_runtime_id
                && p.recipient_runtime_id == recipient_runtime_id
                && p.principal_did == principal_did
                && p.hash == hash
                && p.content_type == content_type
                && p.error == error
        });
        if !agrees {
            warn!(request_id, "avatar answer failed verification; dropped");
            return;
        }
        let waiting = {
            let mut pending = self.avatar_pending.lock().expect("avatar pending");
            let matches = pending
                .get(&request_id)
                .is_some_and(|p| p.host == source_runtime_id && p.hash == hash);
            if matches {
                pending.remove(&request_id)
            } else {
                None
            }
        };
        let Some(waiting) = waiting else {
            debug!(request_id, "unrequested avatar answer dropped");
            return;
        };
        let result = match (error, image) {
            (Some(error), _) => Err(error),
            (None, Some(image)) => STANDARD
                .decode(image.as_bytes())
                .map_err(|_| "the picture is not base64".to_string())
                .and_then(|bytes| Picture::received(bytes, &hash)),
            (None, None) => Err("no picture".into()),
        };
        let _ = waiting.reply.send(result);
    }

    /// The host checks a request: addressed here, signed by the runtime it
    /// names, and asked by a person (`user:hub:<account>`). Whether that
    /// person may see the peko is the daemon's to decide.
    pub(crate) async fn verified_avatar_request(
        &self,
        envelope: AvatarRequestPayload,
        signature: &str,
    ) -> Option<AvatarRequestPayload> {
        let ctx = self.ctx.read().await.clone()?;
        if envelope.recipient_runtime_id != ctx.caller_runtime_id
            || !envelope.source_principal_did.starts_with("user:hub:")
            || !crate::principal::avatar::is_hash(&envelope.hash)
        {
            return None;
        }
        let verified = match did_key_to_verifying_key(&envelope.source_runtime_id)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .and_then(|key| verify_avatar_request(&key, signature))
        {
            Ok(payload) => payload,
            Err(e) => {
                warn!(request_id = %envelope.request_id, "avatar request failed verification: {e}");
                return None;
            }
        };
        let same = AvatarRequestPayload {
            iat: verified.iat,
            exp: verified.exp,
            ..envelope
        };
        if same != verified {
            warn!(request_id = %verified.request_id, "avatar request disagrees with its signature");
            return None;
        }
        Some(verified)
    }

    /// The host answers `request`: the picture, or why not.
    pub(crate) async fn answer_avatar(
        &self,
        handle: &TunnelHandle,
        request: &AvatarRequestPayload,
        answer: Result<Picture, &'static str>,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let (image, content_type, error) = match answer {
            Ok(picture) => (
                Some(STANDARD.encode(&picture.bytes)),
                Some(picture.content_type.to_string()),
                None,
            ),
            Err(why) => (None, None, Some(why.to_string())),
        };
        let iat = chrono::Utc::now().timestamp();
        let payload = AvatarPayload {
            v: AVATAR_VERSION.into(),
            request_id: request.request_id.clone(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: request.source_runtime_id.clone(),
            principal_did: request.principal_did.clone(),
            hash: request.hash.clone(),
            content_type: content_type.clone(),
            error: error.clone(),
            iat,
            exp: iat + 300,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        let _ = handle.send(TunnelMessage::TunnelAvatar {
            request_id: payload.request_id,
            source_runtime_id: payload.source_runtime_id,
            recipient_runtime_id: payload.recipient_runtime_id,
            principal_did: payload.principal_did,
            hash: payload.hash,
            image,
            content_type,
            error,
            signature,
        });
    }

    /// PekoHub's copy of the public picture named `hash`, checked.
    pub async fn fetch_public_avatar(&self, hash: &str) -> Option<Picture> {
        let ctx = self.ctx.read().await.clone()?;
        let bytes = ctx.directory.public_avatar(hash).await?;
        Picture::received(bytes, hash).ok()
    }

    /// Whether `person`, or a peko or person hosted on `runtime`, is in a
    /// conversation with the local peko `peko` (ADR-137 D5).
    pub(crate) async fn shares_conversation(
        &self,
        peko: &peko_subject::PrincipalId,
        person: &str,
        runtime: &str,
    ) -> bool {
        let Ok(channels) = self.local.list_for_principal(peko).await else {
            return false;
        };
        for channel in channels {
            let members = self
                .local
                .list_remote_members(&channel)
                .await
                .unwrap_or_default();
            if members
                .iter()
                .any(|m| m.runtime_id == runtime || m.principal_id == person)
            {
                return true;
            }
        }
        false
    }
}
