//! ADR-150 D2, D6, D10 end to end, runtimes in process: a person's group
//! keeps its roster as a signed chain, any member's computer hands it
//! on, and whoever the chain allows admits people. Uses the rig of the
//! tests around it.

use super::group_sync::{
    held, held_on, join, posts_frame, route_among, route_until, security_refusals,
};
use super::*;
use crate::tunnel::roster_chain::{create_payload, sign_link, Rank, RosterMember, RosterOp};
use crate::tunnel::tunnel_channel_port::group_roster::{
    GroupRosterStatement, GROUP_ROSTER_VERSION,
};
use crate::tunnel::tunnel_channel_port::group_sync::{sign_post_proof, Forwarded};
use crate::tunnel::tunnel_channel_signature::jws_sign;
use peko_channel::{ChannelEvent, ChannelId, ChannelPort};
use peko_protocol::channel::{PostFrom, RosterLink};

fn person_of(account: &str) -> String {
    format!("user:hub:{account}")
}

/// People, each on their own computer, who all hold each other's device
/// lists and their own.
pub(super) async fn people(n: usize) -> (Vec<DmRuntime>, Vec<String>) {
    let accounts: Vec<String> = (0..n).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let mut runtimes = Vec::new();
    for account in &accounts {
        runtimes.push(person_runtime(account).await);
    }
    for holder in &runtimes {
        for (account, computer) in accounts.iter().zip(&runtimes) {
            holds_device_list(holder, account, &[computer]);
        }
    }
    (runtimes, accounts)
}

/// Three people in one chain-backed group that the person on `a` owns.
struct Trio {
    a: DmRuntime,
    b: DmRuntime,
    c: DmRuntime,
    accounts: Vec<String>,
    channel: ChannelId,
}

async fn trio() -> Trio {
    let (mut runtimes, accounts) = people(3).await;
    let mut c = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let channel = create_as_person(&a, "book club").await;
    assert!(
        a.app.tunnel_channel_port().roster(&channel).await.is_some(),
        "a person's group starts its roster chain"
    );
    join(&mut a, &mut b, &channel, &accounts[1]).await;
    join(&mut a, &mut c, &channel, &accounts[2]).await;
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    Trio {
        a,
        b,
        c,
        accounts,
        channel,
    }
}

/// Route until every one of `runtimes` holds the same roster chain.
pub(super) async fn settle(runtimes: &mut [&mut DmRuntime], channel: &ChannelId) {
    for rt in runtimes.iter() {
        rt.app
            .tunnel_channel_port()
            .group_catch_up(channel, None, true)
            .await;
    }
    let ports: Vec<_> = runtimes
        .iter()
        .map(|rt| rt.app.tunnel_channel_port())
        .collect();
    route_until(runtimes, || {
        let ports = ports.clone();
        let channel = channel.clone();
        async move {
            let mut heads = Vec::new();
            for port in &ports {
                heads.push(port.roster(&channel).await.map(|r| r.head()));
            }
            heads[0].is_some() && heads.iter().all(|h| *h == heads[0])
        }
    })
    .await;
}

pub(super) async fn head_of(
    rt: &DmRuntime,
    channel: &ChannelId,
) -> peko_protocol::channel::RosterHead {
    head_on(&rt.app.tunnel_channel_port(), channel).await
}

async fn head_on(
    port: &Arc<crate::tunnel::TunnelChannelPort>,
    channel: &ChannelId,
) -> peko_protocol::channel::RosterHead {
    port.roster(channel).await.expect("a roster chain").head()
}

/// A `tunnel_group_roster` frame `from` signs, handing `links` to `to`.
pub(super) fn roster_frame(
    from: &DmRuntime,
    to: &DmRuntime,
    channel: &ChannelId,
    links: Vec<RosterLink>,
) -> TunnelMessage {
    let statement = GroupRosterStatement {
        v: GROUP_ROSTER_VERSION.into(),
        runtime_id: from.app.runtime_did(),
        recipient_runtime_id: to.app.runtime_did(),
        channel_id: channel.as_str().into(),
        links,
        routes: Vec::new(),
        iat: chrono::Utc::now().timestamp(),
    };
    TunnelMessage::TunnelGroupRoster {
        request_id: format!("groster_{}", uuid::Uuid::new_v4().simple()),
        source_runtime_id: from.app.runtime_did(),
        recipient_runtime_id: to.app.runtime_did(),
        statement: jws_sign(
            &from.app.runtime_signing_key,
            &serde_json::to_vec(&statement).unwrap(),
        ),
    }
}

pub(super) async fn roster_refusals(rt: &DmRuntime) -> usize {
    rt.app
        .observability()
        .get_audit_log(1000)
        .await
        .iter()
        .filter(|e| {
            e.event_type == "group.roster_refused"
                && e.severity == peko_observability::AuditSeverity::Security
        })
        .count()
}

fn me() -> ActorRef {
    ActorRef::User("local".into())
}

pub(super) async fn make_admin(rt: &DmRuntime, channel: &ChannelId, member: &str) {
    let done = rt
        .ipc(RequestPacket::ChannelAdmin {
            request_id: 9,
            channel: channel.as_str().into(),
            member: member.into(),
            remove: false,
        })
        .await;
    assert!(
        matches!(done, ResponsePacket::Done { success: true, .. }),
        "{done:?}"
    );
}

