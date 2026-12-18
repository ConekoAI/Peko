//! ADR-150 D3–D5 end to end, three runtimes in process: posts prove
//! their author, any member's computer passes them on, and copies bring
//! each other up to date. Uses the rig of the tests around it.

use super::*;
use crate::tunnel::tunnel_channel_port::group_sync::{
    sign_post_proof, Forwarded, GroupHeadsStatement, GroupPostsStatement, GROUP_HEADS_VERSION,
    GROUP_POSTS_VERSION,
};
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};
use peko_channel::{ChannelEvent, ChannelId, ChannelPort};
use peko_protocol::channel::PostFrom;

/// The computer `message` is addressed to, if it names one.
fn addressed_to(message: &TunnelMessage) -> Option<String> {
    serde_json::to_value(message)
        .ok()?
        .get("recipientRuntimeId")?
        .as_str()
        .map(str::to_string)
}

/// Deliver what each of `runtimes` sent to whichever of them it is
/// addressed to, until all are quiet. A frame for a computer that is not
/// among them is dropped, as PekoHub drops one for a computer that is
/// off. What was not for a computer (PekoHub's own) is returned.
pub(super) async fn route_among(runtimes: &mut [&mut DmRuntime]) -> Vec<TunnelMessage> {
    let mut for_hub = Vec::new();
    for _ in 0..200 {
        let mut sent = Vec::new();
        for rt in runtimes.iter_mut() {
            sent.extend(rt.sent());
        }
        if sent.is_empty() {
            return for_hub;
        }
        for message in sent {
            let Some(to) = addressed_to(&message) else {
                for_hub.push(message);
                continue;
            };
            if let Some(rt) = runtimes.iter().find(|rt| rt.app.runtime_did() == to) {
                rt.receive(message).await;
            }
        }
    }
    panic!("the runtimes never went quiet");
}

