//! Tests for the visitor door (ADR-146). The door runs against a fake
//! [`VisitorHost`] that plays the engine: it records the requests the
//! door makes and answers them as the engine's handlers would.

use std::sync::Mutex as StdMutex;

use super::*;
use crate::ipc::send_response::send_response;

const ORIGIN_OK: &str = "https://bakery.example";

fn site() -> Site {
    Site {
        origins: vec![ORIGIN_OK.into()],
        greeting: Some("Hi! Ask me about orders.".into()),
        budget_all: web_visitors::default_budgets_all(),
        new_visitors: 300,
        identity_keys: vec![web_visitors::tests::public(&business_key())],
        anonymous: true,
    }
}

/// The key a business's backend signs its identity tokens with.
fn business_key() -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[3u8; 32])
}

/// An identity token for `sub`, good for ten minutes.
fn identity(sub: &str) -> String {
    web_visitors::tests::identity_token(
        &business_key(),
        &serde_json::json!({"alg": "EdDSA", "typ": "JWT"}),
        &serde_json::json!({"sub": sub, "aud": "desk", "name": "Ada",
                            "exp": Utc::now().timestamp() + 600}),
    )
}

#[derive(Default)]
struct FakeHost {
    /// Requests the door sent to the engine.
    calls: StdMutex<Vec<RequestPacket>>,
    /// The next limit to answer with, once.
    new_visitor_limit: StdMutex<Option<Limit>>,
    spend_limit: StdMutex<Option<Limit>>,
    /// A send is refused with this.
    refuse_send: StdMutex<Option<String>>,
    /// The conversation's posts, as the engine's log has them.
    log: StdMutex<Vec<PrincipalLogMessage>>,
    phase: StdMutex<Option<String>>,
    /// The conversation's last run failed, as the engine reports it.
    failure: StdMutex<Option<crate::ipc::packet::RunFailureInfo>>,
    /// The watch sends no live reply: the visitor's post stays the last.
    no_reply: StdMutex<bool>,
    /// D11: the peko talks only to visitors a website names.
    named_only: StdMutex<bool>,
}

impl FakeHost {
    fn peko(&self) -> OpenPeko {
        OpenPeko {
            id: "p_desk".into(),
            name: "desk".into(),
            shown: "Bakery Desk".into(),
            site: Site {
                anonymous: !*self.named_only.lock().unwrap(),
                ..site()
            },
        }
    }

    fn post(&self, sender: ActorRef, text: &str, msg_id: &str, line: usize) {
        let mut message = PrincipalLogMessage::new(sender, text, None);
        message.id = format!("chan_{line}");
        message.msg_id = Some(msg_id.into());
        self.log.lock().unwrap().push(message);
    }
}

