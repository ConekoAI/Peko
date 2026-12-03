//! `scheduled` domain request handler: messages the local user wrote to
//! be sent later.
//!
//! Owns `ScheduledAdd`, `ScheduledList`, `ScheduledUpdate`,
//! `ScheduledCancel` and `ScheduledSendNow`. The handler only keeps,
//! lists, changes and drops messages;
//! `daemon::scheduled` sends each one when its time comes.
//!
//! Only the engine's own computer may use these: a scheduled message is
//! sent later as the local user, with files the engine read itself.

use std::sync::Arc;

use async_trait::async_trait;

use crate::daemon::scheduled::{NewScheduled, ScheduledStore};
use crate::ipc::handlers::RequestHandler;
use crate::ipc::packet::{RequestPacket, ResponsePacket, ScheduledTarget};
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::send_response::send_response;
use crate::ipc::server::PeerAddr;
use peko_auth::caller::CallerContext;

/// Narrow port the `scheduled` handler uses to reach daemon state.
#[async_trait]
pub(crate) trait ScheduledHost: Send + Sync {
    /// The store of waiting messages.
    fn scheduled_store(&self) -> Arc<ScheduledStore>;

    /// Whether this engine has a peko of that name.
    async fn has_peko(&self, name: &str) -> bool;
}

pub(crate) struct ScheduledHandler {
    host: Arc<dyn ScheduledHost>,
}

impl ScheduledHandler {
    pub(crate) fn new(host: Arc<dyn ScheduledHost>) -> Self {
        Self { host }
    }

    /// Why `target` cannot be sent to, if it cannot. The send itself
    /// checks again when the time comes; this refuses a mistake while
    /// the person is still looking at it.
    async fn refuse_target(&self, target: &ScheduledTarget) -> Option<String> {
        match target {
            ScheduledTarget::Peko { name } => (!self.host.has_peko(name).await)
                .then(|| format!("[not_found] Peko '{name}' not found")),
            ScheduledTarget::Channel { channel } => {
                peko_protocol::channel::ChannelId::parse(channel)
                    .is_none()
                    .then(|| format!("[invalid] invalid ChannelId: {channel}"))
            }
        }
    }
}

#[async_trait]
impl RequestHandler for ScheduledHandler {
    fn domain(&self) -> &'static str {
        "scheduled"
    }

    fn matches(&self, request: &RequestPacket) -> bool {
        matches!(
            request,
            RequestPacket::ScheduledAdd { .. }
                | RequestPacket::ScheduledList { .. }
                | RequestPacket::ScheduledCancel { .. }
                | RequestPacket::ScheduledSendNow { .. }
                | RequestPacket::ScheduledUpdate { .. }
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
        if !caller.is_terminal() {
            return done(
                sink,
                request_id,
                Err("[forbidden] only the local user may schedule a message".into()),
            )
            .await;
        }
        let store = self.host.scheduled_store();
        match request {
            RequestPacket::ScheduledAdd {
                target,
                text,
                deliver_at,
                attachments,
                model,
                reply_to,
                ..
            } => {
                if let Some(reason) = self.refuse_target(&target).await {
                    return done(sink, request_id, Err(reason)).await;
                }
                let new = NewScheduled {
                    target,
                    text,
                    attachments,
                    model,
                    reply_to,
                    deliver_at,
                };
                // Copying the files is blocking work.
                let added =
                    tokio::task::spawn_blocking(move || store.add(new, chrono::Utc::now())).await?;
                match added {
                    Ok(message) => {
                        send_response(
                            sink,
                            ResponsePacket::ScheduledSaved {
                                request_id,
                                message,
                            },
                        )
                        .await
                    }
                    Err(reason) => done(sink, request_id, Err(reason)).await,
                }
            }
            RequestPacket::ScheduledList { .. } => {
                send_response(
                    sink,
                    ResponsePacket::ScheduledListResult {
                        request_id,
                        messages: store.list(),
                    },
                )
                .await
            }
            RequestPacket::ScheduledUpdate {
                id,
                text,
                deliver_at,
                ..
            } => match store.update(&id, text, deliver_at, chrono::Utc::now()) {
                Ok(Some(message)) => {
                    send_response(
                        sink,
                        ResponsePacket::ScheduledSaved {
                            request_id,
                            message,
                        },
                    )
                    .await
                }
                Ok(None) => done(sink, request_id, found(Ok(false), &id)).await,
                Err(reason) => done(sink, request_id, Err(reason)).await,
            },
            RequestPacket::ScheduledCancel { id, .. } => {
                done(sink, request_id, found(store.cancel(&id), &id)).await
            }
            RequestPacket::ScheduledSendNow { id, .. } => {
                let due = store.send_now(&id, chrono::Utc::now());
                done(sink, request_id, found(due, &id)).await
            }
            _ => unreachable!("ScheduledHandler::matches allowed an unhandled variant"),
        }
    }
}