/// A person's group has a roster chain from its first moment; an invited
/// person's computer takes the chain with the invitation, and every
/// copy says what the chain says: who is in it, who owns it, who its
/// admins are. The owner hands it over, and leaves.
#[tokio::test]
async fn a_persons_group_keeps_its_roster_as_a_chain_every_copy_follows() {
    let Trio {
        mut a,
        mut b,
        mut c,
        accounts,
        channel,
    } = trio().await;
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    let (pa, pb, pc) = (
        person_of(&accounts[0]),
        person_of(&accounts[1]),
        person_of(&accounts[2]),
    );
    // create, add B, add C: the same three links everywhere.
    let roster = a_port.roster(&channel).await.unwrap();
    assert_eq!(roster.head().seq, 2);
    for rt in [&a, &b, &c] {
        assert_eq!(head_of(rt, &channel).await, roster.head());
    }
    let on_c = c_port.roster(&channel).await.unwrap();
    assert_eq!(on_c.owner(), Some(pa.as_str()));
    assert!(on_c.is_member(&pb) && on_c.is_member(&pc));
    // The links are the owner's, signed on the owner's computer.
    for payload in on_c.payloads() {
        assert_eq!(payload.by, pa);
        assert_eq!(
            payload.device.as_deref(),
            Some(a.app.runtime_did().as_str())
        );
    }
    // The chain is kept beside the group's meta.json.
    assert!(c_port
        .local()
        .channel_dir(&channel)
        .join("roster.json")
        .exists());

    // Everyone talks.
    post_as_person(&c, &channel, "hello from c").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert!(held(&a, &channel, "hello from c").await.is_some());
    assert!(held(&b, &channel, "hello from c").await.is_some());

    // The owner makes B an admin: one link, and every copy's record
    // (what the rest of the runtime reads) says so.
    make_admin(&a, &channel, &pb).await;
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    for port in [&a_port, &b_port, &c_port] {
        let roster = port.roster(&channel).await.unwrap();
        assert_eq!(roster.rank(&pb), Some(Rank::Admin));
        let info = port.group_info(&channel).await.unwrap().unwrap();
        assert_eq!(info.admins.len(), 1, "{info:?}");
        assert_eq!(
            port.resolve_actor(&info.admins[0])
                .await
                .unwrap()
                .hub_address(),
            Some(pb.clone())
        );
    }
    // A plain member cannot (C is not an admin).
    let refused = c
        .ipc(RequestPacket::ChannelAdmin {
            request_id: 9,
            channel: channel.as_str().into(),
            member: pc.clone(),
            remove: false,
        })
        .await;
    assert!(
        matches!(refused, ResponsePacket::Error { .. }),
        "{refused:?}"
    );

    // The owner hands the group to C, from the command line's request.
    let done = a
        .ipc(RequestPacket::ChannelTransfer {
            request_id: 10,
            channel: channel.as_str().into(),
            to: pc.clone(),
        })
        .await;
    assert!(
        matches!(done, ResponsePacket::Done { success: true, .. }),
        "{done:?}"
    );
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    for port in [&a_port, &b_port, &c_port] {
        let roster = port.roster(&channel).await.unwrap();
        assert_eq!(roster.owner(), Some(pc.as_str()), "a={pa} b={pb} c={pc}");
        assert_eq!(roster.rank(&pa), Some(Rank::Member));
        let owner = port.group_info(&channel).await.unwrap().unwrap().owner;
        assert_eq!(
            port.resolve_actor(&owner).await.unwrap().hub_address(),
            Some(pc.clone()),
            "the copy's owner is the chain's"
        );
    }
    // The old owner can no longer make admins.
    let refused = a
        .ipc(RequestPacket::ChannelAdmin {
            request_id: 9,
            channel: channel.as_str().into(),
            member: pa.clone(),
            remove: false,
        })
        .await;
    assert!(
        matches!(refused, ResponsePacket::Error { .. }),
        "{refused:?}"
    );

    // The new owner leaves: the group goes to its longest-standing
    // admin, B, in the same link.
    c_port.leave_actor(&channel, &me()).await.unwrap();
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    settle(&mut [&mut a, &mut b], &channel).await;
    for port in [&a_port, &b_port] {
        let roster = port.roster(&channel).await.unwrap();
        assert_eq!(roster.owner(), Some(pb.as_str()));
        assert!(!roster.is_member(&pc));
    }
}