#[async_trait]
impl VisitorHost for FakeHost {
    async fn peko_named(&self, name: &str) -> Option<OpenPeko> {
        (name == "desk").then(|| self.peko())
    }
    async fn peko_by_id(&self, id: &str) -> Option<OpenPeko> {
        (id == "p_desk").then(|| self.peko())
    }
    async fn origin_known(&self, origin: &str) -> bool {
        origin == ORIGIN_OK
    }
    async fn hub_person(&self, token: &str, _peko: &OpenPeko) -> Result<Identity, &'static str> {
        // The engine checks PekoHub's signature; here a token is the
        // account id it names, or `bad`.
        if token == "bad" {
            return Err("the PekoHub token is not one this peko accepts");
        }
        Ok(Identity {
            id: token.to_string(),
            name: Some("Maya".into()),
            until: Utc::now().timestamp() + 600,
        })
    }
    fn admit_new_visitor(&self, _peko: &OpenPeko) -> Result<(), Limit> {
        self.new_visitor_limit.lock().unwrap().map_or(Ok(()), Err)
    }
    fn admit_spend(&self, _peko: &OpenPeko) -> Result<(), Limit> {
        self.spend_limit.lock().unwrap().map_or(Ok(()), Err)
    }
    async fn call(&self, request: RequestPacket, sink: HttpSink) -> anyhow::Result<()> {
        self.calls.lock().unwrap().push(request.clone());
        let request_id = request.request_id();
        match request {
            RequestPacket::PrincipalSendStream { .. } => {
                let refused = self.refuse_send.lock().unwrap().clone();
                if let Some(message) = refused {
                    send_response(
                        &sink,
                        ResponsePacket::Error {
                            request_id,
                            message,
                        },
                    )
                    .await?;
                    return Ok(());
                }
                send_response(
                    &sink,
                    ResponsePacket::Text {
                        request_id,
                        seq: 0,
                        chunk: "On it".into(),
                    },
                )
                .await?;
                send_response(
                    &sink,
                    ResponsePacket::Done {
                        request_id,
                        success: true,
                        error: None,
                    },
                )
                .await
            }
            RequestPacket::PrincipalLog { name, peer, .. } => {
                let messages = self.log.lock().unwrap().clone();
                let run_failure = self.failure.lock().unwrap().clone();
                if messages.is_empty() {
                    return send_response(
                        &sink,
                        ResponsePacket::Error {
                            request_id,
                            message: "[not_found] no thread yet".into(),
                        },
                    )
                    .await
                    .map_err(Into::into);
                }
                send_response(
                    &sink,
                    ResponsePacket::PrincipalLog {
                        request_id,
                        name,
                        peer: peer.expect("the door names the visitor"),
                        messages,
                        next_cursor: None,
                        has_more: false,
                        run_failure,
                        channel: peko_protocol::channel::ChannelId::parse(&format!(
                            "dm_{}",
                            "a".repeat(64)
                        )),
                    },
                )
                .await
                .map_err(Into::into)
            }
            RequestPacket::PrincipalLogWatch { .. } => {
                let messages = self.log.lock().unwrap().clone();
                for message in messages {
                    send_response(
                        &sink,
                        ResponsePacket::PrincipalLogAppended {
                            request_id,
                            message,
                        },
                    )
                    .await?;
                }
                let answered = !*self.no_reply.lock().unwrap();
                if answered {
                    // One live post, then stay open as a watch does.
                    let mut live = PrincipalLogMessage::new(
                        ActorRef::Principal(peko_subject::Route::local("p_desk")),
                        "A live reply",
                        None,
                    );
                    live.msg_id = Some("msg_live".into());
                    send_response(
                        &sink,
                        ResponsePacket::PrincipalLogAppended {
                            request_id,
                            message: live,
                        },
                    )
                    .await?;
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok(())
            }
            _ => anyhow::bail!("not in this test"),
        }
    }
    fn answering(&self, _channel: &str) -> Option<String> {
        self.phase.lock().unwrap().clone()
    }
}

struct Running {
    base: String,
    host: Arc<FakeHost>,
    _stop: tokio::sync::broadcast::Sender<()>,
}

async fn door_with(new_per_hour: u32, messages_per_minute: u32) -> Running {
    let host = Arc::new(FakeHost::default());
    let (stop, shutdown) = tokio::sync::broadcast::channel(1);
    let config = VisitorDoorConfig {
        addr: "127.0.0.1:0".parse().unwrap(),
        hosts: Vec::new(),
        proxies: Vec::new(),
        new_per_hour,
        messages_per_minute,
    };
    let (bound, _) = start(
        Arc::clone(&host) as Arc<dyn VisitorHost>,
        config,
        TokenKey::for_tests(),
        shutdown,
    )
    .await
    .unwrap();
    Running {
        base: format!("http://{bound}"),
        host,
        _stop: stop,
    }
}

async fn door() -> Running {
    door_with(DEFAULT_NEW_PER_HOUR, DEFAULT_MESSAGES_PER_MINUTE).await
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().no_proxy().build().unwrap()
}

