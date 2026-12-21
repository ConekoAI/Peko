//! `device` domain request handler (ADR-108, ADR-111): the owner adds,
//! joins, lists and removes the account's devices, decides what waits
//! about the account, and the person's read mark.
//!
//! Every request here is the local user's: a device on the list is a way
//! to act as the owner, so only someone at the computer may add or remove
//! one. The phone's own requests never come through IPC; they arrive
//! over the tunnel (`tunnel/devices.rs`, `daemon/state/devices.rs`).
//!
//! Boundary rule F6: this module imports no other `ipc::handlers::*`.

use std::sync::Arc;

use async_trait::async_trait;

use crate::ipc::handlers::RequestHandler;
use crate::ipc::packet::{ChannelReadInfo, DevicesView, RequestPacket, ResponsePacket};
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::send_response::send_response;
use crate::ipc::server::PeerAddr;
use crate::tunnel::device_sync::ShownCode;
use peko_auth::caller::CallerContext;

/// Narrow port the `device` handler uses to reach daemon state.
#[async_trait]
pub(crate) trait DeviceHost: Send + Sync {
    /// Show a code that adds a device.
    async fn show_code(&self) -> Result<ShownCode, String>;

    /// Join this computer to its account's devices with a code.
    async fn join(&self, code: &str) -> Result<(), String>;

    /// ADR-153 D3: new devices asking to join, and the pause after
    /// numbers that didn't match (seconds).
    async fn join_asks(&self) -> (Vec<crate::tunnel::device_sync::AskShown>, Option<u64>) {
        (Vec::new(), None)
    }

    /// ADR-153 D2: the person's answer to an ask: the number, or `None`
    /// for *Not me*. The name of the device that joined.
    async fn answer_ask(
        &self,
        _request: &str,
        _number: Option<&str>,
    ) -> Result<Option<String>, String> {
        Err("this engine adds no devices".into())
    }

    /// ADR-151 §8: stop the account's reset.
    async fn stop_reset(&self) -> Result<(), String> {
        Err("this engine has no devices".into())
    }

    /// ADR-151 D3: make the account's recovery key; its text.
    async fn make_recovery_key(&self) -> Result<String, String> {
        Err("this engine makes no recovery key".into())
    }

    /// The account's devices and what waits about the account.
    async fn devices(&self) -> DevicesView;
    /// ADR-112: `of`'s name and code, as this computer holds them.
    async fn identity_code(&self, of: &str) -> (Option<String>, Option<String>);

    /// Remove a device from the account.
    async fn remove_device(&self, device_id: &str) -> Result<bool, String>;

    /// The owner's decision on something about the account.
    async fn decide_security(&self, id: &str, approve: bool) -> Result<String, String>;

    /// Move the person's read mark to the post `msg_id`, or to the newest
    /// post at or before `at`; whether it moved.
    async fn mark_read(
        &self,
        channel: &str,
        msg_id: Option<&str>,
        at: Option<&str>,
    ) -> Result<bool, String>;

    /// The person's read state in each of their conversations.
    async fn read_state(&self) -> Result<Vec<ChannelReadInfo>, String>;

    /// Who is answering in the person's conversations (ADR-140 D4).
    async fn answering(&self) -> Vec<peko_channel::AnsweringEntry>;

    /// ADR-161 D3: who is typing in the person's conversations, never the
    /// person.
    async fn typing(&self) -> Vec<peko_channel::TypingEntry> {
        Vec::new()
    }

    /// ADR-161 D3: the person's PekoHub account and whether this computer
    /// tells others they are typing.
    async fn typing_settings(&self) -> (Option<String>, bool) {
        (None, false)
    }

    /// ADR-161 D3: turn *Show when I'm typing* on or off.
    async fn set_typing_enabled(&self, _enabled: bool) -> Result<(Option<String>, bool), String> {
        Err("this engine does not show typing".into())
    }

    /// ADR-161 D3: a window or phone (`source`) says the person is typing
    /// in `channel`, or stopped; `false` when typing is not shown.
    async fn person_typing(
        &self,
        _source: &str,
        _channel: &str,
        _seq: u64,
        _typing: bool,
    ) -> Result<bool, String> {
        Ok(false)
    }
}

/// `device` domain request handler.
pub(crate) struct DeviceHandler {
    host: Arc<dyn DeviceHost>,
}

impl DeviceHandler {
    pub(crate) fn new(host: Arc<dyn DeviceHost>) -> Self {
        Self { host }
    }
}

