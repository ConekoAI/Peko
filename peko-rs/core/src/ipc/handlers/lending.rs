//! `lending` domain request handler (ADR-145 D11): what this computer
//! lends the owner's pekos on their other computers.
//!
//! `lending_list` and `lending_withdraw` answer local callers;
//! `lending_set` and `lending_decide` only the person at this computer
//! (`caller.is_terminal()`): an HTTP key, a phone or another computer
//! never widens what is lent (D3).

use async_trait::async_trait;
use serde_json::{json, Value};

use crate::ipc::handlers::RequestHandler;
use crate::ipc::packet::{RequestPacket, ResponsePacket};
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::send_response::send_response;
use crate::ipc::server::PeerAddr;
use crate::lending::{Lent, Withdrawal};
use peko_auth::caller::CallerContext;

/// See the module docs.
pub(crate) struct LendingHandler;

async fn body(log: Option<u32>) -> Result<Value, String> {
    let service = crate::lending::service().ok_or("lending is not available here")?;
    let mut body = service.status().await;
    body["pekos"] = json!(service
        .account_pekos()
        .await
        .into_iter()
        .map(|(key, name, host, host_name)| json!({
            "peko": key,
            "name": name,
            "host": host,
            "host_name": host_name,
        }))
        .collect::<Vec<_>>());
    if let Some(limit) = log {
        body["log"] = json!(service.log(limit as usize));
    }
    Ok(body)
}

async fn handle(request: RequestPacket, caller: &CallerContext) -> Result<Value, String> {
    if !caller.is_local() {
        return Err("[permission_denied] local callers only".into());
    }
    let service = crate::lending::service().ok_or("lending is not available here")?;
    match request {
        RequestPacket::LendingList { log, .. } => body(log).await,
        RequestPacket::LendingSet {
            peko,
            on,
            tools,
            roots,
            ask,
            ..
        } => {
            if !caller.is_terminal() {
                return Err(
                    "[permission_denied] only the person at this computer lends its tools".into(),
                );
            }
            let (key, name, host) = service.resolve_peko(&peko, on.as_deref()).await?;
            service
                .lend(
                    &key,
                    Lent {
                        name,
                        host,
                        tools,
                        roots,
                        ask,
                    },
                )
                .await?;
            body(None).await
        }
        RequestPacket::LendingWithdraw {
            computer,
            peko,
            tools,
            roots,
            ..
        } => {
            let peko = match (&peko, &computer) {
                (Some(p), None) if !p.starts_with("did:key:") => Some(
                    service
                        .file()
                        .read()
                        .peko
                        .iter()
                        .find(|(_, l)| l.name.eq_ignore_ascii_case(p))
                        .map(|(k, _)| k.clone())
                        .ok_or_else(|| format!("this computer lends nothing to {p:?}"))?,
                ),
                _ => peko,
            };
            let withdrawal = Withdrawal { peko, tools, roots };
            match computer {
                Some(computer) => service.withdraw_on(&computer, withdrawal).await?,
                None => {
                    service.withdraw(&withdrawal).await?;
                }
            }
            body(None).await
        }
        RequestPacket::LendingDecide { call_id, allow, .. } => {
            if !caller.is_terminal() {
                return Err(
                    "[permission_denied] only the person at this computer decides its calls".into(),
                );
            }
            service.decide(&call_id, allow)?;
            body(None).await
        }
        _ => Err("not a lending request".into()),
    }
}

#[async_trait]
impl RequestHandler for LendingHandler {
    fn domain(&self) -> &'static str {
        "lending"
    }

    fn matches(&self, request: &RequestPacket) -> bool {
        matches!(
            request,
            RequestPacket::LendingList { .. }
                | RequestPacket::LendingSet { .. }
                | RequestPacket::LendingWithdraw { .. }
                | RequestPacket::LendingDecide { .. }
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
        let response = match handle(request, caller).await {
            Ok(body) => ResponsePacket::LendingResult { request_id, body },
            Err(message) => ResponsePacket::Error {
                request_id,
                message,
            },
        };
        send_response(sink, response).await
    }
}