async fn open_session(run: &Running) -> (String, String) {
    let response = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", ORIGIN_OK)
        .json(&serde_json::json!({ "peko": "desk", "name": "Maya" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    (
        body["token"].as_str().unwrap().to_string(),
        body["visitor"].as_str().unwrap().to_string(),
    )
}

#[test]
fn a_token_names_its_visitor_and_cannot_be_changed() {
    let key = TokenKey::for_tests();
    let claims = Claims {
        peko: "p_desk".into(),
        visitor: "web.abc".into(),
        name: Some("Maya".into()),
        issued: 1_000_000,
        until: None,
        hub: false,
    };
    let token = key.sign(&claims);
    assert_eq!(key.verify(&token, 1_000_100), Some(claims.clone()));

    // Another key did not sign it.
    assert_eq!(TokenKey(vec![9u8; 32]).verify(&token, 1_000_100), None);
    // A changed payload does not carry the signature.
    let (_, tag) = token.split_once('.').unwrap();
    let forged =
        serde_json::json!({"v":1,"p":"p_other","u":"web.abc","n":null,"t":1_000_000}).to_string();
    let forged = format!("{}.{tag}", URL_SAFE_NO_PAD.encode(forged));
    assert_eq!(key.verify(&forged, 1_000_100), None);
    // Good for 90 days, not 91.
    assert!(key.verify(&token, 1_000_000 + 90 * 86_400).is_some());
    assert_eq!(key.verify(&token, 1_000_000 + 91 * 86_400), None);
    // Only a visitor the door made.
    let other = key.sign(&Claims {
        visitor: "+15550100".into(),
        ..claims.clone()
    });
    assert_eq!(key.verify(&other, 1_000_100), None);
    // Or one a business named, until its word runs out.
    let named = Claims {
        visitor: "cust123".into(),
        until: Some(1_000_600),
        ..claims
    };
    let token = key.sign(&named);
    assert_eq!(key.verify(&token, 1_000_100), Some(named.clone()));
    assert_eq!(key.verify(&token, 1_000_600), None);
    let posing = key.sign(&Claims {
        visitor: "web.abc".into(),
        ..named
    });
    assert_eq!(key.verify(&posing, 1_000_100), None);
}

/// A business's backend names its customer with a token it signed: the
/// visitor is then that customer, in the conversation a relay sending as
/// them reaches, for as long as the page keeps naming them.
#[tokio::test]
async fn a_business_names_its_customer_with_a_signed_token() {
    let run = door().await;
    let session = |body: serde_json::Value, token: Option<String>| {
        let mut req = client()
            .post(format!("{}/v1/visitor/session", run.base))
            .header("Origin", ORIGIN_OK)
            .json(&body);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        req.send()
    };
    let response = session(
        serde_json::json!({"peko": "desk", "identity": identity("cust123")}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["visitor"], "cust123");
    assert_eq!(body["identified"], true);
    let token = body["token"].as_str().unwrap().to_string();

    let sent = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "text": "Where is my order?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 202);
    let calls = run.host.calls.lock().unwrap().clone();
    let [RequestPacket::PrincipalSendStream { send_as, .. }] = &calls[..] else {
        panic!("one send, got {calls:?}");
    };
    let send_as = send_as.as_ref().unwrap();
    assert_eq!(send_as.actor, "visitor:local:cust123");
    assert_eq!(send_as.name.as_deref(), Some("Ada"));

    // A new page names them again: the same customer, not a new visitor,
    // however many pages they open.
    *run.host.new_visitor_limit.lock().unwrap() = Some(Limit::NewVisitors);
    let again: serde_json::Value = session(
        serde_json::json!({"peko": "desk", "identity": identity("cust123")}),
        Some(token.clone()),
    )
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(again["visitor"], "cust123");
    *run.host.new_visitor_limit.lock().unwrap() = None;

    // A page that no longer names anyone (they signed out) starts an
    // anonymous visitor, whatever token the browser kept.
    let after: serde_json::Value = session(serde_json::json!({"peko": "desk"}), Some(token))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(after["identified"], false);
    assert!(after["visitor"].as_str().unwrap().starts_with("web."));

    // A token the business did not sign names no one.
    let forged = web_visitors::tests::identity_token(
        &ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]),
        &serde_json::json!({"alg": "EdDSA"}),
        &serde_json::json!({"sub": "cust999", "aud": "desk",
                            "exp": Utc::now().timestamp() + 600}),
    );
    let refused = session(
        serde_json::json!({"peko": "desk", "identity": forged}),
        None,
    )
    .await
    .unwrap();
    assert_eq!(refused.status(), 401);
    assert_eq!(run.host.calls.lock().unwrap().len(), 1);
}

/// ADR-146 D10: PekoHub names the person at the widget as one of its
/// accounts. The conversation is then the one that account has with the
/// peko (`user:hub:<id>`), which is the one Peko Chat shows them.
#[tokio::test]
async fn pekohub_names_the_person_as_their_account() {
    let run = door().await;
    let session = |body: serde_json::Value| {
        client()
            .post(format!("{}/v1/visitor/session", run.base))
            .header("Origin", ORIGIN_OK)
            .json(&body)
            .send()
    };
    let response = session(serde_json::json!({"peko": "desk", "hub_identity": "acct-1"}))
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["visitor"], "acct-1");
    assert_eq!(body["identified"], true);
    assert_eq!(body["account"], true);
    let token = body["token"].as_str().unwrap().to_string();

    let sent = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "text": "How many posts do I have?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 202);
    // Their history is read as that account's conversation too.
    let history = client()
        .get(format!("{}/v1/visitor/history", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(history.status(), 200);
    let calls = run.host.calls.lock().unwrap().clone();
    let [RequestPacket::PrincipalSendStream { send_as, .. }, RequestPacket::PrincipalLog { peer, .. }] =
        &calls[..]
    else {
        panic!("a send and a read, got {calls:?}");
    };
    let send_as = send_as.as_ref().unwrap();
    assert_eq!(send_as.actor, "user:hub:acct-1");
    assert_eq!(send_as.name.as_deref(), Some("Maya"));
    assert_eq!(
        peer.as_ref().unwrap().canonical_address(),
        "user:hub:acct-1"
    );

    // A token PekoHub did not sign names no one, and a page sends one
    // kind of identity, not both.
    let refused = session(serde_json::json!({"peko": "desk", "hub_identity": "bad"}))
        .await
        .unwrap();
    assert_eq!(refused.status(), 401);
    let both = session(
        serde_json::json!({"peko": "desk", "hub_identity": "acct-1", "identity": identity("c1")}),
    )
    .await
    .unwrap();
    assert_eq!(both.status(), 400);
}

/// D11: a peko may talk only to visitors a website names. Someone no
/// one names gets no conversation, and a token from before the setting
/// stops working; a named visitor is let in as before.
#[tokio::test]
async fn a_peko_may_take_only_visitors_a_website_names() {
    let run = door().await;
    let (old_token, _) = open_session(&run).await;
    *run.host.named_only.lock().unwrap() = true;

    let session = |body: serde_json::Value, token: Option<&str>| {
        let mut req = client()
            .post(format!("{}/v1/visitor/session", run.base))
            .header("Origin", ORIGIN_OK)
            .json(&body);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        req.send()
    };
    for token in [None, Some(old_token.as_str())] {
        let refused = session(serde_json::json!({"peko": "desk"}), token)
            .await
            .unwrap();
        assert_eq!(refused.status(), 401);
        let body: serde_json::Value = refused.json().await.unwrap();
        assert_eq!(body["limit"], "sign_in");
    }
    // The token they held no longer sends anything.
    let sent = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&old_token)
        .json(&serde_json::json!({ "text": "hello?" }))
        .send()
        .await
        .unwrap();
    assert_eq!(sent.status(), 401);
    assert!(run.host.calls.lock().unwrap().is_empty());

    // PekoHub's word, or the business's, still opens a conversation.
    for body in [
        serde_json::json!({"peko": "desk", "hub_identity": "acct-1"}),
        serde_json::json!({"peko": "desk", "identity": identity("cust123")}),
    ] {
        assert_eq!(session(body, None).await.unwrap().status(), 200);
    }
}

/// A door token is PekoHub's word for one account and one peko, never
/// for this computer's own account.
#[test]
fn a_door_token_names_one_account_for_one_peko() {
    let token = |purpose: Option<&str>, peko: &str, sub: &str| peko_auth::jwt::ValidatedJwt {
        sub: sub.into(),
        kind: Some("user".into()),
        name: Some("Maya".into()),
        email: None,
        permissions: Vec::new(),
        purpose: purpose.map(str::to_string),
        peko: Some(peko.into()),
        handle: Some("maya".into()),
        exp: 2_000,
    };
    let read = |t: &peko_auth::jwt::ValidatedJwt| {
        web_visitors::hub_person(t, "desk", Some("owner-1"), 1_000)
    };
    let person = read(&token(Some("door"), "desk", "acct-1")).unwrap();
    assert_eq!((person.id.as_str(), person.until), ("acct-1", 2_000));
    assert_eq!(person.name.as_deref(), Some("Maya"));
    // A bridge token, another peko's token, the computer's own account,
    // an id that is no account's, a spent token.
    assert!(read(&token(None, "desk", "acct-1")).is_err());
    assert!(read(&token(Some("door"), "other", "acct-1")).is_err());
    assert!(read(&token(Some("door"), "desk", "owner-1")).is_err());
    assert!(read(&token(Some("door"), "desk", "user:hub:x")).is_err());
    assert!(
        web_visitors::hub_person(&token(Some("door"), "desk", "acct-1"), "desk", None, 2_000)
            .is_err()
    );
}

#[test]
fn the_key_is_made_once_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let first = TokenKey::load_or_create(dir.path()).unwrap();
    let again = TokenKey::load_or_create(dir.path()).unwrap();
    assert_eq!(first.0, again.0);
    assert_eq!(first.0.len(), 32);
}

#[test]
fn a_range_holds_its_addresses() {
    let range = Cidr::parse("172.16.0.0/12").unwrap();
    assert!(range.contains("172.20.1.9".parse().unwrap()));
    assert!(!range.contains("172.32.0.1".parse().unwrap()));
    assert!(!range.contains("::1".parse().unwrap()));
    let one = Cidr::parse("10.0.0.5").unwrap();
    assert!(one.contains("10.0.0.5".parse().unwrap()));
    assert!(!one.contains("10.0.0.6".parse().unwrap()));
    assert!(Cidr::parse("10.0.0.0/40").is_none());
    assert!(Cidr::parse("caddy").is_none());
}

#[test]
fn the_door_is_off_unless_set_and_refuses_an_open_bind_without_names() {
    let off = NetworkConfig::default();
    assert_eq!(VisitorDoorConfig::from_config(&off).unwrap(), None);

    let open = NetworkConfig {
        visitors: Some("0.0.0.0:11437".into()),
        ..NetworkConfig::default()
    };
    let refusal = VisitorDoorConfig::from_config(&open)
        .unwrap_err()
        .to_string();
    assert!(refusal.contains("visitor_hosts"), "{refusal}");

    let named = NetworkConfig {
        visitors: Some("0.0.0.0:11437".into()),
        visitor_hosts: vec!["Desk.Example.com".into()],
        visitor_proxies: vec!["172.16.0.0/12".into()],
        ..NetworkConfig::default()
    };
    let config = VisitorDoorConfig::from_config(&named).unwrap().unwrap();
    assert_eq!(config.hosts, vec!["desk.example.com".to_string()]);
    assert_eq!(config.new_per_hour, DEFAULT_NEW_PER_HOUR);

    let bad = NetworkConfig {
        visitors: Some("127.0.0.1:11437".into()),
        visitor_proxies: vec!["the proxy".into()],
        ..NetworkConfig::default()
    };
    assert!(VisitorDoorConfig::from_config(&bad).is_err());
}

#[tokio::test]
async fn a_session_gives_a_token_the_name_shown_and_the_greeting() {
    let run = door().await;
    let response = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", ORIGIN_OK)
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response
            .headers()
            .get("access-control-allow-origin")
            .unwrap(),
        ORIGIN_OK
    );
    let body: serde_json::Value = response.json().await.unwrap();
    assert!(body["visitor"].as_str().unwrap().starts_with("web."));
    assert_eq!(body["peko"]["name"], "Bakery Desk");
    assert_eq!(body["greeting"], "Hi! Ask me about orders.");
    assert!(body["token"].as_str().unwrap().contains('.'));
}