/// ADR-108 D16: a paired phone manages a chain-backed group through its
/// computer exactly as the person at that computer may: the owner makes
/// admins, renames and hands over; an admin makes admins and renames; a
/// plain member changes nothing.
#[tokio::test]
async fn a_phone_manages_a_chain_backed_group() {
    use serde_json::json;
    let Trio {
        mut a,
        mut b,
        mut c,
        accounts,
        channel,
    } = trio().await;
    let (pb, pc) = (person_of(&accounts[1]), person_of(&accounts[2]));
    let ch = channel.as_str();
    let can = |admin: bool, rename: bool, transfer: bool| json!({ "admin": admin, "rename": rename, "transfer": transfer });
    let role = |info: &serde_json::Value, of: &str| {
        info["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["address"] == of)
            .map(|m| m["role"].clone())
    };
    let you = |info: &serde_json::Value| {
        info["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["you"] == true)
            .unwrap_or_else(|| panic!("you in {info}"))["role"]
            .clone()
    };

    // The owner's phone.
    let info = a
        .app
        .device_verb_for_test("group_info", json!({ "channel": ch }))
        .await
        .unwrap();
    assert_eq!(info["members"].as_array().unwrap().len(), 3, "{info}");
    assert_eq!(you(&info), "owner");
    assert_eq!(info["can"], can(true, true, true));
    // A plain member's phone: nothing to change, and every change refused.
    let info = c
        .app
        .device_verb_for_test("group_info", json!({ "channel": ch }))
        .await
        .unwrap();
    assert_eq!(you(&info), "member");
    assert_eq!(info["can"], can(false, false, false));
    for (verb, args) in [
        ("group_rename", json!({ "channel": ch, "name": "c's club" })),
        ("group_transfer", json!({ "channel": ch, "to": pc })),
        ("group_admin", json!({ "channel": ch, "member": pc })),
        (
            "group_admin",
            json!({ "channel": ch, "member": pb, "remove": true }),
        ),
    ] {
        c.app
            .device_verb_for_test(verb, args)
            .await
            .expect_err("a plain member changes nothing");
    }

    // The owner makes B an admin and renames the group, from the phone.
    a.app
        .device_verb_for_test("group_admin", json!({ "channel": ch, "member": pb }))
        .await
        .unwrap();
    let renamed = a
        .app
        .device_verb_for_test(
            "group_rename",
            json!({ "channel": ch, "name": " reading club " }),
        )
        .await
        .unwrap();
    assert_eq!(renamed, json!({ "channel": ch, "name": "reading club" }));
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    for rt in [&a, &b, &c] {
        let info = rt
            .app
            .device_verb_for_test("group_info", json!({ "channel": ch }))
            .await
            .unwrap();
        assert_eq!(info["name"], "reading club");
        // On B's own computer, B is "you".
        let b_is = role(&info, &pb).unwrap_or_else(|| you(&info));
        assert_eq!(b_is, "admin", "{info}");
    }

    // The admin's phone: admins and the name, not the hand-over.
    let info = b
        .app
        .device_verb_for_test("group_info", json!({ "channel": ch }))
        .await
        .unwrap();
    assert_eq!(you(&info), "admin");
    assert_eq!(info["can"], can(true, true, false));
    b.app
        .device_verb_for_test("group_transfer", json!({ "channel": ch, "to": pb }))
        .await
        .expect_err("only the owner hands the group over");
    b.app
        .device_verb_for_test("group_rename", json!({ "channel": ch, "name": "b's club" }))
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;

    // The owner hands the group to C; the old owner's phone can change
    // nothing after.
    let handed = a
        .app
        .device_verb_for_test("group_transfer", json!({ "channel": ch, "to": pc }))
        .await
        .unwrap();
    assert_eq!(handed, json!({ "channel": ch, "owner": pc }));
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    let info = a
        .app
        .device_verb_for_test("group_info", json!({ "channel": ch }))
        .await
        .unwrap();
    assert_eq!(info["name"], "b's club");
    assert_eq!(role(&info, &pc).unwrap(), "owner");
    assert_eq!(you(&info), "member");
    assert_eq!(info["can"], can(false, false, false));
    a.app
        .device_verb_for_test(
            "group_rename",
            json!({ "channel": ch, "name": "mine again" }),
        )
        .await
        .expect_err("no longer the owner");
    let info = c
        .app
        .device_verb_for_test("group_info", json!({ "channel": ch }))
        .await
        .unwrap();
    assert_eq!(you(&info), "owner");
    assert_eq!(info["can"], can(true, true, true));
}

/// ADR-150 D6: an admin admits someone from their own computer while
/// the owner's computer is off. The new member's computer takes the
/// chain, whose last link is the admin's, and the three talk; the
/// owner's computer learns of it when it is back.
#[tokio::test]
async fn an_admins_computer_admits_someone_while_the_owners_is_off() {
    let (mut runtimes, accounts) = people(3).await;
    let mut c = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let (pa, pb, pc) = (
        person_of(&accounts[0]),
        person_of(&accounts[1]),
        person_of(&accounts[2]),
    );
    let channel = create_as_person(&a, "book club").await;
    join(&mut a, &mut b, &channel, &accounts[1]).await;

    // Not an admin yet: B's invitation is refused, and nothing is sent.
    let refused = invite_as_person(&b, &channel, &pc).await;
    assert!(
        matches!(refused, ResponsePacket::Error { .. }),
        "{refused:?}"
    );
    make_admin(&a, &channel, &pb).await;
    settle(&mut [&mut a, &mut b], &channel).await;
    a.sent();
    b.sent();

    // A is off from here. B invites C; C accepts; only B and C talk.
    join(&mut b, &mut c, &channel, &accounts[2]).await;
    let (b_port, c_port) = (b.app.tunnel_channel_port(), c.app.tunnel_channel_port());
    route_until(&mut [&mut b, &mut c], || async {
        c_port.roster(&channel).await.is_some()
    })
    .await;
    let on_c = c_port.roster(&channel).await.unwrap();
    assert_eq!(on_c.head(), b_port.roster(&channel).await.unwrap().head());
    let last = on_c.payloads().last().unwrap();
    assert!(
        matches!(&last.op, RosterOp::Add { member, .. } if member.address == pc),
        "{last:?}"
    );
    assert_eq!(last.by, pb, "the admin signed the add");
    assert_eq!(last.device.as_deref(), Some(b.app.runtime_did().as_str()));
    assert_eq!(on_c.owner(), Some(pa.as_str()));

    post_as_person(&c, &channel, "c is in").await;
    post_as_person(&b, &channel, "welcome").await;
    route_among(&mut [&mut b, &mut c]).await;
    assert!(held(&b, &channel, "c is in").await.is_some());
    assert!(held(&c, &channel, "welcome").await.is_some());
    assert!(
        held(&a, &channel, "c is in").await.is_none(),
        "the owner's computer was off"
    );

    // A is back: it takes the admin's link, and what was said meanwhile.
    let a_port = a.app.tunnel_channel_port();
    b_port
        .group_catch_up(&channel, Some(&a.app.runtime_did()), true)
        .await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        held_on(&a_port, &channel, "c is in").await.is_some()
            && a_port
                .roster(&channel)
                .await
                .is_some_and(|r| r.is_member(&pc))
    })
    .await;
    assert_eq!(a_port.roster(&channel).await.unwrap().head(), on_c.head());
    // And A reaches C from now on.
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    post_as_person(&a, &channel, "back").await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        held_on(&c_port, &channel, "back").await.is_some()
    })
    .await;
}

/// ADR-150 D6: in a public group any member's computer admits a person;
/// in a group that is not public a plain member's invitation is refused.
#[tokio::test]
async fn in_a_public_group_a_plain_member_admits_someone() {
    let (mut runtimes, accounts) = people(3).await;
    let mut c = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let (pb, pc) = (person_of(&accounts[1]), person_of(&accounts[2]));
    let channel = create_as_person(&a, "open house").await;
    join(&mut a, &mut b, &channel, &accounts[1]).await;
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );

    let refused = invite_as_person(&b, &channel, &pc).await;
    assert!(
        matches!(refused, ResponsePacket::Error { .. }),
        "{refused:?}"
    );
    assert!(!b_port.roster(&channel).await.unwrap().is_member(&pc));

    // The owner opens the group.
    a_port
        .roster_append(
            &channel,
            &me(),
            RosterOp::Settings {
                public: Some(true),
                revoke: Vec::new(),
            },
        )
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b], &channel).await;
    a.sent();
    b.sent();

    // The owner's computer is off; B, a plain member, admits C.
    assert_eq!(
        b_port.roster(&channel).await.unwrap().rank(&pb),
        Some(Rank::Member)
    );
    join(&mut b, &mut c, &channel, &accounts[2]).await;
    route_until(&mut [&mut b, &mut c], || async {
        c_port.roster(&channel).await.is_some()
    })
    .await;
    let on_c = c_port.roster(&channel).await.unwrap();
    let last = on_c.payloads().last().unwrap();
    assert!(matches!(&last.op, RosterOp::Add { member, .. } if member.address == pc));
    assert_eq!(last.by, pb, "a plain member signed the add");
    post_as_person(&c, &channel, "found the door").await;
    route_among(&mut [&mut b, &mut c]).await;
    assert!(held(&b, &channel, "found the door").await.is_some());
}

