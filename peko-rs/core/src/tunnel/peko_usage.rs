//! The owner's other computer asks a peko's host what the peko has used
//! this cycle (ADR-154 D1). A child module of `tunnel_channel_port` so it
//! shares the port's store and tunnel context. Read only: nothing here
//! changes a limit.
//!
//! - The person's side asks ([`TunnelChannelPort::peko_usage`], for the
//!   desktop's usage meter) and accepts only the answer it is waiting for.
//! - The host checks the request ([`TunnelChannelPort::verified_peko_usage_request`]);
//!   the dispatcher asks the daemon for the peko's use, which it gives
//!   only to the peko's owner, and the port signs and sends it
//!   ([`TunnelChannelPort::answer_peko_usage`]).

use super::peko_models::OwnDmPeko;
use super::TunnelChannelPort;
use crate::tunnel::{
    did_key_to_verifying_key, sign_history, verify_peko_usage, verify_peko_usage_request,
    PekoUsage, PekoUsagePayload, PekoUsageRequestPayload, TunnelHandle, TunnelMessage,
    PEKO_USAGE_REQUEST_VERSION, PEKO_USAGE_VERSION,
};
use peko_channel::ChannelId;
use std::time::Duration;
use tracing::{debug, warn};

/// How long the person's side waits for the host's answer.
const USAGE_WAIT: Duration = Duration::from_secs(15);

/// A request waiting for its answer.
pub(super) struct PendingUsage {
    host: String,
    principal_did: String,
    reply: tokio::sync::oneshot::Sender<Option<PekoUsage>>,
}

fn usage_b64u(usage: Option<&PekoUsage>) -> String {
    PekoUsagePayload::usage_b64u_of(&serde_json::to_vec(&usage).unwrap_or_default())
}