#[tokio::test]
async fn a_returning_visitor_keeps_their_conversation() {
    let run = door().await;
    let (token, visitor) = open_session(&run).await;
    let response = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["visitor"].as_str().unwrap(), visitor);
}

/// D1: a peko that does not exist and a page it does not list get the
/// same answer, so the door does not say which pekos an engine hosts.
#[tokio::test]
async fn an_unknown_peko_and_an_unlisted_page_read_the_same() {
    let run = door().await;
    let ask = |peko: &'static str, origin: &'static str| {
        let base = run.base.clone();
        async move {
            let response = client()
                .post(format!("{base}/v1/visitor/session"))
                .header("Origin", origin)
                .json(&serde_json::json!({ "peko": peko }))
                .send()
                .await
                .unwrap();
            (response.status(), response.text().await.unwrap())
        }
    };
    let unknown = ask("nobody", ORIGIN_OK).await;
    let unlisted = ask("desk", "https://evil.example").await;
    assert_eq!(unknown.0, 404);
    assert_eq!(unknown, unlisted);

    // No Origin at all: not a page.
    let bare = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(bare.status(), 404);
}

/// An answer is readable only by a page some peko lists: a refusal to
/// any other page carries no CORS header.
#[tokio::test]
async fn a_refusal_does_not_echo_an_unlisted_origin() {
    let run = door().await;
    let response = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", "https://evil.example")
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 404);
    assert!(response
        .headers()
        .get("access-control-allow-origin")
        .is_none());
}