#[async_trait]
impl RequestHandler for DeviceHandler {
    fn domain(&self) -> &'static str {
        "device"
    }

    fn matches(&self, request: &RequestPacket) -> bool {
        matches!(
            request,
            RequestPacket::DeviceAdd { .. }
                | RequestPacket::DeviceJoin { .. }
                | RequestPacket::DeviceJoinRequests { .. }
                | RequestPacket::DeviceJoinAnswer { .. }
                | RequestPacket::DeviceResetStop { .. }
                | RequestPacket::RecoveryKeyMake { .. }
                | RequestPacket::DeviceList { .. }
                | RequestPacket::IdentityCode { .. }
                | RequestPacket::DeviceRemove { .. }
                | RequestPacket::SecurityDecide { .. }
                | RequestPacket::ChannelMarkRead { .. }
                | RequestPacket::ChannelReadState { .. }
                | RequestPacket::ChannelActivity { .. }
                | RequestPacket::ChannelTyping { .. }
                | RequestPacket::TypingSettings { .. }
                | RequestPacket::TypingSettingsSet { .. }
        )
    }

    async fn handle(
        &self,
        request: RequestPacket,
        caller: &CallerContext,
        sink: &dyn ResponseSink,
        _peer: &PeerAddr,
    ) -> anyhow::Result<()> {
        let request_id = request.request_id();
        let error = |message: String| ResponsePacket::Error {
            request_id,
            message,
        };
        if !caller.is_local() {
            return send_response(
                sink,
                error("[permission_denied] local callers only".to_string()),
            )
            .await;
        }
        let response = match request {
            RequestPacket::DeviceAdd { .. } => match self.host.show_code().await {
                Ok(shown) => ResponsePacket::DeviceCodeShown {
                    request_id,
                    code: shown.code,
                    qr: shown.qr,
                    expires_at: shown.expires_at,
                },
                Err(message) => error(message),
            },
            RequestPacket::DeviceJoin { code, .. } => match self.host.join(&code).await {
                Ok(()) => ResponsePacket::Done {
                    request_id,
                    success: true,
                    error: None,
                },
                Err(message) => error(message),
            },
            RequestPacket::DeviceJoinRequests { .. } => {
                let (asks, paused_secs) = self.host.join_asks().await;
                ResponsePacket::DeviceJoinRequestsResult {
                    request_id,
                    requests: asks
                        .into_iter()
                        .map(|a| crate::ipc::packet::DeviceJoinAskInfo {
                            request: a.request,
                            name: a.name,
                            kind: a.kind,
                            asked_at: a.asked_at,
                        })
                        .collect(),
                    paused_secs,
                }
            }
            RequestPacket::DeviceJoinAnswer {
                request, number, ..
            } => match self.host.answer_ask(&request, number.as_deref()).await {
                Ok(joined) => ResponsePacket::DeviceJoinAnswered { request_id, joined },
                Err(message) => error(message),
            },
            RequestPacket::DeviceResetStop { .. } => match self.host.stop_reset().await {
                Ok(()) => ResponsePacket::Done {
                    request_id,
                    success: true,
                    error: None,
                },
                Err(message) => error(message),
            },
            RequestPacket::RecoveryKeyMake { .. } => match self.host.make_recovery_key().await {
                Ok(key) => ResponsePacket::RecoveryKeyMade { request_id, key },
                Err(message) => error(message),
            },
            RequestPacket::DeviceList { .. } => ResponsePacket::DeviceListResult {
                request_id,
                view: self.host.devices().await,
            },
            RequestPacket::IdentityCode { of, .. } => {
                let (name, code) = self.host.identity_code(&of).await;
                ResponsePacket::IdentityCodeResult {
                    request_id,
                    of,
                    name,
                    code,
                }
            }
            RequestPacket::DeviceRemove { device_id, .. } => {
                match self.host.remove_device(&device_id).await {
                    Ok(removed) => ResponsePacket::Done {
                        request_id,
                        success: removed,
                        error: None,
                    },
                    Err(message) => error(message),
                }
            }
            RequestPacket::SecurityDecide { id, approve, .. } => {
                match self.host.decide_security(&id, approve).await {
                    Ok(message) => ResponsePacket::ApprovalDecided {
                        request_id,
                        id,
                        approved: approve,
                        message,
                    },
                    Err(message) => error(message),
                }
            }
            RequestPacket::ChannelMarkRead {
                channel,
                msg_id,
                at,
                ..
            } => match self
                .host
                .mark_read(&channel, msg_id.as_deref(), at.as_deref())
                .await
            {
                Ok(moved) => match peko_protocol::channel::ChannelId::parse(&channel) {
                    Some(channel) => ResponsePacket::ChannelReadMarked {
                        request_id,
                        channel,
                        moved,
                    },
                    None => error(format!("invalid ChannelId: {channel}")),
                },
                Err(message) => error(message),
            },
            RequestPacket::ChannelReadState { .. } => match self.host.read_state().await {
                Ok(channels) => ResponsePacket::ChannelReadStateResult {
                    request_id,
                    channels,
                },
                Err(message) => error(message),
            },
            RequestPacket::ChannelActivity { include_typing, .. } => {
                ResponsePacket::ChannelActivityResult {
                    request_id,
                    channels: self.host.answering().await,
                    typing: if include_typing {
                        Some(self.host.typing().await)
                    } else {
                        None
                    },
                }
            }
            RequestPacket::ChannelTyping {
                channel,
                source,
                seq,
                typing,
                ..
            } => {
                // A window's own id, apart from the phones' (ADR-161 D3).
                let source = format!("window:{source}");
                match self
                    .host
                    .person_typing(&source, &channel, seq, typing)
                    .await
                {
                    Ok(accepted) => ResponsePacket::ChannelTypingResult {
                        request_id,
                        accepted,
                    },
                    Err(message) => error(message),
                }
            }
            RequestPacket::TypingSettings { .. } => {
                let (account, enabled) = self.host.typing_settings().await;
                ResponsePacket::TypingSettingsResult {
                    request_id,
                    account,
                    enabled,
                }
            }
            RequestPacket::TypingSettingsSet { enabled, .. } => {
                if caller.is_terminal() {
                    match self.host.set_typing_enabled(enabled).await {
                        Ok((account, enabled)) => ResponsePacket::TypingSettingsResult {
                            request_id,
                            account,
                            enabled,
                        },
                        Err(message) => error(message),
                    }
                } else {
                    error("[permission_denied] only this computer's own apps change this".into())
                }
            }
            _ => unreachable!("DeviceHandler::matches allowed an unhandled variant"),
        };
        send_response(sink, response).await
    }
}