/// ADR-150 D10: once a member is removed, their computer is handed no
/// more posts, its heads get the answer a stranger gets, and a post
/// they write afterwards is refused whoever passes it on.
#[tokio::test]
async fn a_removed_members_computer_gets_nothing_more() {
    let Trio {
        mut a,
        mut b,
        mut c,
        accounts,
        channel,
    } = trio().await;
    let pc = person_of(&accounts[2]);
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    post_as_person(&c, &channel, "before").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;

    let removed = a
        .ipc(RequestPacket::ChannelRemove {
            request_id: 5,
            channel: channel.as_str().into(),
            member: pc.clone(),
        })
        .await;
    assert!(
        matches!(removed, ResponsePacket::ChannelMemberLeft { .. }),
        "{removed:?}"
    );
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    // Every copy holds the `remove`, C's too: it knows it was removed.
    for port in [&a_port, &b_port, &c_port] {
        assert!(!port.roster(&channel).await.unwrap().is_member(&pc));
    }
    // Nobody routes the group at C's computer any more.
    for port in [&a_port, &b_port] {
        assert!(
            !port
                .local()
                .list_remote_members(&channel)
                .await
                .unwrap()
                .iter()
                .any(|m| m.runtime_id == c.app.runtime_did()),
            "no route to the removed member's computer"
        );
        assert!(
            !port
                .is_member_computer(&channel, &c.app.runtime_did())
                .await
        );
    }
    // A removed member keeps what they have.
    assert!(held(&c, &channel, "before").await.is_some());

    // What is said next does not reach C.
    post_as_person(&a, &channel, "after").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert!(held(&b, &channel, "after").await.is_some());
    assert!(held(&c, &channel, "after").await.is_none());

    // C's computer tells B its heads: the answer a stranger gets.
    b.sent();
    b.receive(super::group_sync::heads_frame(&c, &b, channel.as_str()))
        .await;
    let answers = b.sent();
    assert!(
        !answers
            .iter()
            .any(|m| matches!(m, TunnelMessage::TunnelGroupRoster { .. })),
        "{answers:?}"
    );
    let posts: Vec<_> = answers
        .iter()
        .filter_map(|m| match m {
            TunnelMessage::TunnelGroupPosts { statement, .. } => Some(statement.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(posts.len(), 1, "{answers:?}");
    let key = crate::tunnel::did_key_to_verifying_key(&b.app.runtime_did()).unwrap();
    let (_, bytes) = crate::tunnel::tunnel_channel_signature::jws_verify(&key, &posts[0]).unwrap();
    let statement: crate::tunnel::tunnel_channel_port::group_sync::GroupPostsStatement =
        serde_json::from_slice(&bytes).unwrap();
    assert!(statement.posts.is_empty(), "nothing is handed over");

    // A post C writes after the removal, with a proof its computer
    // really signed, is refused by `accept_forwarded_post`: from C's
    // computer and from a member's.
    let mut post = ChannelEvent::Posted {
        from: Some(PostFrom {
            device: c.app.runtime_did(),
            n: 2,
        }),
        about: None,
        proof: None,
        acted_for: None,
        notice: None,
        channel: channel.clone(),
        author: pc.clone(),
        parent: None,
        text: "still here".into(),
        at: chrono::Utc::now().to_rfc3339(),
        via: None,
        msg_id: Some(peko_channel::new_msg_id()),
        reply_to: None,
        attachments: Vec::new(),
        options: Vec::new(),
        model: None,
        board: None,
        ask: None,
        answers: None,
        react: None,
    };
    let signature = sign_post_proof(&c.app.runtime_signing_key, &post, &pc);
    if let ChannelEvent::Posted { proof, .. } = &mut post {
        *proof = signature;
    }
    assert!(matches!(
        b_port
            .accept_forwarded_post(&channel, &a.app.runtime_did(), &post)
            .await,
        Forwarded::Refused("its author is not a member of the group")
    ));
    assert!(matches!(
        b_port
            .accept_forwarded_post(&channel, &c.app.runtime_did(), &post)
            .await,
        Forwarded::Refused("the computer that sent it is not a member's")
    ));
    b.receive(posts_frame(&c, &b, &channel, vec![post])).await;
    assert!(held(&b, &channel, "still here").await.is_none());
    assert_eq!(security_refusals(&b).await, 0, "refused, not forged");
}

/// ADR-150 D2: two admins change the roster at once. Every computer
/// ends on the same chain: the link with the lower hash stays (they
/// rank alike), and the other admin's computer signs its change again
/// on the new head, or drops it when it no longer applies.
#[tokio::test]
async fn two_admins_append_at_once_and_every_copy_converges() {
    let Trio {
        mut a,
        mut b,
        mut c,
        accounts,
        channel,
    } = trio().await;
    let (pb, pc) = (person_of(&accounts[1]), person_of(&accounts[2]));
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    make_admin(&a, &channel, &pb).await;
    make_admin(&a, &channel, &pc).await;
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    let base = head_of(&a, &channel).await;

    // Each renames the group before hearing of the other's link.
    for (port, name) in [(&b_port, "b's name"), (&c_port, "c's name")] {
        port.roster_append(&channel, &me(), RosterOp::Rename { name: name.into() })
            .await
            .unwrap();
    }
    let (by_b, by_c) = (head_of(&b, &channel).await, head_of(&c, &channel).await);
    assert_eq!((by_b.seq, by_c.seq), (base.seq + 1, base.seq + 1));
    assert_ne!(by_b.hash, by_c.hash, "a fork");
    let (winner, loser_name) = if by_b.hash < by_c.hash {
        (by_b.clone(), "c's name")
    } else {
        (by_c.clone(), "b's name")
    };

    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    let end = a_port.roster(&channel).await.unwrap();
    assert_eq!(
        end.head().seq,
        base.seq + 2,
        "both renames, one after the other"
    );
    for port in [&a_port, &b_port, &c_port] {
        let roster = port.roster(&channel).await.unwrap();
        assert_eq!(roster.head(), end.head(), "every copy ends on one chain");
        assert_eq!(
            crate::tunnel::roster_chain::link_hash(&roster.links()[(base.seq + 1) as usize]),
            winner.hash,
            "the lower hash won the seq"
        );
        // The losing admin's computer signed its rename again, on top.
        assert_eq!(roster.name(), loser_name);
        assert_eq!(
            port.local().channel_name(&channel).await.unwrap(),
            loser_name
        );
    }

    // The owner outranks an admin whatever the hashes: both change the
    // name at once, and the owner's link keeps the seq.
    let base = head_of(&a, &channel).await;
    a_port
        .roster_append(
            &channel,
            &me(),
            RosterOp::Rename {
                name: "the owner's".into(),
            },
        )
        .await
        .unwrap();
    let owners = head_of(&a, &channel).await;
    b_port
        .roster_append(
            &channel,
            &me(),
            RosterOp::Rename {
                name: "the admin's".into(),
            },
        )
        .await
        .unwrap();
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    for port in [&a_port, &b_port, &c_port] {
        let roster = port.roster(&channel).await.unwrap();
        assert_eq!(
            crate::tunnel::roster_chain::link_hash(&roster.links()[(base.seq + 1) as usize]),
            owners.hash
        );
        assert_eq!(
            roster.name(),
            "the admin's",
            "signed again after the owner's"
        );
    }

    // A change that no longer applies on the new head is dropped: the
    // owner removes B (an admin, so only the owner may) while B renames.
    let base = head_of(&a, &channel).await;
    b_port
        .roster_append(
            &channel,
            &me(),
            RosterOp::Rename {
                name: "b again".into(),
            },
        )
        .await
        .unwrap();
    let removed = a
        .ipc(RequestPacket::ChannelRemove {
            request_id: 5,
            channel: channel.as_str().into(),
            member: pb.clone(),
        })
        .await;
    assert!(
        matches!(removed, ResponsePacket::ChannelMemberLeft { .. }),
        "{removed:?}"
    );
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        let (on_a, on_b, on_c) = (
            head_on(&a_port, &channel).await,
            head_on(&b_port, &channel).await,
            head_on(&c_port, &channel).await,
        );
        on_a == on_b && on_b == on_c
    })
    .await;
    let end = a_port.roster(&channel).await.unwrap();
    assert_eq!(end.head().seq, base.seq + 1, "B's rename is gone");
    assert!(!end.is_member(&pb));
    assert_eq!(end.name(), "the admin's");
}

/// ADR-150 D2: a link signed on a computer whose device list this
/// computer does not hold is not taken, and not refused: the list is
/// asked for, and the chain is taken when it arrives.
#[tokio::test]
async fn a_link_waits_for_its_signers_device_list() {
    let accounts: Vec<String> = (0..3).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let mut a = person_runtime(&accounts[0]).await;
    let mut b = person_runtime(&accounts[1]).await;
    let mut c = person_runtime(&accounts[2]).await;
    // Everyone holds everyone's list, except that B does not hold C's.
    for (holder, skip) in [(&a, None), (&b, Some(2)), (&c, None)] {
        for (i, computer) in [&a, &b, &c].into_iter().enumerate() {
            if Some(i) != skip {
                holds_device_list(holder, &accounts[i], &[computer]);
            }
        }
    }
    let pc = person_of(&accounts[2]);
    let channel = create_as_person(&a, "book club").await;
    join(&mut a, &mut b, &channel, &accounts[1]).await;
    join(&mut a, &mut c, &channel, &accounts[2]).await;
    make_admin(&a, &channel, &pc).await;
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    let (b_port, c_port) = (b.app.tunnel_channel_port(), c.app.tunnel_channel_port());
    let before = head_of(&b, &channel).await;
    b_port.forget_list_asks();

    // C, an admin, renames the group. B cannot check C's computer.
    c_port
        .roster_append(
            &channel,
            &me(),
            RosterOp::Rename {
                name: "c's name".into(),
            },
        )
        .await
        .unwrap();
    let for_hub = route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert_eq!(head_of(&b, &channel).await, before, "B takes nothing yet");
    assert_eq!(
        b_port.local().channel_name(&channel).await.unwrap(),
        "book club"
    );
    assert!(
        for_hub.iter().any(|m| matches!(
            m,
            TunnelMessage::DeviceListRequest { account, .. } if *account == pc
        )),
        "B asks PekoHub for C's device list: {for_hub:?}"
    );
    assert_eq!(roster_refusals(&b).await, 0, "waiting is not a refusal");

    // The list arrives: B asks again and takes the link.
    holds_device_list(&b, &accounts[2], &[&c]);
    b_port.on_device_list(&pc).await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        head_on(&b_port, &channel).await == head_on(&c_port, &channel).await
    })
    .await;
    assert_eq!(
        b_port.local().channel_name(&channel).await.unwrap(),
        "c's name"
    );
}