/// A visitor may hold a few event streams open, not any number.
#[tokio::test]
async fn a_visitor_has_a_bounded_number_of_open_streams() {
    let run = door().await;
    let (token, visitor) = open_session(&run).await;
    run.host.post(visitor_actor(&visitor), "hello", "msg_1", 1);
    let open = |token: String| {
        let base = run.base.clone();
        async move {
            client()
                .get(format!("{base}/v1/visitor/events"))
                .header("Origin", ORIGIN_OK)
                .bearer_auth(token)
                .send()
                .await
                .unwrap()
        }
    };
    let mut held = Vec::new();
    for _ in 0..MAX_STREAMS_PER_VISITOR {
        let response = open(token.clone()).await;
        assert_eq!(response.status(), 200);
        held.push(response);
    }
    let over = open(token.clone()).await;
    assert_eq!(over.status(), 429);
    let body: serde_json::Value = over.json().await.unwrap();
    assert_eq!(body["limit"], "streams");
    // Another visitor is not held by this one's streams.
    let (other, _) = open_session(&run).await;
    assert_eq!(open(other).await.status(), 200);
}

#[tokio::test]
async fn a_preflight_is_answered_only_for_a_listed_page() {
    let run = door().await;
    let preflight = |origin: &'static str| {
        let base = run.base.clone();
        async move {
            client()
                .request(
                    reqwest::Method::OPTIONS,
                    format!("{base}/v1/visitor/messages"),
                )
                .header("Origin", origin)
                .header("Access-Control-Request-Method", "POST")
                .send()
                .await
                .unwrap()
        }
    };
    let ok = preflight(ORIGIN_OK).await;
    assert_eq!(ok.status(), 204);
    assert_eq!(
        ok.headers().get("access-control-allow-headers").unwrap(),
        "authorization, content-type"
    );
    assert_eq!(preflight("https://evil.example").await.status(), 404);
}