/// Route until `done` holds, giving background tasks time to run.
pub(super) async fn route_until<F, Fut>(
    runtimes: &mut [&mut DmRuntime],
    mut done: F,
) -> Vec<TunnelMessage>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let mut for_hub = Vec::new();
    for _ in 0..300 {
        for_hub.extend(route_among(runtimes).await);
        if done().await {
            return for_hub;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    panic!("routing never settled");
}

/// Three people, each on their own computer, in one group that the
/// person on `a` owns (so `a` is its home).
struct Trio {
    a: DmRuntime,
    b: DmRuntime,
    c: DmRuntime,
    account_a: String,
    channel: ChannelId,
}

/// `c_holds_a`: whether C holds A's device list (ADR-111).
async fn trio(c_holds_b: bool) -> Trio {
    let account_a = uuid::Uuid::new_v4().to_string();
    let account_b = uuid::Uuid::new_v4().to_string();
    let account_c = uuid::Uuid::new_v4().to_string();
    let mut a = person_runtime(&account_a).await;
    let mut b = person_runtime(&account_b).await;
    let mut c = person_runtime(&account_c).await;
    holds_device_list(&a, &account_a, &[&a]);
    holds_device_list(&a, &account_b, &[&b]);
    holds_device_list(&a, &account_c, &[&c]);
    holds_device_list(&b, &account_a, &[&a]);
    holds_device_list(&b, &account_c, &[&c]);
    holds_device_list(&c, &account_a, &[&a]);
    if c_holds_b {
        holds_device_list(&c, &account_b, &[&b]);
    }
    let channel = person_group_joined_on(&mut a, &mut b, &account_b).await;
    join(&mut a, &mut c, &channel, &account_c).await;
    // The chain with C on it reaches B (roster frames are not queued).
    a.app.tunnel_channel_port().push_roster(&channel, &[]).await;
    relay(&mut a, &mut b).await;
    for (rt, other, account) in [(&b, &c, &account_c), (&c, &b, &account_b)] {
        assert!(
            rt.app
                .tunnel_channel_port()
                .local()
                .is_remote_member(
                    &channel,
                    &other.app.runtime_did(),
                    &format!("user:hub:{account}")
                )
                .await
                .unwrap(),
            "every member's computer knows every other member's"
        );
    }
    // What the setup left unsent is not this test's.
    a.sent();
    b.sent();
    c.sent();
    c.app.tunnel_channel_port().forget_list_asks();
    Trio {
        a,
        b,
        c,
        account_a,
        channel,
    }
}

/// The person `account` on `joiner` accepts `owner`'s invitation.
pub(super) async fn join(
    owner: &mut DmRuntime,
    joiner: &mut DmRuntime,
    channel: &ChannelId,
    account: &str,
) {
    let invited = invite_as_person(owner, channel, &format!("user:hub:{account}")).await;
    assert!(
        matches!(invited, ResponsePacket::ChannelInvited { .. }),
        "{invited:?}"
    );
    relay(owner, joiner).await;
    let answered = joiner
        .ipc(RequestPacket::ChannelInvitationAnswer {
            request_id: 3,
            channel: channel.as_str().into(),
            accept: true,
        })
        .await;
    assert!(
        matches!(answered, ResponsePacket::Done { success: true, .. }),
        "{answered:?}"
    );
    relay(owner, joiner).await;
}

/// `rt`'s copy of the post that reads `text`.
pub(super) async fn held(rt: &DmRuntime, channel: &ChannelId, text: &str) -> Option<ChannelEvent> {
    held_on(&rt.app.tunnel_channel_port(), channel, text).await
}

/// The post that reads `text`, in the copy behind `port`.
pub(super) async fn held_on(
    port: &Arc<crate::tunnel::TunnelChannelPort>,
    channel: &ChannelId,
    text: &str,
) -> Option<ChannelEvent> {
    port.peek(channel, &peko_channel::Checkpoint::zero())
        .await
        .unwrap()
        .into_iter()
        .find(|ev| matches!(ev, ChannelEvent::Posted { text: t, .. } if t == text))
}

/// How many lines `rt`'s copy holds under `msg_id`.
async fn lines_of(rt: &DmRuntime, channel: &ChannelId, msg_id: &str) -> usize {
    rt.app
        .tunnel_channel_port()
        .peek(channel, &peko_channel::Checkpoint::zero())
        .await
        .unwrap()
        .iter()
        .filter(|ev| matches!(ev, ChannelEvent::Posted { msg_id: Some(id), .. } if id == msg_id))
        .count()
}

fn id_of(post: &ChannelEvent) -> String {
    match post {
        ChannelEvent::Posted {
            msg_id: Some(id), ..
        } => id.clone(),
        other => panic!("not a post with an id: {other:?}"),
    }
}

/// The order `rt`'s copy shows its posts in (ADR-150 D4), by `msg_id`.
async fn order_on(rt: &DmRuntime, channel: &ChannelId) -> Vec<String> {
    let (page, _) = rt
        .app
        .tunnel_channel_port()
        .local()
        .history_page(channel, None, None, 100)
        .await
        .unwrap();
    page.iter().map(id_of).collect()
}

/// A `tunnel_group_posts` frame `from` signs, handing `posts` to `to`.
pub(super) fn posts_frame(
    from: &DmRuntime,
    to: &DmRuntime,
    channel: &ChannelId,
    posts: Vec<ChannelEvent>,
) -> TunnelMessage {
    let statement = GroupPostsStatement {
        v: GROUP_POSTS_VERSION.into(),
        runtime_id: from.app.runtime_did(),
        recipient_runtime_id: to.app.runtime_did(),
        channel_id: channel.as_str().into(),
        posts,
        more: false,
        iat: chrono::Utc::now().timestamp(),
    };
    TunnelMessage::TunnelGroupPosts {
        request_id: format!("gposts_{}", uuid::Uuid::new_v4().simple()),
        source_runtime_id: from.app.runtime_did(),
        recipient_runtime_id: to.app.runtime_did(),
        statement: jws_sign(
            &from.app.runtime_signing_key,
            &serde_json::to_vec(&statement).unwrap(),
        ),
    }
}

/// A `tunnel_group_heads` frame `from` signs: it holds nothing of
/// `channel` and asks for `to`'s heads.
pub(super) fn heads_frame(from: &DmRuntime, to: &DmRuntime, channel: &str) -> TunnelMessage {
    let statement = GroupHeadsStatement {
        v: GROUP_HEADS_VERSION.into(),
        runtime_id: from.app.runtime_did(),
        recipient_runtime_id: to.app.runtime_did(),
        channel_id: channel.into(),
        heads: Vec::new(),
        want: true,
        roster: None,
        iat: chrono::Utc::now().timestamp(),
    };
    TunnelMessage::TunnelGroupHeads {
        request_id: format!("heads_{}", uuid::Uuid::new_v4().simple()),
        source_runtime_id: from.app.runtime_did(),
        recipient_runtime_id: to.app.runtime_did(),
        statement: jws_sign(
            &from.app.runtime_signing_key,
            &serde_json::to_vec(&statement).unwrap(),
        ),
    }
}

/// `post` changed by `edit`, then signed again by `key` as `author`
/// (`None`: the old proof stays, now over other bytes).
fn forged(
    post: &ChannelEvent,
    edit: impl FnOnce(&mut String, &mut Option<String>, &mut PostFrom, &mut String),
    resign: Option<(&ed25519_dalek::SigningKey, &str)>,
) -> ChannelEvent {
    let mut out = post.clone();
    if let ChannelEvent::Posted {
        text,
        msg_id,
        from: Some(from),
        author,
        ..
    } = &mut out
    {
        edit(text, msg_id, from, author);
    }
    if let Some((key, name)) = resign {
        let signature = sign_post_proof(key, &out, name);
        if let ChannelEvent::Posted { proof, .. } = &mut out {
            *proof = signature;
        }
    }
    out
}

/// The refusals `rt` logged at Security severity.
pub(super) async fn security_refusals(rt: &DmRuntime) -> usize {
    rt.app
        .observability()
        .get_audit_log(1000)
        .await
        .iter()
        .filter(|e| {
            e.event_type == "group.forwarded_post_refused"
                && e.severity == peko_observability::AuditSeverity::Security
        })
        .count()
}

/// ADR-150 D3–D5: A posts while C cannot be reached. Later B and C meet
/// without A: C gets A's post from B, with A's proof, in the order A and
/// B hold it. When A's own copy of it finally arrives, C keeps one line
/// and is told of it once.
#[tokio::test]
async fn a_member_carries_a_post_to_one_who_missed_it() {
    let Trio {
        mut a,
        mut b,
        mut c,
        channel,
        ..
    } = trio(true).await;
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    let mut c_hears = c_port.subscribe_events(&channel).await;

    // C is off: what is addressed to it goes nowhere.
    post_as_person(&a, &channel, "while c was away").await;
    route_among(&mut [&mut a, &mut b]).await;
    post_as_person(&b, &channel, "b answers").await;
    route_among(&mut [&mut a, &mut b]).await;
    assert!(held(&c, &channel, "while c was away").await.is_none());
    let on_b = held(&b, &channel, "while c was away").await.unwrap();
    assert_eq!(
        on_b.post_from(),
        Some(&PostFrom {
            device: a.app.runtime_did(),
            n: 1
        }),
        "the post says where it was written, and B keeps that"
    );
    assert!(on_b.proof().is_some(), "B keeps A's proof with A's post");

    // B and C meet; A is off.
    b_port
        .group_catch_up(&channel, Some(&c.app.runtime_did()), true)
        .await;
    route_until(&mut [&mut b, &mut c], || async {
        held_on(&c_port, &channel, "while c was away")
            .await
            .is_some()
            && held_on(&c_port, &channel, "b answers").await.is_some()
    })
    .await;
    let on_c = held(&c, &channel, "while c was away").await.unwrap();
    assert_eq!(on_c.post_from(), on_b.post_from());
    assert_eq!(
        on_c.proof(),
        on_b.proof(),
        "the proof travels with the post"
    );
    let order = order_on(&a, &channel).await;
    assert_eq!(order.len(), 2);
    assert_eq!(order_on(&b, &channel).await, order);
    assert_eq!(
        order_on(&c, &channel).await,
        order,
        "one order on every copy"
    );

    // A is back and sends its own copy at last: nothing new on C.
    a_port.on_peer_runtime_online(&c.app.runtime_did()).await;
    b_port.on_peer_runtime_online(&c.app.runtime_did()).await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        a_port.undelivered_posts(&channel).await.is_empty()
            && b_port.undelivered_posts(&channel).await.is_empty()
    })
    .await;
    assert_eq!(lines_of(&c, &channel, &id_of(&on_c)).await, 1);
    let mut told = 0;
    while let Ok(event) = c_hears.try_recv() {
        if matches!(&event, ChannelEvent::Posted { text, .. } if text == "while c was away") {
            told += 1;
        }
    }
    assert_eq!(
        told, 1,
        "C is told of the post once, so nothing wakes twice"
    );
}