impl TunnelChannelPort {
    /// What the peko in `channel` — this account's DM with a peko on
    /// another runtime — has used this cycle, from its host.
    ///
    /// # Errors
    ///
    /// The channel is not this account's DM with a peko elsewhere, this
    /// runtime has no PekoHub connection, the host does not answer, or
    /// the host does not show this person the peko's use.
    pub async fn peko_usage(&self, channel: &ChannelId) -> anyhow::Result<PekoUsage> {
        let OwnDmPeko {
            ctx,
            account,
            runtime_id,
            principal_did,
            handle,
        } = self.own_dm_peko(channel).await?;
        let request_id = uuid::Uuid::new_v4().to_string();
        let iat = chrono::Utc::now().timestamp();
        let payload = PekoUsageRequestPayload {
            v: PEKO_USAGE_REQUEST_VERSION.into(),
            request_id: request_id.clone(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: runtime_id.clone(),
            source_principal_did: format!("user:hub:{account}"),
            principal_did: principal_did.clone(),
            iat,
            exp: iat + 300,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        let (reply, answer) = tokio::sync::oneshot::channel();
        self.usage_pending.lock().expect("usage pending").insert(
            request_id.clone(),
            PendingUsage {
                host: runtime_id.clone(),
                principal_did: principal_did.clone(),
                reply,
            },
        );
        let sent = handle.send(TunnelMessage::TunnelPekoUsageRequest {
            request_id: request_id.clone(),
            source_runtime_id: payload.source_runtime_id,
            recipient_runtime_id: payload.recipient_runtime_id,
            source_principal_did: payload.source_principal_did,
            principal_did: payload.principal_did,
            signature,
        });
        if let Err(e) = sent {
            self.usage_pending
                .lock()
                .expect("usage pending")
                .remove(&request_id);
            anyhow::bail!("Not connected to PekoHub: {e}");
        }
        match tokio::time::timeout(USAGE_WAIT, answer).await {
            Ok(Ok(Some(usage))) => Ok(usage),
            Ok(Ok(None)) => {
                anyhow::bail!("The computer hosting this peko shows its use only to its owner")
            }
            _ => {
                self.usage_pending
                    .lock()
                    .expect("usage pending")
                    .remove(&request_id);
                anyhow::bail!("The computer hosting this peko did not answer; it may be offline")
            }
        }
    }

    /// The person's side receives an answer: accept it only for a request
    /// of ours, from the runtime asked, about the peko asked about.
    pub(crate) async fn on_peko_usage(
        &self,
        request_id: String,
        source_runtime_id: String,
        recipient_runtime_id: String,
        principal_did: String,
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
            .and_then(|key| verify_peko_usage(&key, &signature));
        // The usage is read from the signed copy, never from the envelope's
        // own field: amounts are decimals, and a decimal re-encoded on the
        // way need not come out byte for byte.
        let signed = verified.ok().filter(|p| {
            p.request_id == request_id
                && p.source_runtime_id == source_runtime_id
                && p.recipient_runtime_id == recipient_runtime_id
                && p.principal_did == principal_did
        });
        let usage = signed
            .and_then(|p| p.usage_bytes())
            .and_then(|bytes| serde_json::from_slice::<Option<PekoUsage>>(&bytes).ok());
        let Some(usage) = usage else {
            warn!(request_id, "peko usage failed verification; dropped");
            return;
        };
        // Taken only once the answer holds, so a bad one cannot end the wait.
        let waiting = {
            let mut pending = self.usage_pending.lock().expect("usage pending");
            let matches = pending
                .get(&request_id)
                .is_some_and(|p| p.host == source_runtime_id && p.principal_did == principal_did);
            if matches {
                pending.remove(&request_id)
            } else {
                None
            }
        };
        let Some(waiting) = waiting else {
            debug!(request_id, "unrequested peko usage dropped");
            return;
        };
        let _ = waiting.reply.send(usage);
    }

    /// The host checks a request: addressed here, signed by the runtime it
    /// names, and asked by a person (`user:hub:<account>`). Whether that
    /// person owns the peko is the daemon's to decide.
    pub(crate) async fn verified_peko_usage_request(
        &self,
        envelope: PekoUsageRequestPayload,
        signature: &str,
    ) -> Option<PekoUsageRequestPayload> {
        let ctx = self.ctx.read().await.clone()?;
        if envelope.recipient_runtime_id != ctx.caller_runtime_id
            || !envelope.source_principal_did.starts_with("user:hub:")
        {
            return None;
        }
        let verified = match did_key_to_verifying_key(&envelope.source_runtime_id)
            .map_err(|e| anyhow::anyhow!("{e}"))
            .and_then(|key| verify_peko_usage_request(&key, signature))
        {
            Ok(payload) => payload,
            Err(e) => {
                warn!(request_id = %envelope.request_id, "peko usage request failed verification: {e}");
                return None;
            }
        };
        let same = PekoUsageRequestPayload {
            iat: verified.iat,
            exp: verified.exp,
            ..envelope
        };
        if same != verified {
            warn!(request_id = %verified.request_id, "peko usage request disagrees with its signature");
            return None;
        }
        Some(verified)
    }

    /// The host answers `request` with `usage` (`None` for a refusal).
    pub(crate) async fn answer_peko_usage(
        &self,
        handle: &TunnelHandle,
        request: &PekoUsageRequestPayload,
        usage: Option<PekoUsage>,
    ) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let iat = chrono::Utc::now().timestamp();
        let payload = PekoUsagePayload {
            v: PEKO_USAGE_VERSION.into(),
            request_id: request.request_id.clone(),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: request.source_runtime_id.clone(),
            principal_did: request.principal_did.clone(),
            usage_b64u: usage_b64u(usage.as_ref()),
            iat,
            exp: iat + 300,
        };
        let signature = sign_history(&ctx.signing_key, &payload);
        let _ = handle.send(TunnelMessage::TunnelPekoUsage {
            request_id: payload.request_id,
            source_runtime_id: payload.source_runtime_id,
            recipient_runtime_id: payload.recipient_runtime_id,
            principal_did: payload.principal_did,
            usage,
            signature,
        });
    }
}