/// ADR-150 D2: nobody takes a held group over. A member hands another
/// member a different chain for the same group that names themself its
/// owner; a link signed "as the owner" on a computer that is not the
/// owner's; a link the chain does not allow its signer. Each changes
/// nothing.
#[tokio::test]
async fn a_chain_that_would_take_a_held_group_over_is_refused() {
    let Trio {
        mut a,
        mut b,
        mut c,
        accounts,
        channel,
    } = trio().await;
    let (pa, pb) = (person_of(&accounts[0]), person_of(&accounts[1]));
    let c_port = c.app.tunnel_channel_port();
    let held_chain = c_port.roster(&channel).await.unwrap();
    let unchanged = || async {
        let now = c_port.roster(&channel).await.unwrap();
        assert_eq!(now.head(), held_chain.head());
        assert_eq!(now.owner(), Some(pa.as_str()));
    };

    // 1. Another first link: B's own chain for this group.
    let b_did = b.app.runtime_did();
    let mine = sign_link(
        &b.app.runtime_signing_key,
        &create_payload(
            channel.as_str(),
            RosterMember::of(&pb),
            Some(&b_did),
            "book club",
            false,
        ),
    );
    c.receive(roster_frame(&b, &c, &channel, vec![mine])).await;
    unchanged().await;
    assert_eq!(roster_refusals(&c).await, 1, "logged at Security severity");

    // 2. A link in the owner's name, signed on B's computer.
    let stolen = sign_link(
        &b.app.runtime_signing_key,
        &held_chain.next_payload(&pa, Some(&b_did), RosterOp::Transfer { to: pb.clone() }),
    );
    let mut links = held_chain.links().to_vec();
    links.push(stolen);
    c.receive(roster_frame(&b, &c, &channel, links)).await;
    unchanged().await;

    // 3. B, a plain member, signs its own promotion and a transfer.
    for op in [
        RosterOp::Admin { member: pb.clone() },
        RosterOp::Transfer { to: pb.clone() },
        RosterOp::Remove { member: pa.clone() },
    ] {
        let forged = sign_link(
            &b.app.runtime_signing_key,
            &held_chain.next_payload(&pb, Some(&b_did), op),
        );
        let mut links = held_chain.links().to_vec();
        links.push(forged);
        c.receive(roster_frame(&b, &c, &channel, links)).await;
        unchanged().await;
    }
    assert_eq!(roster_refusals(&c).await, 4);

    // 4. A chain for a group this computer does not hold is not taken
    //    from a frame at all: only an invitation its person accepts
    //    brings a group here.
    let elsewhere = ChannelId::parse("chan_zzzzzzzz").unwrap();
    let strange = sign_link(
        &b.app.runtime_signing_key,
        &create_payload(
            elsewhere.as_str(),
            RosterMember::of(&pb),
            Some(&b_did),
            "x",
            false,
        ),
    );
    c.receive(roster_frame(&b, &c, &elsewhere, vec![strange]))
        .await;
    assert!(c_port.roster(&elsewhere).await.is_none());
    assert!(c_port.conversation_kind(&elsewhere).await.is_err());

    // The group still works.
    post_as_person(&a, &channel, "all well").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert!(held(&c, &channel, "all well").await.is_some());
}