/// `Ok(false)` from the store means the message is not there: it was
/// sent, or removed, in the meantime.
fn found(result: Result<bool, String>, id: &str) -> Result<(), String> {
    match result {
        Ok(true) => Ok(()),
        Ok(false) => Err(format!("[not_found] no scheduled message {id}")),
        Err(reason) => Err(reason),
    }
}

/// Answer a request with one packet: `Done`, or an `Error` carrying the
/// reason.
async fn done(
    sink: &dyn ResponseSink,
    request_id: u64,
    result: Result<(), String>,
) -> anyhow::Result<()> {
    let packet = match result {
        Ok(()) => ResponsePacket::Done {
            request_id,
            success: true,
            error: None,
        },
        Err(message) => ResponsePacket::Error {
            request_id,
            message,
        },
    };
    send_response(sink, packet).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Host {
        store: Arc<ScheduledStore>,
    }

    #[async_trait]
    impl ScheduledHost for Host {
        fn scheduled_store(&self) -> Arc<ScheduledStore> {
            Arc::clone(&self.store)
        }

        async fn has_peko(&self, name: &str) -> bool {
            name == "mochi"
        }
    }

    #[derive(Default)]
    struct Sink(Mutex<Vec<ResponsePacket>>);

    #[async_trait]
    impl ResponseSink for Sink {
        async fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
            let packet = ResponsePacket::from_bytes(bytes).expect("a response packet");
            self.0.lock().unwrap().push(packet);
            Ok(())
        }
    }

    fn peer() -> PeerAddr {
        PeerAddr::Ip("127.0.0.1:1".parse().unwrap())
    }

    /// Run one request; every request is answered with one packet.
    async fn call(
        handler: &ScheduledHandler,
        caller: &CallerContext,
        request: RequestPacket,
    ) -> ResponsePacket {
        let sink = Sink::default();
        assert!(handler.matches(&request));
        handler
            .handle(request, caller, &sink, &peer())
            .await
            .unwrap();
        let mut packets = sink.0.into_inner().unwrap();
        assert_eq!(packets.len(), 1, "one answer a request: {packets:?}");
        packets.remove(0)
    }

    fn add(target: ScheduledTarget, text: &str) -> RequestPacket {
        RequestPacket::ScheduledAdd {
            request_id: 7,
            target,
            text: text.into(),
            deliver_at: chrono::Utc::now() + chrono::Duration::hours(1),
            attachments: Vec::new(),
            model: None,
            reply_to: None,
        }
    }

    fn mochi() -> ScheduledTarget {
        ScheduledTarget::Peko {
            name: "mochi".into(),
        }
    }

    fn handler(dir: &std::path::Path) -> ScheduledHandler {
        ScheduledHandler::new(Arc::new(Host {
            store: Arc::new(ScheduledStore::open(dir)),
        }))
    }

    #[tokio::test]
    async fn the_local_user_schedules_lists_and_cancels() {
        let dir = tempfile::tempdir().unwrap();
        let handler = handler(dir.path());
        let local = CallerContext::local();

        let ResponsePacket::ScheduledSaved {
            request_id,
            message,
        } = call(&handler, &local, add(mochi(), "good morning")).await
        else {
            panic!("expected ScheduledSaved");
        };
        assert_eq!(request_id, 7);
        assert_eq!(message.text, "good morning");

        let listed = call(
            &handler,
            &local,
            RequestPacket::ScheduledList { request_id: 8 },
        )
        .await;
        let ResponsePacket::ScheduledListResult { messages, .. } = listed else {
            panic!("expected ScheduledListResult");
        };
        assert_eq!(messages, std::slice::from_ref(&message));

        let later = chrono::Utc::now() + chrono::Duration::days(1);
        let ResponsePacket::ScheduledSaved {
            message: changed, ..
        } = call(
            &handler,
            &local,
            RequestPacket::ScheduledUpdate {
                request_id: 8,
                id: message.id.clone(),
                text: Some("good evening".into()),
                deliver_at: Some(later),
            },
        )
        .await
        else {
            panic!("expected ScheduledSaved");
        };
        assert_eq!(changed.text, "good evening");
        assert_eq!(changed.deliver_at, later);

        let cancel = || RequestPacket::ScheduledCancel {
            request_id: 9,
            id: message.id.clone(),
        };
        assert!(matches!(
            call(&handler, &local, cancel()).await,
            ResponsePacket::Done { success: true, .. }
        ));
        let ResponsePacket::Error { message: again, .. } = call(&handler, &local, cancel()).await
        else {
            panic!("expected Error");
        };
        assert!(again.starts_with("[not_found]"), "{again}");
    }

    #[tokio::test]
    async fn a_message_to_nowhere_is_refused_while_you_are_looking() {
        let dir = tempfile::tempdir().unwrap();
        let handler = handler(dir.path());
        let local = CallerContext::local();
        for (target, reason) in [
            (
                ScheduledTarget::Peko {
                    name: "nobody".into(),
                },
                "[not_found]",
            ),
            (
                ScheduledTarget::Channel {
                    channel: "not a channel".into(),
                },
                "[invalid]",
            ),
        ] {
            let ResponsePacket::Error { message, .. } =
                call(&handler, &local, add(target, "hi")).await
            else {
                panic!("expected Error");
            };
            assert!(message.starts_with(reason), "{message}");
        }
        let ResponsePacket::Error { message, .. } = call(&handler, &local, add(mochi(), " ")).await
        else {
            panic!("expected Error");
        };
        assert!(message.starts_with("[invalid]"), "{message}");
    }

    /// A scheduled message is sent later as the local user, so only the
    /// engine's own computer may keep, see or change one: not a signed-in
    /// account, and not an `owner` key either.
    #[tokio::test]
    async fn only_the_engines_own_computer_may_schedule() {
        let dir = tempfile::tempdir().unwrap();
        let handler = handler(dir.path());
        let owner_key =
            CallerContext::from_api_key("pkr_own".into(), vec![peko_auth::ApiKeyScope::Owner]);
        for caller in [CallerContext::from_jwt("user:alice".into()), owner_key] {
            for request in [
                add(mochi(), "hi"),
                RequestPacket::ScheduledList { request_id: 1 },
                RequestPacket::ScheduledCancel {
                    request_id: 1,
                    id: "x".into(),
                },
                RequestPacket::ScheduledSendNow {
                    request_id: 1,
                    id: "x".into(),
                },
                RequestPacket::ScheduledUpdate {
                    request_id: 1,
                    id: "x".into(),
                    text: Some("hi".into()),
                    deliver_at: None,
                },
            ] {
                let ResponsePacket::Error { message, .. } = call(&handler, &caller, request).await
                else {
                    panic!("expected Error");
                };
                assert!(message.starts_with("[forbidden]"), "{message}");
            }
        }
        assert!(handler.host.scheduled_store().list().is_empty());
    }
}