#[tokio::test]
async fn nothing_of_the_owner_door_is_here() {
    let run = door().await;
    for path in ["/v1/call", "/v1/files", "/v1/schema", "/"] {
        let response = client()
            .post(format!("{}{path}", run.base))
            .header("Origin", ORIGIN_OK)
            .json(&serde_json::json!({ "type": "ping" }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), 404, "{path}");
    }
    assert!(run.host.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_host_the_door_does_not_answer_to_is_refused() {
    let run = door().await;
    let response = client()
        .get(format!("{}/v1/widget.js", run.base))
        .header("Host", "rebound.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
}

#[tokio::test]
async fn the_widget_is_served_as_a_script() {
    let run = door().await;
    let response = client()
        .get(format!("{}/v1/widget.js", run.base))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert!(response
        .headers()
        .get("content-type")
        .unwrap()
        .to_str()
        .unwrap()
        .starts_with("text/javascript"));
    let body = response.text().await.unwrap();
    assert!(body.contains("/v1/visitor/session"));
    // The token never goes in a URL.
    assert!(!body.contains("?token="));
}

#[tokio::test]
async fn a_message_is_sent_as_the_visitor_and_nothing_else() {
    let run = door().await;
    let (token, visitor) = open_session(&run).await;
    let response = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "text": "  Do you have rye?  " }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 202);
    let calls = run.host.calls.lock().unwrap().clone();
    let [RequestPacket::PrincipalSendStream {
        name,
        message,
        send_as,
        attachments,
        override_model,
        ..
    }] = &calls[..]
    else {
        panic!("one send, got {calls:?}");
    };
    assert_eq!(name, "desk");
    assert_eq!(message, "Do you have rye?");
    let send_as = send_as.as_ref().unwrap();
    assert_eq!(send_as.actor, format!("visitor:local:{visitor}"));
    assert_eq!(send_as.name.as_deref(), Some("Maya"));
    // A page cannot name a file on the engine's disk or a model.
    assert!(attachments.is_empty());
    assert!(override_model.is_none());
}

#[tokio::test]
async fn a_message_needs_a_token_this_door_signed_for_a_listed_page() {
    let run = door().await;
    let (token, _) = open_session(&run).await;
    let send = |token: Option<String>, origin: &'static str| {
        let base = run.base.clone();
        async move {
            let mut request = client()
                .post(format!("{base}/v1/visitor/messages"))
                .header("Origin", origin)
                .json(&serde_json::json!({ "text": "hello" }));
            if let Some(token) = token {
                request = request.bearer_auth(token);
            }
            request.send().await.unwrap().status()
        }
    };
    assert_eq!(send(None, ORIGIN_OK).await, 401);
    assert_eq!(send(Some("made.up".into()), ORIGIN_OK).await, 401);
    assert_eq!(send(Some(token.clone()), "https://evil.example").await, 401);
    assert!(run.host.calls.lock().unwrap().is_empty());
    assert_eq!(send(Some(token), ORIGIN_OK).await, 202);
}