/// ADR-150 D6: an invitation that carries a chain holds only when the
/// chain checks out and names the invited person. One whose chain does
/// not is dropped before the person ever sees it.
#[tokio::test]
async fn an_invitation_holds_only_with_a_chain_that_names_the_invitee() {
    let (mut runtimes, accounts) = people(3).await;
    let c = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let channel = create_as_person(&a, "book club").await;
    join(&mut a, &mut b, &channel, &accounts[1]).await;
    a.sent();

    // A real invitation for C, with the chain cut back to before C's
    // `add`: the roster does not name them.
    let invited = invite_as_person(&a, &channel, &person_of(&accounts[2])).await;
    assert!(
        matches!(invited, ResponsePacket::ChannelInvited { .. }),
        "{invited:?}"
    );
    let invitation = a
        .sent()
        .into_iter()
        .find(|m| matches!(m, TunnelMessage::TunnelGroupInvitation { .. }))
        .expect("an invitation");
    let TunnelMessage::TunnelGroupInvitation { roster, .. } = &invitation else {
        unreachable!()
    };
    assert_eq!(roster.len(), 3, "create, add B, add C");
    let mut cut = invitation.clone();
    if let TunnelMessage::TunnelGroupInvitation { roster, .. } = &mut cut {
        roster.pop();
    }
    c.receive(cut).await;
    let waiting = c
        .ipc(RequestPacket::ChannelInvitations { request_id: 1 })
        .await;
    assert!(waiting.matches_empty_invitations(), "{waiting:?}");

    // The invitation as it was sent is kept, and accepted.
    c.receive(invitation).await;
    let answered = c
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
    assert_eq!(
        c.app
            .tunnel_channel_port()
            .roster(&channel)
            .await
            .unwrap()
            .head()
            .seq,
        2
    );
}

/// Write what a runtime before ADR-150 §4.4 kept in `meta.json`: the
/// computer it knew as the group's home.
fn record_old_home(rt: &DmRuntime, channel: &ChannelId, home: &DmRuntime) {
    let path = rt
        .app
        .tunnel_channel_port()
        .local()
        .channel_dir(channel)
        .join("meta.json");
    let mut meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    meta["home"] = serde_json::json!({ "runtime": home.app.runtime_did() });
    std::fs::write(&path, serde_json::to_vec(&meta).unwrap()).unwrap();
}