/// ADR-150 D3: every way a forwarded post can be forged is refused, and
/// nothing forged is stored. The same post handed over twice is stored
/// once.
#[tokio::test]
async fn a_forged_forward_is_refused() {
    let Trio {
        mut a,
        mut b,
        c,
        account_a,
        channel,
        ..
    } = trio(true).await;
    post_as_person(&a, &channel, "genuine").await;
    route_among(&mut [&mut a, &mut b]).await;
    let genuine = held(&b, &channel, "genuine").await.unwrap();
    let genuine_id = id_of(&genuine);
    let a_name = format!("user:hub:{account_a}");
    let nothing_stored =
        || async { texts(&c, &channel).await.is_empty() && security_refusals(&c).await > 0 };

    // What the one function that decides says of each, and why.
    let c_port = c.app.tunnel_channel_port();
    let forwarder = b.app.runtime_did();
    let verdict = |post: ChannelEvent, from: String| {
        let (port, channel) = (Arc::clone(&c_port), channel.clone());
        async move { port.accept_forwarded_post(&channel, &from, &post).await }
    };

    // A bad signature: the text was changed on the way.
    let changed = forged(&genuine, |text, _, _, _| *text = "changed".into(), None);
    assert!(matches!(
        verdict(changed.clone(), forwarder.clone()).await,
        Forwarded::Forged(_)
    ));
    c.receive(posts_frame(&b, &c, &channel, vec![changed]))
        .await;
    assert!(nothing_stored().await, "a changed post does not verify");
    assert_eq!(security_refusals(&c).await, 1);

    // Signed, but by a computer that is not on its author's device list.
    let b_did = b.app.runtime_did();
    let elsewhere = forged(
        &genuine,
        |_, _, from, _| from.device = b_did.clone(),
        Some((&b.app.runtime_signing_key, &a_name)),
    );
    match verdict(elsewhere.clone(), forwarder.clone()).await {
        Forwarded::Refused(why) => assert!(why.contains("device list"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    c.receive(posts_frame(&b, &c, &channel, vec![elsewhere]))
        .await;
    assert!(texts(&c, &channel).await.is_empty(), "not A's computer");

    // Signed by its author's computer, but the author is not a member.
    let stranger = person_runtime(&uuid::Uuid::new_v4().to_string()).await;
    let stranger_account = uuid::Uuid::new_v4().to_string();
    holds_device_list(&c, &stranger_account, &[&stranger]);
    let stranger_name = format!("user:hub:{stranger_account}");
    let stranger_did = stranger.app.runtime_did();
    let outsider = forged(
        &genuine,
        |_, _, from, author| {
            from.device = stranger_did.clone();
            *author = stranger_name.clone();
        },
        Some((&stranger.app.runtime_signing_key, &stranger_name)),
    );
    match verdict(outsider.clone(), forwarder.clone()).await {
        Forwarded::Refused(why) => assert!(why.contains("not a member of the group"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    c.receive(posts_frame(&b, &c, &channel, vec![outsider]))
        .await;
    assert!(texts(&c, &channel).await.is_empty(), "not a member's post");

    // The genuine post, from a computer that is no member's.
    match verdict(genuine.clone(), stranger.app.runtime_did()).await {
        Forwarded::Refused(why) => assert!(why.contains("not a member's"), "{why}"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    c.receive(posts_frame(&stranger, &c, &channel, vec![genuine.clone()]))
        .await;
    assert!(texts(&c, &channel).await.is_empty(), "not from a member");

    // The genuine post from a member's computer is taken, once.
    assert!(matches!(
        verdict(genuine.clone(), forwarder.clone()).await,
        Forwarded::Accept(_)
    ));
    c.receive(posts_frame(&b, &c, &channel, vec![genuine.clone()]))
        .await;
    assert_eq!(texts(&c, &channel).await, ["genuine"]);
    assert!(matches!(
        verdict(genuine.clone(), forwarder.clone()).await,
        Forwarded::Held
    ));
    c.receive(posts_frame(&b, &c, &channel, vec![genuine.clone()]))
        .await;
    assert_eq!(lines_of(&c, &channel, &genuine_id).await, 1);
    let before = security_refusals(&c).await;

    // A's computer signs a second, different post under the same count…
    let same_count = forged(
        &genuine,
        |text, msg_id, _, _| {
            *text = "another under the same count".into();
            *msg_id = Some("msg_another".into());
        },
        Some((&a.app.runtime_signing_key, &a_name)),
    );
    assert!(matches!(
        verdict(same_count.clone(), forwarder.clone()).await,
        Forwarded::Forged(_)
    ));
    c.receive(posts_frame(&b, &c, &channel, vec![same_count]))
        .await;
    // …and one under the same id with a new count.
    let same_id = forged(
        &genuine,
        |text, _, from, _| {
            *text = "another under the same id".into();
            from.n = 99;
        },
        Some((&a.app.runtime_signing_key, &a_name)),
    );
    assert!(matches!(
        verdict(same_id.clone(), forwarder.clone()).await,
        Forwarded::Forged(_)
    ));
    c.receive(posts_frame(&b, &c, &channel, vec![same_id]))
        .await;
    assert_eq!(
        texts(&c, &channel).await,
        ["genuine"],
        "neither replaces it"
    );
    assert_eq!(
        security_refusals(&c).await,
        before + 2,
        "each contradiction is logged at Security severity"
    );
}

/// ADR-150 D3: a person's forwarded post is taken only once this
/// computer holds their device list. Until then it is not stored; the
/// list is asked for, and the post again when the list arrives.
#[tokio::test]
async fn a_forwarded_post_waits_for_its_authors_device_list() {
    let Trio {
        mut a,
        mut b,
        mut c,
        channel,
        ..
    } = trio(false).await;
    let account_b = b
        .app
        .tunnel_channel_port()
        .local()
        .actor_info(&ActorRef::User("local".into()))
        .await
        .hub_id
        .unwrap();
    post_as_person(&b, &channel, "from b").await;
    route_among(&mut [&mut a, &mut b]).await;
    let c_port = c.app.tunnel_channel_port();

    a.app
        .tunnel_channel_port()
        .group_catch_up(&channel, Some(&c.app.runtime_did()), true)
        .await;
    let for_hub = route_among(&mut [&mut a, &mut c]).await;
    assert!(
        held(&c, &channel, "from b").await.is_none(),
        "no first-contact allowance for a forwarded post"
    );
    let person = format!("user:hub:{account_b}");
    let on_a = held(&a, &channel, "from b").await.unwrap();
    assert!(matches!(
        c_port
            .accept_forwarded_post(&channel, &a.app.runtime_did(), &on_a)
            .await,
        Forwarded::Later { account } if account == person
    ));
    assert!(
        for_hub.iter().any(|m| matches!(
            m,
            TunnelMessage::DeviceListRequest { account, .. } if account == &person
        )),
        "the author's list is asked for: {for_hub:?}"
    );

    // PekoHub answers with B's list: C asks A for the post again.
    let handle = c.app.tunnel_handle_slot().read().await.clone().unwrap();
    c.dispatcher
        .dispatch(
            TunnelMessage::DeviceList {
                request_id: None,
                account: person.clone(),
                from: 0,
                links: device_chain(&[&b], &account_b),
            },
            handle,
        )
        .await
        .unwrap();
    route_until(&mut [&mut a, &mut c], || async {
        held_on(&c_port, &channel, "from b").await.is_some()
    })
    .await;
}

/// ADR-150 D3: a peko's forwarded post verifies against the key this
/// copy's roster holds for it; a post signed with any other key is
/// refused, whoever hands it over.
#[tokio::test]
async fn a_pekos_forwarded_post_is_checked_against_the_rosters_key() {
    use crate::tunnel::hub_directory::FakeAgentDirectory;

    let account_a = uuid::Uuid::new_v4().to_string();
    let account_c = uuid::Uuid::new_v4().to_string();
    let directory = Arc::new(FakeAgentDirectory::new());
    let mut a = DmRuntime::new(Arc::clone(&directory)).await;
    a.app
        .tunnel_channel_port()
        .local()
        .link_local_user(&a.app.runtime_did(), &account_a)
        .await
        .unwrap();
    let mut b = DmRuntime::new(Arc::clone(&directory)).await;
    let (ada, ada_hub) = hub_peko(&b, &directory, "ada", peko_auth::Exposure::Public).await;
    let ada_did = ada.config.read().await.did.as_ref().unwrap().0.clone();
    let mut c = person_runtime(&account_c).await;
    holds_device_list(&a, &account_a, &[&a]);
    holds_device_list(&b, &account_a, &[&a]);
    holds_device_list(&c, &account_a, &[&a]);
    holds_device_list(&a, &account_c, &[&c]);

    let channel = create_as_person(&a, "repo").await;
    let invited = invite_as_person(&a, &channel, &format!("peko:hub:{ada_hub}")).await;
    assert!(
        matches!(invited, ResponsePacket::ChannelInvited { .. }),
        "{invited:?}"
    );
    relay(&mut a, &mut b).await;
    join(&mut a, &mut c, &channel, &account_c).await;
    a.app.tunnel_channel_port().push_roster(&channel, &[]).await;
    relay(&mut a, &mut b).await;
    let c_port = c.app.tunnel_channel_port();
    assert!(
        c_port
            .local()
            .is_remote_member(&channel, &b.app.runtime_did(), &ada_did)
            .await
            .unwrap(),
        "C's roster routes ada by her key"
    );
    a.sent();
    b.sent();
    c.sent();

    // ada posts while C is off; A holds it and hands it to C.
    b.app
        .tunnel_channel_port()
        .post(
            &channel,
            &ActorRef::from(&ada.id),
            peko_channel::PostMsg::root("ada here"),
        )
        .await
        .unwrap();
    route_among(&mut [&mut a, &mut b]).await;
    let on_a = held(&a, &channel, "ada here").await.unwrap();
    assert!(on_a.proof().is_some(), "a peko's post carries its proof");

    // Signed by another key, under ada's name, with either key named as
    // the author's: refused.
    let mallory = ed25519_dalek::SigningKey::from_bytes(&[9u8; 32]);
    let mallory_did = crate::tunnel::verifying_key_to_did_key(&mallory.verifying_key());
    for name in [ada_did.as_str(), mallory_did.as_str()] {
        let substituted = forged(
            &on_a,
            |text, msg_id, _, _| {
                *text = "not ada".into();
                *msg_id = Some("msg_not_ada".into());
            },
            Some((&mallory, name)),
        );
        c.receive(posts_frame(&a, &c, &channel, vec![substituted]))
            .await;
        assert!(texts(&c, &channel).await.is_empty(), "signed as {name}");
    }

    a.app
        .tunnel_channel_port()
        .group_catch_up(&channel, Some(&c.app.runtime_did()), true)
        .await;
    route_until(&mut [&mut a, &mut c], || async {
        held_on(&c_port, &channel, "ada here").await.is_some()
    })
    .await;
    assert_eq!(
        held(&c, &channel, "ada here").await.unwrap().proof(),
        on_a.proof()
    );
}

/// ADR-150 D4, D5: a copy that holds a computer's first and third post
/// knows it lacks the second, asks another member's copy, and gets it.
#[tokio::test]
async fn a_copy_asks_for_the_post_it_knows_it_lacks() {
    let Trio {
        mut a,
        mut b,
        mut c,
        channel,
        ..
    } = trio(true).await;
    let c_port = c.app.tunnel_channel_port();
    post_as_person(&a, &channel, "one").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    post_as_person(&a, &channel, "two").await;
    route_among(&mut [&mut a, &mut b]).await;
    post_as_person(&a, &channel, "three").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert_eq!(texts(&c, &channel).await, ["one", "three"]);
    let heads = c_port.local().group_heads(&channel).await.unwrap();
    assert_eq!(heads.len(), 1);
    assert_eq!(heads[0].device, a.app.runtime_did());
    assert_eq!(heads[0].gaps(), [(2, 2)], "C knows what it lacks");

    // C opens the group: it tells B its heads, and B sends the second.
    c_port
        .group_catch_up(&channel, Some(&b.app.runtime_did()), true)
        .await;
    route_until(&mut [&mut b, &mut c], || async {
        held_on(&c_port, &channel, "two").await.is_some()
    })
    .await;
    let heads = c_port.local().group_heads(&channel).await.unwrap();
    assert_eq!((heads[0].upto, heads[0].gaps().len()), (3, 0));
    assert_eq!(order_on(&c, &channel).await, order_on(&a, &channel).await);
}

/// ADR-150 D5: with the owner's computer off, another member's computer
/// serves the group's history, and what it serves is checked post by
/// post: no computer is believed without proofs.
#[tokio::test]
async fn history_comes_from_a_member_when_the_owners_computer_is_off() {
    let Trio {
        mut a,
        mut b,
        mut c,
        channel,
        ..
    } = trio(true).await;
    post_as_person(&a, &channel, "one").await;
    route_among(&mut [&mut a, &mut b]).await;
    post_as_person(&a, &channel, "two").await;
    route_among(&mut [&mut a, &mut b]).await;
    // A (the owner's) is off: C asks it, hears nothing, and asks B.
    let c_port = c.app.tunnel_channel_port();
    c_port.set_history_wait(std::time::Duration::from_millis(300));
    let syncing = {
        let (port, channel) = (Arc::clone(&c_port), channel.clone());
        tokio::spawn(async move { port.sync_history(&channel).await })
    };
    route_until(&mut [&mut b, &mut c], || async { syncing.is_finished() }).await;
    assert_eq!(syncing.await.unwrap().unwrap(), 2);
    assert_eq!(texts(&c, &channel).await, ["one", "two"]);
    assert!(held(&c, &channel, "one").await.unwrap().proof().is_some());
}

/// ADR-150 D5: a computer that is no member's learns nothing: its heads
/// get an empty answer, for a group that exists and for one that does
/// not alike, and its history request an empty page.
#[tokio::test]
async fn a_computer_outside_the_group_gets_nothing() {
    let Trio {
        mut a,
        mut b,
        channel,
        ..
    } = trio(true).await;
    post_as_person(&a, &channel, "members only").await;
    route_among(&mut [&mut a, &mut b]).await;
    let stranger = person_runtime(&uuid::Uuid::new_v4().to_string()).await;
    let b_key = crate::tunnel::did_key_to_verifying_key(&b.app.runtime_did()).unwrap();

    for asked in [channel.as_str(), "chan_nosuchgr"] {
        b.receive(heads_frame(&stranger, &b, asked)).await;
        let answers = b.sent();
        assert_eq!(answers.len(), 1, "one answer, no heads back: {answers:?}");
        let TunnelMessage::TunnelGroupPosts {
            recipient_runtime_id,
            statement,
            ..
        } = &answers[0]
        else {
            panic!("expected an empty page of posts, got {answers:?}");
        };
        assert_eq!(recipient_runtime_id, &stranger.app.runtime_did());
        let (_, bytes) = jws_verify(&b_key, statement).unwrap();
        let page: GroupPostsStatement = serde_json::from_slice(&bytes).unwrap();
        assert!(page.posts.is_empty() && !page.more, "{asked}");
    }

    // History, asked of a member that is not the home, as a member's
    // account but from a computer the roster does not route them at.
    let iat = chrono::Utc::now().timestamp();
    let probe = crate::tunnel::ChannelHistoryRequestPayload {
        proofs: false,
        v: crate::tunnel::CHANNEL_HISTORY_REQUEST_VERSION.into(),
        request_id: "probe".into(),
        source_runtime_id: stranger.app.runtime_did(),
        recipient_runtime_id: b.app.runtime_did(),
        source_principal_did: format!(
            "user:hub:{}",
            a.app
                .tunnel_channel_port()
                .actor_info(&ActorRef::User("local".into()))
                .await
                .hub_id
                .unwrap()
        ),
        channel_id: channel.as_str().into(),
        before: None,
        after: None,
        limit: 100,
        iat,
        exp: iat + 300,
    };
    let signature = crate::tunnel::sign_history(&stranger.app.runtime_signing_key, &probe);
    b.receive(TunnelMessage::TunnelChannelHistoryRequest {
        proofs: false,
        request_id: probe.request_id.clone(),
        source_runtime_id: probe.source_runtime_id.clone(),
        recipient_runtime_id: probe.recipient_runtime_id.clone(),
        source_principal_did: probe.source_principal_did.clone(),
        channel_id: probe.channel_id.clone(),
        before: None,
        after: None,
        limit: 100,
        signature,
    })
    .await;
    let answers = b.sent();
    assert!(
        answers.iter().any(|m| matches!(
            m,
            TunnelMessage::TunnelChannelHistory { request_id, events, .. }
                if request_id == "probe" && events.is_empty()
        )),
        "{answers:?}"
    );
}

/// Mixed versions: a post from a runtime that does not sign proofs (no
/// `from`, no `proof`) still arrives from its author's computer and is
/// taken as before. It is never passed on by another member.
#[tokio::test]
async fn a_post_without_a_proof_still_arrives_directly() {
    struct NoProofs(String);
    #[async_trait::async_trait]
    impl peko_channel::PostProver for NoProofs {
        fn device(&self) -> String {
            self.0.clone()
        }
        async fn prove(&self, _post: &ChannelEvent) -> Option<String> {
            None
        }
    }

    let Trio {
        mut a,
        mut b,
        mut c,
        channel,
        ..
    } = trio(true).await;
    let (a_port, c_port) = (a.app.tunnel_channel_port(), c.app.tunnel_channel_port());
    // A behaves as a runtime from before proofs.
    a_port
        .local()
        .set_post_prover(Arc::new(NoProofs(a.app.runtime_did())));
    post_as_person(&a, &channel, "from an older runtime").await;
    route_among(&mut [&mut a, &mut b]).await;
    let on_b = held(&b, &channel, "from an older runtime").await.unwrap();
    assert!(on_b.post_from().is_none() && on_b.proof().is_none());

    // B cannot pass it on: C lacks it after they meet.
    b.app
        .tunnel_channel_port()
        .group_catch_up(&channel, Some(&c.app.runtime_did()), true)
        .await;
    route_among(&mut [&mut b, &mut c]).await;
    assert!(held(&c, &channel, "from an older runtime").await.is_none());

    // It reaches C the old way, from A's outbox.
    a_port.on_peer_runtime_online(&c.app.runtime_did()).await;
    route_until(&mut [&mut a, &mut c], || async {
        held_on(&c_port, &channel, "from an older runtime")
            .await
            .is_some()
    })
    .await;
}

/// Mixed versions, the other way: a runtime that predates proofs
/// re-serializes the event it is sent and drops the envelope when the
/// bytes differ from what was signed. So a proven post's `from` and
/// `proof` ride beside the event, not in it: read without them, the
/// envelope still verifies and the post is taken.
#[tokio::test]
async fn a_runtime_that_predates_proofs_still_takes_a_new_post() {
    let Trio {
        mut a,
        b,
        mut c,
        channel,
        ..
    } = trio(true).await;
    post_as_person(&a, &channel, "from a newer runtime").await;
    let sent = a.sent();
    let to_c = sent
        .iter()
        .find(|m| {
            matches!(m, TunnelMessage::TunnelChannelEvent { .. })
                && addressed_to(m) == Some(c.app.runtime_did())
        })
        .expect("A sends the post to C");
    let TunnelMessage::TunnelChannelEvent {
        event,
        post_from,
        post_proof,
        ..
    } = to_c
    else {
        unreachable!()
    };
    assert!(
        event.post_from().is_none() && event.proof().is_none(),
        "the signed event is what an older runtime knows"
    );
    assert!(post_from.is_some() && post_proof.is_some());

    // As a runtime that does not know the two fields reads the frame.
    let mut frame = serde_json::to_value(to_c).unwrap();
    let fields = frame.as_object_mut().unwrap();
    assert!(fields.remove("postFrom").is_some() && fields.remove("postProof").is_some());
    c.receive(serde_json::from_value(frame).unwrap()).await;
    let on_c = held(&c, &channel, "from a newer runtime").await.unwrap();
    assert!(on_c.post_from().is_none() && on_c.proof().is_none());

    // B knows them and keeps the proof.
    for message in sent {
        if addressed_to(&message) == Some(b.app.runtime_did()) {
            b.receive(message).await;
        }
    }
    let on_b = held(&b, &channel, "from a newer runtime").await.unwrap();
    assert!(on_b.post_from().is_some() && on_b.proof().is_some());

    // C holds the post, though without its proof: when B offers it again
    // with one, C keeps its one line, and its heads say it is held, so it
    // is not offered at every catch-up.
    let c_port = c.app.tunnel_channel_port();
    c.receive(posts_frame(&b, &c, &channel, vec![on_b.clone()]))
        .await;
    assert_eq!(lines_of(&c, &channel, &id_of(&on_b)).await, 1);
    c_port
        .group_catch_up(&channel, Some(&b.app.runtime_did()), true)
        .await;
    let heads = c
        .sent()
        .into_iter()
        .find_map(|m| match m {
            TunnelMessage::TunnelGroupHeads { statement, .. } => Some(statement),
            _ => None,
        })
        .expect("C tells B its heads");
    let c_key = crate::tunnel::did_key_to_verifying_key(&c.app.runtime_did()).unwrap();
    let (_, bytes) = jws_verify(&c_key, &heads).unwrap();
    let told: GroupHeadsStatement = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(told.heads.len(), 1);
    assert_eq!(
        (told.heads[0].device.clone(), told.heads[0].upto),
        (a.app.runtime_did(), 1)
    );
}

/// Mixed versions: a history page carries proofs only for an asker that
/// says it knows them. A runtime that predates them asks without the
/// flag and gets posts it can verify, as before.
#[tokio::test]
async fn a_history_page_carries_proofs_only_when_asked() {
    let Trio {
        mut a,
        mut b,
        c,
        channel,
        ..
    } = trio(true).await;
    post_as_person(&a, &channel, "kept with its proof").await;
    route_among(&mut [&mut a, &mut b]).await;
    let asker = c
        .app
        .tunnel_channel_port()
        .actor_info(&ActorRef::User("local".into()))
        .await
        .hub_id
        .unwrap();

    for proofs in [false, true] {
        let iat = chrono::Utc::now().timestamp();
        let request = crate::tunnel::ChannelHistoryRequestPayload {
            v: crate::tunnel::CHANNEL_HISTORY_REQUEST_VERSION.into(),
            request_id: format!("page-{proofs}"),
            source_runtime_id: c.app.runtime_did(),
            recipient_runtime_id: a.app.runtime_did(),
            source_principal_did: format!("user:hub:{asker}"),
            channel_id: channel.as_str().into(),
            before: None,
            after: None,
            limit: 100,
            proofs,
            iat,
            exp: iat + 300,
        };
        let signature = crate::tunnel::sign_history(&c.app.runtime_signing_key, &request);
        if !proofs {
            assert!(
                !String::from_utf8(
                    jws_verify(
                        &crate::tunnel::did_key_to_verifying_key(&c.app.runtime_did()).unwrap(),
                        &signature
                    )
                    .unwrap()
                    .1
                )
                .unwrap()
                .contains("proofs"),
                "a request without the flag is signed as it was before"
            );
        }
        a.receive(TunnelMessage::TunnelChannelHistoryRequest {
            request_id: request.request_id.clone(),
            source_runtime_id: request.source_runtime_id.clone(),
            recipient_runtime_id: request.recipient_runtime_id.clone(),
            source_principal_did: request.source_principal_did.clone(),
            channel_id: request.channel_id.clone(),
            before: None,
            after: None,
            limit: 100,
            proofs,
            signature,
        })
        .await;
        let page = a
            .sent()
            .into_iter()
            .find_map(|m| match m {
                TunnelMessage::TunnelChannelHistory {
                    request_id, events, ..
                } if request_id == request.request_id => Some(events),
                _ => None,
            })
            .expect("the home answers a member");
        assert_eq!(page.len(), 1);
        assert_eq!(
            (page[0].post_from().is_some(), page[0].proof().is_some()),
            (proofs, proofs)
        );
    }
}