#[tokio::test]
async fn an_empty_or_overlong_message_is_refused_before_the_engine() {
    let run = door().await;
    let (token, _) = open_session(&run).await;
    let send = |text: String| {
        let base = run.base.clone();
        let token = token.clone();
        async move {
            client()
                .post(format!("{base}/v1/visitor/messages"))
                .header("Origin", ORIGIN_OK)
                .bearer_auth(token)
                .json(&serde_json::json!({ "text": text }))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(send("   ".into()).await, 400);
    assert_eq!(send("x".repeat(MESSAGE_MAX_CHARS + 1)).await, 413);
    assert!(run.host.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_refused_send_is_told_without_the_engines_reason() {
    let run = door().await;
    let (token, _) = open_session(&run).await;
    *run.host.refuse_send.lock().unwrap() = Some("[forbidden] secret detail".into());
    let response = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "text": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 409);
    assert!(!response.text().await.unwrap().contains("secret detail"));
}

/// A message written while the peko is answering waits in the
/// conversation: the page is told it was taken, not that it failed.
#[tokio::test]
async fn a_message_queued_behind_a_turn_is_accepted() {
    let run = door().await;
    let (token, _) = open_session(&run).await;
    *run.host.refuse_send.lock().unwrap() =
        Some("[queued] peko 'desk' is busy — message queued for session s1".into());
    let response = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "text": "and one more thing" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 202);
}

/// D5: a reached limit answers 429, says which, and reaches no model.
#[tokio::test]
async fn a_reached_limit_stops_new_visitors_and_messages() {
    let run = door().await;
    let (token, _) = open_session(&run).await;

    *run.host.new_visitor_limit.lock().unwrap() = Some(Limit::NewVisitors);
    let response = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", ORIGIN_OK)
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 429);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["limit"], "new_visitors");

    // Someone already talking is not a new visitor.
    let back = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(back.status(), 200);

    *run.host.spend_limit.lock().unwrap() = Some(Limit::Budget);
    let response = client()
        .post(format!("{}/v1/visitor/messages", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .json(&serde_json::json!({ "text": "hello" }))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 429);
    let body: serde_json::Value = response.json().await.unwrap();
    assert_eq!(body["limit"], "budget");
    assert!(run.host.calls.lock().unwrap().is_empty());
}

/// D5: the door's own rate counts an address across pekos.
#[tokio::test]
async fn an_address_is_held_to_the_doors_own_rate() {
    let run = door_with(2, 1).await;
    let (token, _) = open_session(&run).await;
    let _ = open_session(&run).await;
    let third = client()
        .post(format!("{}/v1/visitor/session", run.base))
        .header("Origin", ORIGIN_OK)
        .json(&serde_json::json!({ "peko": "desk" }))
        .send()
        .await
        .unwrap();
    assert_eq!(third.status(), 429);
    let body: serde_json::Value = third.json().await.unwrap();
    assert_eq!(body["limit"], "rate");

    let send = || {
        let base = run.base.clone();
        let token = token.clone();
        async move {
            client()
                .post(format!("{base}/v1/visitor/messages"))
                .header("Origin", ORIGIN_OK)
                .bearer_auth(token)
                .json(&serde_json::json!({ "text": "hello" }))
                .send()
                .await
                .unwrap()
                .status()
        }
    };
    assert_eq!(send().await, 202);
    assert_eq!(send().await, 429);
}

#[tokio::test]
async fn history_shows_posts_without_addresses_or_paths() {
    let run = door().await;
    let (token, visitor) = open_session(&run).await;
    // Before the first message there is no conversation: an empty one.
    let empty: serde_json::Value = client()
        .get(format!("{}/v1/visitor/history", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(empty["messages"], serde_json::json!([]));

    run.host
        .post(visitor_actor(&visitor), "Do you have rye?", "msg_1", 1);
    let mut reply = PrincipalLogMessage::new(
        ActorRef::Principal(peko_subject::Route::local("p_desk")),
        "Yes, every Thursday.",
        None,
    );
    reply.id = "chan_2".into();
    reply.msg_id = Some("msg_2".into());
    reply.sender_name = Some("Bakery Desk".into());
    reply.attachments = vec![peko_protocol::channel::Attachment {
        name: "menu.pdf".into(),
        path: "/data/pekos/desk/attachments/menu.pdf".into(),
        mime: "application/pdf".into(),
        size: 1200,
        sha256: None,
    }];
    run.host.log.lock().unwrap().push(reply);

    let response = client()
        .get(format!("{}/v1/visitor/history?limit=10", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let text = response.text().await.unwrap();
    assert!(!text.contains("/data/pekos"), "{text}");
    assert!(!text.contains("visitor:local"), "{text}");
    assert!(!text.contains("p_desk"), "{text}");
    let body: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["messages"][0]["from"], "you");
    assert_eq!(body["messages"][0]["id"], "msg_1");
    assert_eq!(body["messages"][1]["from"], "peko");
    assert_eq!(body["messages"][1]["name"], "Bakery Desk");
    assert_eq!(body["messages"][1]["files"][0]["name"], "menu.pdf");
}

/// D4: a visitor who comes back gets what was posted after the last
/// post their page has, then what is posted live, and who is answering.
#[tokio::test]
async fn events_resume_after_the_last_post_the_page_has() {
    let run = door().await;
    let (token, visitor) = open_session(&run).await;
    run.host
        .post(visitor_actor(&visitor), "Do you have rye?", "msg_1", 1);
    run.host.post(
        ActorRef::Principal(peko_subject::Route::local("p_desk")),
        "Yes, every Thursday.",
        "msg_2",
        2,
    );
    *run.host.phase.lock().unwrap() = Some("thinking".into());

    let mut response = client()
        .get(format!("{}/v1/visitor/events?after=msg_1", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 200);
    assert_eq!(
        response.headers().get("content-type").unwrap(),
        "text/event-stream"
    );
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !(seen.contains("msg_live") && seen.contains("activity")) {
        let chunk = tokio::time::timeout_at(deadline, response.chunk())
            .await
            .expect("events in time")
            .unwrap()
            .expect("the stream stays open");
        seen.push_str(&String::from_utf8_lossy(&chunk));
    }
    assert!(!seen.contains("msg_1"), "{seen}");
    assert!(seen.contains("event: post"), "{seen}");
    assert!(seen.find("msg_2").unwrap() < seen.find("msg_live").unwrap());
    assert!(seen.contains(r#"{"phase":"thinking"}"#), "{seen}");
}

/// A turn that fails posts nothing, so the page is told it failed: whether
/// the peko will try again by itself, and nothing about why.
#[tokio::test]
async fn a_failed_turn_is_told_to_the_page_without_its_reason() {
    let run = door().await;
    let (token, visitor) = open_session(&run).await;
    run.host
        .post(visitor_actor(&visitor), "Do you have rye?", "msg_1", 1);
    *run.host.no_reply.lock().unwrap() = true;
    *run.host.phase.lock().unwrap() = Some("thinking".into());
    let mut response = client()
        .get(format!("{}/v1/visitor/events", run.base))
        .header("Origin", ORIGIN_OK)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let mut seen = String::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    let mut failed = false;
    while !seen.contains("event: failed") {
        let chunk = tokio::time::timeout_at(deadline, response.chunk())
            .await
            .expect("a failed event in time")
            .unwrap()
            .expect("the stream stays open");
        seen.push_str(&String::from_utf8_lossy(&chunk));
        if !failed && seen.contains(r#"{"phase":"thinking"}"#) {
            // The turn ends by failing.
            failed = true;
            *run.host.failure.lock().unwrap() = Some(crate::ipc::packet::RunFailureInfo {
                at: "2026-12-07T10:00:00Z".into(),
                kind: "provider_unreachable".into(),
                message: "upstream sk-secret refused".into(),
                next_attempt_at: Some("2026-12-07T10:05:00Z".into()),
            });
            *run.host.phase.lock().unwrap() = None;
        }
    }
    assert!(seen.contains(r#"{"retrying":true}"#), "{seen}");
    assert!(
        !seen.contains("sk-secret") && !seen.contains("provider_unreachable"),
        "{seen}"
    );
}