/// ADR-150 §4.4, the upgrade: a group a person shared before every
/// shared group had a chain (each copy made from the old home-signed
/// roster) syncs nothing until it has one. Its owner's computer gives it
/// one when it starts; each member's copy takes it once, by the upgrade
/// rule (the first link names and is signed by the owner that copy
/// records), from whichever member's computer hands it over. A chain
/// naming anyone else as owner is refused.
#[tokio::test]
async fn a_group_from_before_chains_gets_one_from_its_owners_computer() {
    let accounts: Vec<String> = (0..3).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let mut a = person_runtime(&accounts[0]).await;
    let mut b = person_runtime(&accounts[1]).await;
    let mut c = person_runtime(&accounts[2]).await;
    // As before: the owner's computer does not hold its own list yet.
    for (holder, own) in [(&a, 0), (&b, 1), (&c, 2)] {
        for (i, computer) in [&a, &b, &c].into_iter().enumerate() {
            if i != own {
                holds_device_list(holder, &accounts[i], &[computer]);
            }
        }
    }
    let (pa, pb, pc) = (
        person_of(&accounts[0]),
        person_of(&accounts[1]),
        person_of(&accounts[2]),
    );
    let channel = create_as_person(&a, "book club").await;
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    assert!(a_port.roster(&channel).await.is_none(), "no chain yet");
    // The copies an older runtime made: A routes B and C, each copy
    // routes the others, and records A as the home.
    let me = ActorRef::User("local".into());
    for (rt, person) in [(&b, &pb), (&c, &pc)] {
        let subject: ActorRef = person.parse().unwrap();
        a_port
            .local()
            .invite_as(&channel, &me, &subject)
            .await
            .unwrap();
        a_port
            .local()
            .add_remote_member(&channel, &rt.app.runtime_did(), person)
            .await
            .unwrap();
    }
    record_old_home(&a, &channel, &a);
    let rows = |skip: &str| {
        [(&a, &pa), (&b, &pb), (&c, &pc)]
            .into_iter()
            .filter(|(_, p)| p.as_str() != skip)
            .map(|(rt, p)| peko_protocol::channel::InitialMember {
                principal_did: p.clone(),
                runtime_id: Some(rt.app.runtime_did()),
                hub_id: None,
                identity_key: None,
                name: None,
            })
            .collect::<Vec<_>>()
    };
    for (rt, person, account) in [(&b, &pb, &accounts[1]), (&c, &pc, &accounts[2])] {
        rt.app
            .tunnel_channel_port()
            .local()
            .join_remote_person(&channel, "book club", &pa, &rows(person), account)
            .await
            .unwrap();
        record_old_home(rt, &channel, &a);
    }

    // Held without a chain, the copies sync nothing.
    post_as_person(&b, &channel, "by the old rules").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert!(held(&c, &channel, "by the old rules").await.is_none());
    assert!(held(&a, &channel, "by the old rules").await.is_none());

    // A member cannot give the group a chain naming themself.
    let b_did = b.app.runtime_did();
    let theirs = sign_link(
        &b.app.runtime_signing_key,
        &create_payload(
            channel.as_str(),
            RosterMember::of(&pb),
            Some(&b_did),
            "book club",
            false,
        ),
    );
    c.receive(roster_frame(&b, &c, &channel, vec![theirs]))
        .await;
    assert!(c_port.roster(&channel).await.is_none());
    assert_eq!(roster_refusals(&c).await, 1);

    // A member's computer (B's, whose old home was A) does not start one.
    holds_device_list(&b, &accounts[1], &[&b]);
    b_port.mint_rosters().await;
    assert!(b_port.roster(&channel).await.is_none());

    // The owner's computer mints it when it starts: create, then an add
    // per member.
    for (rt, account) in [(&a, &accounts[0]), (&c, &accounts[2])] {
        holds_device_list(rt, account, &[rt]);
    }
    a_port.mint_rosters().await;
    let minted = a_port
        .roster(&channel)
        .await
        .expect("the owner's computer made a chain");
    assert_eq!(minted.owner(), Some(pa.as_str()));
    assert!(minted.is_member(&pb) && minted.is_member(&pc));
    assert_eq!(minted.head().seq, 2);
    // Again changes nothing.
    a_port.mint_rosters().await;
    assert_eq!(a_port.roster(&channel).await.unwrap().head(), minted.head());

    // The owner's chain is taken by the upgrade rule, whoever hands it
    // over: here B's computer, for C.
    let _ = a.sent();
    c.receive(roster_frame(&b, &c, &channel, minted.links().to_vec()))
        .await;
    assert_eq!(head_of(&c, &channel).await, minted.head());
    a_port.push_roster(&channel, &[]).await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        b_port.roster(&channel).await.is_some()
    })
    .await;
    assert_eq!(head_of(&b, &channel).await, minted.head());
    // And the group goes on, on its chain.
    post_as_person(&c, &channel, "with a chain").await;
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    assert!(held(&a, &channel, "with a chain").await.is_some());
    assert!(held(&b, &channel, "with a chain").await.is_some());
}

/// A peko is a member of a chain-backed group like anyone: its `add`
/// names its key and where it is hosted, its host makes its copy from
/// the chain, a person who joins later reaches it from the chain alone,
/// and its posts are taken by its own key.
#[tokio::test]
async fn a_peko_is_a_member_of_a_chain_backed_group() {
    use crate::tunnel::hub_directory::FakeAgentDirectory;
    let accounts: Vec<String> = (0..2).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let directory = Arc::new(FakeAgentDirectory::new());
    let mut a = DmRuntime::new(Arc::clone(&directory)).await;
    a.app
        .tunnel_channel_port()
        .local()
        .link_local_user(&a.app.runtime_did(), &accounts[0])
        .await
        .unwrap();
    let mut b = DmRuntime::new(Arc::clone(&directory)).await;
    let (ada, ada_hub) = hub_peko(&b, &directory, "ada", peko_auth::Exposure::Public).await;
    let mut c = person_runtime(&accounts[1]).await;
    for holder in [&a, &b, &c] {
        holds_device_list(holder, &accounts[0], &[&a]);
        holds_device_list(holder, &accounts[1], &[&c]);
    }
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    let ada_did = TunnelHost::principal_signing_keys(&b.app)
        .did_for_principal(&ada.id)
        .await
        .expect("ada has a key");

    let channel = create_as_person(&a, "repo").await;
    let invited = invite_as_person(&a, &channel, &format!("peko:hub:{ada_hub}")).await;
    assert!(
        matches!(invited, ResponsePacket::ChannelInvited { .. }),
        "{invited:?}"
    );
    let on_a = a_port.roster(&channel).await.unwrap();
    let added = on_a
        .members()
        .find(|m| m.address == ada_did)
        .expect("the peko is on the chain by its key");
    assert_eq!(added.hub_id.as_deref(), Some(ada_hub.as_str()));
    assert_eq!(added.runtime.as_deref(), Some(b.app.runtime_did().as_str()));
    assert!(
        a_port
            .list_members(&channel)
            .await
            .unwrap()
            .iter()
            .any(|m| m.is_hub_route()),
        "the owner's copy still lists the peko"
    );

    // Its host makes its copy from the chain (ADR-150 §4.4).
    route_until(&mut [&mut a, &mut b], || async {
        b_port.roster(&channel).await.is_some()
    })
    .await;
    assert_eq!(b_port.roster(&channel).await.unwrap().head(), on_a.head());
    assert!(
        b_port
            .list_members(&channel)
            .await
            .unwrap()
            .contains(&ActorRef::from(&ada.id)),
        "the peko is still on its host's copy"
    );
    assert!(b_port
        .binding_for(&channel, &ada.id)
        .await
        .unwrap()
        .is_some());

    // A person joins; their copy reaches the peko by the chain.
    join(&mut a, &mut c, &channel, &accounts[1]).await;
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    assert!(c_port
        .local()
        .is_remote_member(&channel, &b.app.runtime_did(), &ada_did)
        .await
        .unwrap());

    b_port
        .post(
            &channel,
            &ActorRef::from(&ada.id),
            peko_channel::PostMsg::root("ada here"),
        )
        .await
        .unwrap();
    post_as_person(&c, &channel, "hello ada").await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        held_on(&c_port, &channel, "ada here").await.is_some()
            && held_on(&a_port, &channel, "ada here").await.is_some()
            && held_on(&b_port, &channel, "hello ada").await.is_some()
    })
    .await;
    let on_c = held(&c, &channel, "ada here").await.unwrap();
    assert!(on_c.proof().is_some(), "kept with the peko's own proof");

    // The owner removes the peko: its host's copy follows the chain.
    let removed = a
        .ipc(RequestPacket::ChannelRemove {
            request_id: 5,
            channel: channel.as_str().into(),
            member: format!("principal:hub:{ada_hub}"),
        })
        .await;
    assert!(
        matches!(removed, ResponsePacket::ChannelMemberLeft { .. }),
        "{removed:?}"
    );
    route_among(&mut [&mut a, &mut b, &mut c]).await;
    for port in [&a_port, &b_port, &c_port] {
        assert!(!port.roster(&channel).await.unwrap().is_member(&ada_did));
    }
    assert!(!c_port
        .local()
        .is_remote_member(&channel, &b.app.runtime_did(), &ada_did)
        .await
        .unwrap());
}

/// ADR-150 §4.4 (closing the §4.3 gap): a peko hosted on B is added to a
/// group a person on A owns by an admin on C, with A off. B makes its
/// copy from the chain C hands over (C's person signed the peko's `add`),
/// the peko talks with C, and A catches up when it is back: no computer
/// is the group's home.
#[tokio::test]
async fn an_admin_elsewhere_adds_a_peko_hosted_on_a_third_computer() {
    use crate::tunnel::hub_directory::FakeAgentDirectory;
    let accounts: Vec<String> = (0..2).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let directory = Arc::new(FakeAgentDirectory::new());
    let mut a = DmRuntime::new(Arc::clone(&directory)).await;
    a.app
        .tunnel_channel_port()
        .local()
        .link_local_user(&a.app.runtime_did(), &accounts[0])
        .await
        .unwrap();
    let mut c = DmRuntime::new(Arc::clone(&directory)).await;
    c.app
        .tunnel_channel_port()
        .local()
        .link_local_user(&c.app.runtime_did(), &accounts[1])
        .await
        .unwrap();
    let mut b = DmRuntime::new(Arc::clone(&directory)).await;
    let (ada, ada_hub) = hub_peko(&b, &directory, "ada", peko_auth::Exposure::Public).await;
    for holder in [&a, &b, &c] {
        holds_device_list(holder, &accounts[0], &[&a]);
        holds_device_list(holder, &accounts[1], &[&c]);
    }
    let (a_port, b_port, c_port) = (
        a.app.tunnel_channel_port(),
        b.app.tunnel_channel_port(),
        c.app.tunnel_channel_port(),
    );
    let ada_did = TunnelHost::principal_signing_keys(&b.app)
        .did_for_principal(&ada.id)
        .await
        .expect("ada has a key");
    let channel = create_as_person(&a, "repo").await;
    join(&mut a, &mut c, &channel, &accounts[1]).await;
    make_admin(&a, &channel, &person_of(&accounts[1])).await;
    settle(&mut [&mut a, &mut c], &channel).await;
    let _ = a.sent();

    // A is off. The admin on C adds the peko on B.
    let invited = invite_as_person(&c, &channel, &format!("peko:hub:{ada_hub}")).await;
    assert!(
        matches!(invited, ResponsePacket::ChannelInvited { .. }),
        "{invited:?}"
    );
    route_until(&mut [&mut b, &mut c], || async {
        b_port.roster(&channel).await.is_some()
    })
    .await;
    let on_c = c_port.roster(&channel).await.unwrap();
    assert_eq!(b_port.roster(&channel).await.unwrap().head(), on_c.head());
    let add = on_c
        .payloads()
        .iter()
        .rev()
        .find(|p| matches!(&p.op, RosterOp::Add { member, .. } if member.address == ada_did))
        .expect("the peko's add");
    assert_eq!(add.by, person_of(&accounts[1]), "signed by the admin");
    assert_eq!(add.device.as_deref(), Some(c.app.runtime_did().as_str()));
    assert!(b_port
        .list_members(&channel)
        .await
        .unwrap()
        .contains(&ActorRef::from(&ada.id)));
    assert!(b_port
        .binding_for(&channel, &ada.id)
        .await
        .unwrap()
        .is_some());
    assert!(
        b_port
            .local()
            .legacy_group_home(&channel)
            .await
            .unwrap()
            .is_none(),
        "no home is recorded"
    );

    // The peko and the admin talk without A.
    b_port
        .post(
            &channel,
            &ActorRef::from(&ada.id),
            peko_channel::PostMsg::root("ada here"),
        )
        .await
        .unwrap();
    post_as_person(&c, &channel, "hello ada").await;
    route_until(&mut [&mut b, &mut c], || async {
        held_on(&c_port, &channel, "ada here").await.is_some()
            && held_on(&b_port, &channel, "hello ada").await.is_some()
    })
    .await;

    // A is back: it takes the chain and what it missed from a member.
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    assert!(a_port.roster(&channel).await.unwrap().is_member(&ada_did));
    a_port.group_catch_up(&channel, None, true).await;
    route_until(&mut [&mut a, &mut b, &mut c], || async {
        held_on(&a_port, &channel, "ada here").await.is_some()
            && held_on(&a_port, &channel, "hello ada").await.is_some()
    })
    .await;
}
