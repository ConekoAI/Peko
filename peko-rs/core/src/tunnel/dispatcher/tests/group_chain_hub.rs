//! ADR-150 D6, D7, D9 end to end, runtimes in process: PekoHub's copy of
//! a roster chain is checked like any other; a join PekoHub hands over
//! is admitted by the chain alone, on any admin's computer; and a group
//! a peko owns gets a chain its members take only from its home. The
//! test plays PekoHub: it answers what a runtime asks it and hands
//! requests over. Uses the rig of the tests around it.

use super::group_roster::{head_of, make_admin, people, roster_frame, roster_refusals, settle};
use super::group_sync::{join, route_among};
use super::*;
use crate::tunnel::roster_chain::{
    create_payload, peek_invite_link, sign_invite_link, sign_link, InviteLinkToken, RosterMember,
    RosterOp, INVITE_LINK_VERSION,
};
use crate::tunnel::tunnel_channel_port::group_roster::RosterTaken;
use crate::tunnel::AccountGroup;
use peko_channel::{ChannelId, ChannelPort};
use peko_protocol::channel::RosterLink;

const GROUP_ID: &str = "1234567890123456789";

fn me() -> ActorRef {
    ActorRef::User("local".into())
}

fn person_of(account: &str) -> String {
    format!("user:hub:{account}")
}

fn listing(channel: &ChannelId) -> AccountGroup {
    AccountGroup {
        group_id: GROUP_ID.into(),
        name: "book club".into(),
        channel_id: channel.as_str().into(),
        chain: true,
        page_url: Some(format!("https://hub.test/g/{GROUP_ID}")),
    }
}

/// Wait for a message `rt` sends PekoHub that `pick` takes.
async fn to_hub<T>(rt: &mut DmRuntime, pick: impl Fn(&TunnelMessage) -> Option<T>) -> T {
    for _ in 0..500 {
        for message in rt.sent() {
            if let Some(found) = pick(&message) {
                return found;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    panic!("the runtime never asked PekoHub");
}

/// PekoHub delivers `message` to `rt`.
async fn from_hub(rt: &DmRuntime, message: TunnelMessage) {
    let handle = rt.app.tunnel_handle_slot().read().await.clone().unwrap();
    rt.dispatcher.dispatch(message, handle).await.unwrap();
}

/// The link `account` would sign next, on `signer`'s computer, on the
/// chain `holder` holds of `channel`, whether or not the chain allows it.
async fn link_by(
    holder: &DmRuntime,
    signer: &DmRuntime,
    account: &str,
    channel: &ChannelId,
    op: RosterOp,
) -> RosterLink {
    let roster = holder
        .app
        .tunnel_channel_port()
        .roster(channel)
        .await
        .expect("a chain");
    sign_link(
        &signer.app.runtime_signing_key,
        &roster.next_payload(&person_of(account), Some(&signer.app.runtime_did()), op),
    )
}

async fn links_of(rt: &DmRuntime, channel: &ChannelId) -> Vec<RosterLink> {
    rt.app
        .tunnel_channel_port()
        .roster(channel)
        .await
        .expect("a chain")
        .links()
        .to_vec()
}

/// What PekoHub can do with its copy of a chain: withhold it, or serve
/// an old one. A forged link, a rival first link and a chain for a
/// group held without one are refused and logged; nothing changes.
#[tokio::test]
async fn pekohubs_copy_of_a_chain_is_checked_like_any_other() {
    let (mut runtimes, accounts) = people(4).await;
    let x = runtimes.pop().unwrap();
    let mut c = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let channel = create_as_person(&a, "book club").await;
    join(&mut a, &mut b, &channel, &accounts[1]).await;
    join(&mut a, &mut c, &channel, &accounts[2]).await;
    settle(&mut [&mut a, &mut b, &mut c], &channel).await;
    let b_port = b.app.tunnel_channel_port();
    let held = links_of(&b, &channel).await;
    let head = head_of(&b, &channel).await;
    let before = roster_refusals(&b).await;

    // An older copy: nothing changes, nothing is logged.
    assert_eq!(
        b_port.take_hub_chain(&channel, &held[..2]).await,
        RosterTaken::Unchanged
    );
    assert_eq!(
        b_port.take_hub_chain(&channel, &held).await,
        RosterTaken::Unchanged
    );
    assert_eq!(head_of(&b, &channel).await, head);
    assert_eq!(roster_refusals(&b).await, before);

    // A link nobody with standing signed: someone outside adds themself.
    let add_x = RosterOp::Add {
        member: RosterMember::of(person_of(&accounts[3])),
        link: None,
    };
    let mut forged = held.clone();
    forged.push(link_by(&b, &x, &accounts[3], &channel, add_x.clone()).await);
    assert!(matches!(
        b_port.take_hub_chain(&channel, &forged).await,
        RosterTaken::Refused(_)
    ));
    assert_eq!(roster_refusals(&b).await, before + 1, "logged at Security");
    // A plain member adds someone to a group that is not public.
    let mut by_member = held.clone();
    by_member.push(link_by(&b, &c, &accounts[2], &channel, add_x.clone()).await);
    assert!(matches!(
        b_port.take_hub_chain(&channel, &by_member).await,
        RosterTaken::Refused(_)
    ));
    // The owner's name on a computer that is not the owner's.
    let mut imposter = held.clone();
    imposter.push(link_by(&b, &c, &accounts[0], &channel, add_x.clone()).await);
    assert!(matches!(
        b_port.take_hub_chain(&channel, &imposter).await,
        RosterTaken::Refused(_)
    ));
    // A rival first link: another chain for the same group.
    let rival = sign_link(
        &x.app.runtime_signing_key,
        &create_payload(
            channel.as_str(),
            RosterMember::of(person_of(&accounts[3])),
            Some(&x.app.runtime_did()),
            "book club",
            false,
        ),
    );
    assert!(matches!(
        b_port.take_hub_chain(&channel, &[rival]).await,
        RosterTaken::Refused(_)
    ));
    assert_eq!(roster_refusals(&b).await, before + 3);
    assert_eq!(head_of(&b, &channel).await, head, "nothing changed");
    assert!(!b_port
        .roster(&channel)
        .await
        .unwrap()
        .is_member(&person_of(&accounts[3])));

    // The same over the wire: PekoHub says its copy moved, the computer
    // asks for it, and what comes back goes through the same check.
    from_hub(
        &b,
        TunnelMessage::GroupChainHead {
            group_id: GROUP_ID.into(),
            channel_id: channel.as_str().into(),
            seq: head.seq + 1,
            hash: "another-end".into(),
        },
    )
    .await;
    let request_id = to_hub(&mut b, |m| match m {
        TunnelMessage::GroupChainRequest {
            request_id,
            channel_id,
            ..
        } if channel_id == channel.as_str() => Some(request_id.clone()),
        _ => None,
    })
    .await;
    from_hub(
        &b,
        TunnelMessage::GroupChain {
            request_id,
            group_id: Some(GROUP_ID.into()),
            channel_id: channel.as_str().into(),
            from_seq: 0,
            links: forged,
        },
    )
    .await;
    for _ in 0..100 {
        if roster_refusals(&b).await > before + 3 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(roster_refusals(&b).await, before + 4);
    assert_eq!(head_of(&b, &channel).await, head);

    // More of the real chain is taken from PekoHub as from anyone: the
    // owner renames the group while B hears nothing from A.
    a.app
        .tunnel_channel_port()
        .roster_append(
            &channel,
            &me(),
            RosterOp::Rename {
                name: "readers".into(),
            },
        )
        .await
        .unwrap();
    let _ = a.sent();
    let real = links_of(&a, &channel).await;
    assert_eq!(
        b_port.take_hub_chain(&channel, &real).await,
        RosterTaken::Taken
    );
    assert_eq!(head_of(&b, &channel).await, head_of(&a, &channel).await);
    assert_eq!(
        b_port.local().channel_name(&channel).await.unwrap(),
        "readers"
    );
}

/// A person's new computer finds a group in PekoHub's list and joins it
/// from PekoHub's copy of the chain, only when that chain checks out and
/// names them.
#[tokio::test]
async fn a_new_computer_joins_from_pekohubs_chain_only_when_it_checks_out() {
    let (mut runtimes, accounts) = people(3).await;
    let x = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let channel = create_as_person(&a, "book club").await;
    join(&mut a, &mut b, &channel, &accounts[1]).await;
    settle(&mut [&mut a, &mut b], &channel).await;
    let real = links_of(&a, &channel).await;

    /// A new computer of `account` that holds the device lists `lists`
    /// asks PekoHub for the account's groups; PekoHub lists the group
    /// and serves `links` as its chain.
    async fn new_computer(
        account: &str,
        lists: &[(&String, &DmRuntime)],
        channel: &ChannelId,
        links: Vec<RosterLink>,
    ) -> DmRuntime {
        let mut rt = person_runtime(account).await;
        for (account, computer) in lists {
            holds_device_list(&rt, account, &[computer]);
        }
        let port = rt.app.tunnel_channel_port();
        let syncing = tokio::spawn(async move { port.sync_account_groups().await });
        let listed = listing(channel);
        hub_answers(
            &mut rt,
            |m| match m {
                TunnelMessage::AccountGroupsRequest { request_id } => Some(request_id.clone()),
                _ => None,
            },
            move |request_id| TunnelMessage::AccountGroups {
                request_id,
                groups: vec![listed],
            },
        )
        .await;
        let channel_id = channel.as_str().to_string();
        hub_answers(
            &mut rt,
            |m| match m {
                TunnelMessage::GroupChainRequest { request_id, .. } => Some(request_id.clone()),
                _ => None,
            },
            move |request_id| TunnelMessage::GroupChain {
                request_id,
                group_id: Some(GROUP_ID.into()),
                channel_id,
                from_seq: 0,
                links,
            },
        )
        .await;
        syncing.await.unwrap();
        rt
    }
    let here = |rt: &DmRuntime| {
        let (port, channel) = (rt.app.tunnel_channel_port(), channel.clone());
        async move { port.local().conversation_kind(&channel).await.is_ok() }
    };
    let lists = [(&accounts[0], &a), (&accounts[1], &b), (&accounts[2], &x)];

    // PekoHub serves the chain with a link it could not have made valid
    // (someone outside adds themself): refused, logged, not joined.
    let mut forged = real.clone();
    forged.push(
        link_by(
            &a,
            &x,
            &accounts[2],
            &channel,
            RosterOp::Add {
                member: RosterMember::of(person_of(&accounts[2])),
                link: None,
            },
        )
        .await,
    );
    let b2 = new_computer(&accounts[1], &lists, &channel, forged).await;
    assert!(!here(&b2).await);
    assert_eq!(roster_refusals(&b2).await, 1);

    // A chain that checks out but does not name this person.
    let b3 = new_computer(&accounts[1], &lists, &channel, vec![real[0].clone()]).await;
    assert!(!here(&b3).await);

    // A chain signed by someone whose device list is not held here: it
    // waits (the list is asked for); nothing is joined on PekoHub's word.
    let b4 = new_computer(&accounts[1], &lists[1..], &channel, real.clone()).await;
    assert!(!here(&b4).await);

    // The real chain: joined, with the chain as PekoHub served it, and
    // the copy says what the chain says.
    let b5 = new_computer(&accounts[1], &lists, &channel, real.clone()).await;
    assert!(here(&b5).await);
    let port = b5.app.tunnel_channel_port();
    assert_eq!(
        port.roster(&channel).await.unwrap().links(),
        real.as_slice()
    );
    assert_eq!(roster_refusals(&b5).await, 0);
    assert!(port
        .local()
        .is_remote_member(&channel, &a.app.runtime_did(), &person_of(&accounts[0]))
        .await
        .unwrap());
}

/// ADR-150 D6: no computer is a group's home. PekoHub hands a request
/// to join to an admin's computer while the owner's is off; that
/// computer admits by the chain it holds: the link's signer, its
/// revocation and its count, or the chain's public flag. PekoHub's
/// handing a request over admits nobody.
#[tokio::test]
#[allow(clippy::many_single_char_names)]
async fn a_join_pekohub_hands_over_is_admitted_by_the_chain_alone() {
    let (mut runtimes, accounts) = people(6).await;
    let mut f = runtimes.pop().unwrap();
    let mut e = runtimes.pop().unwrap();
    let mut d = runtimes.pop().unwrap();
    let mut c = runtimes.pop().unwrap();
    let mut b = runtimes.pop().unwrap();
    let mut a = runtimes.pop().unwrap();
    let channel = create_as_person(&a, "book club").await;
    Box::pin(join(&mut a, &mut b, &channel, &accounts[1])).await;
    Box::pin(join(&mut a, &mut c, &channel, &accounts[2])).await;
    Box::pin(make_admin(&a, &channel, &person_of(&accounts[1]))).await;
    Box::pin(settle(&mut [&mut a, &mut b, &mut c], &channel)).await;
    let (b_port, c_port) = (b.app.tunnel_channel_port(), c.app.tunnel_channel_port());
    // The owner's computer is off from here on: nothing is routed to A.

    // The admin, on their own computer, makes an invite link: signed on
    // that computer, not by a home.
    b_port.note_hub_group(&channel, &listing(&channel)).await;
    let (link, _) = b_port
        .group_invite_link_as(&channel, &me(), 7)
        .await
        .unwrap();
    let token = link.split_once("invite=").unwrap().1.to_string();
    let claims = peek_invite_link(&token).unwrap();
    assert_eq!(claims.v, INVITE_LINK_VERSION);
    assert_eq!(claims.by, person_of(&accounts[1]));
    assert_eq!(claims.device.as_deref(), Some(b.app.runtime_did().as_str()));
    // A plain member makes none.
    c_port.note_hub_group(&channel, &listing(&channel)).await;
    assert!(c_port
        .group_invite_link_as(&channel, &me(), 7)
        .await
        .is_err());

    /// `joiner` asks to join with `input`; PekoHub looks the group up
    /// and takes the request. Returns the request as PekoHub got it.
    async fn ask(joiner: &mut DmRuntime, channel: &ChannelId, input: String) -> TunnelMessage {
        let joining = {
            let port = joiner.app.tunnel_channel_port();
            tokio::spawn(async move { port.join_group(&input).await })
        };
        let listed = listing(channel);
        hub_answers(
            joiner,
            |m| match m {
                TunnelMessage::GroupLookupRequest { request_id, .. } => Some(request_id.clone()),
                _ => None,
            },
            move |request_id| TunnelMessage::GroupLookup {
                request_id,
                group: Some(listed),
            },
        )
        .await;
        let request = to_hub(joiner, |m| match m {
            TunnelMessage::GroupJoinAsk { .. } => Some(m.clone()),
            _ => None,
        })
        .await;
        let TunnelMessage::GroupJoinAsk { request_id, .. } = &request else {
            unreachable!()
        };
        from_hub(
            joiner,
            TunnelMessage::GroupJoinAsked {
                request_id: request_id.clone(),
                delivered: true,
                waiting: false,
                message: None,
            },
        )
        .await;
        joining.await.unwrap().unwrap();
        request
    }
    /// Whether `admitter`'s chain names `account` after it was handed
    /// `request` and everything it sent was delivered.
    async fn admitted(
        admitter: &mut DmRuntime,
        joiner: &mut DmRuntime,
        channel: &ChannelId,
        account: &str,
        request: TunnelMessage,
    ) -> bool {
        from_hub(admitter, request).await;
        let port = admitter.app.tunnel_channel_port();
        let joiner_port = joiner.app.tunnel_channel_port();
        let address = person_of(account);
        let (c1, a1) = (channel.clone(), address.clone());
        for _ in 0..40 {
            // As PekoHub delivers an invitation to the account's computer.
            relay(admitter, joiner).await;
            let on_admitter = port.roster(&c1).await.unwrap().is_member(&a1);
            let on_joiner = match joiner_port.roster(&c1).await {
                Some(roster) => roster.is_member(&a1),
                None => false,
            };
            if on_admitter && on_joiner {
                return true;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
        port.roster(channel).await.unwrap().is_member(&address)
    }

    // D joins with the admin's link: PekoHub hands the request to B.
    let request = Box::pin(ask(&mut d, &channel, link.clone())).await;
    assert!(
        matches!(&request, TunnelMessage::GroupJoinAsk { group_id, channel_id, invite, source_principal_did, .. }
            if group_id == GROUP_ID && channel_id == channel.as_str()
                && invite.as_deref() == Some(token.as_str())
                && *source_principal_did == person_of(&accounts[3])),
        "{request:?}"
    );
    assert!(
        Box::pin(admitted(
            &mut b,
            &mut d,
            &channel,
            &accounts[3],
            request.clone()
        ))
        .await
    );
    let on_b = b_port.roster(&channel).await.unwrap();
    assert_eq!(on_b.link_uses(&claims.n), 1, "the add names the link");
    assert_eq!(
        head_of(&d, &channel).await,
        head_of(&b, &channel).await,
        "the joiner's copy follows the chain it was handed"
    );
    assert!(
        a.app
            .tunnel_channel_port()
            .roster(&channel)
            .await
            .unwrap()
            .links()
            .len()
            < on_b.links().len(),
        "the owner's computer took no part"
    );
    let added = on_b.payloads().last().unwrap();
    assert_eq!(added.by, person_of(&accounts[1]), "signed by the admin");

    // The same request handed over again changes nothing.
    let links = on_b.links().len();
    from_hub(&b, request).await;
    for _ in 0..10 {
        relay(&mut b, &mut d).await;
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(b_port.roster(&channel).await.unwrap().links().len(), links);

    // A request PekoHub altered (another asker's name on D's signature).
    let request = Box::pin(ask(&mut e, &channel, link.clone())).await;
    let TunnelMessage::GroupJoinAsk {
        request_id,
        source_runtime_id,
        group_id,
        channel_id,
        invite,
        source_hub_id,
        signature,
        ..
    } = request.clone()
    else {
        unreachable!()
    };
    let altered = TunnelMessage::GroupJoinAsk {
        request_id,
        source_runtime_id,
        source_principal_did: person_of(&accounts[5]),
        group_id,
        channel_id,
        invite,
        source_hub_id,
        signature,
    };
    assert!(!Box::pin(admitted(&mut b, &mut e, &channel, &accounts[5], altered)).await);
    // The link, handed to a plain member's computer: nobody there may admit.
    assert!(
        !Box::pin(admitted(
            &mut c,
            &mut e,
            &channel,
            &accounts[4],
            request.clone()
        ))
        .await
    );

    // A link a plain member signed, and one counted for a single use.
    let signed_by = |rt: &DmRuntime, account: &str, nonce: &str, uses: Option<u64>| {
        sign_invite_link(
            &rt.app.runtime_signing_key,
            &InviteLinkToken {
                v: INVITE_LINK_VERSION.into(),
                g: GROUP_ID.into(),
                c: channel.as_str().into(),
                by: person_of(account),
                device: Some(rt.app.runtime_did()),
                n: nonce.into(),
                exp: chrono::Utc::now().timestamp() + 3600,
                uses,
            },
        )
    };
    let members = signed_by(&c, &accounts[2], "by-a-member", None);
    let request = Box::pin(ask(&mut e, &channel, members)).await;
    assert!(!Box::pin(admitted(&mut b, &mut e, &channel, &accounts[4], request)).await);
    // The admin's name on a computer that is not theirs.
    let strays = signed_by(&c, &accounts[1], "stray", None);
    let request = Box::pin(ask(&mut e, &channel, strays)).await;
    assert!(!Box::pin(admitted(&mut b, &mut e, &channel, &accounts[4], request)).await);
    // No link at all, to a group the chain does not call public: PekoHub
    // saying otherwise (handing it over) admits nobody.
    let request = Box::pin(ask(&mut e, &channel, GROUP_ID.into())).await;
    assert!(!Box::pin(admitted(&mut b, &mut e, &channel, &accounts[4], request)).await);

    // One use: the first is admitted, the second is not.
    let once = signed_by(&b, &accounts[1], "once", Some(1));
    let request = Box::pin(ask(&mut e, &channel, once.clone())).await;
    assert!(Box::pin(admitted(&mut b, &mut e, &channel, &accounts[4], request)).await);
    assert_eq!(b_port.roster(&channel).await.unwrap().link_uses("once"), 1);
    let request = Box::pin(ask(&mut f, &channel, once)).await;
    assert!(!Box::pin(admitted(&mut b, &mut f, &channel, &accounts[5], request)).await);

    // Revoked on the chain: the admin's first link admits nobody more.
    assert!(b_port.revoke_group_links_as(&channel, &me()).await.unwrap() >= 1);
    assert!(b_port
        .roster(&channel)
        .await
        .unwrap()
        .link_revoked(&claims.n));
    let request = Box::pin(ask(&mut f, &channel, link.clone())).await;
    assert!(!Box::pin(admitted(&mut b, &mut f, &channel, &accounts[5], request)).await);

    // Public, by the chain: any member's computer admits a person who
    // asks with the group's ID alone.
    route_among(&mut [&mut b, &mut c, &mut d, &mut e]).await;
    let request = Box::pin(ask(&mut f, &channel, GROUP_ID.into())).await;
    assert!(
        !Box::pin(admitted(
            &mut c,
            &mut f,
            &channel,
            &accounts[5],
            request.clone()
        ))
        .await
    );
    b_port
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
    Box::pin(settle(&mut [&mut b, &mut c, &mut d, &mut e], &channel)).await;
    assert!(Box::pin(admitted(&mut c, &mut f, &channel, &accounts[5], request)).await);
    let on_c = c_port.roster(&channel).await.unwrap();
    assert_eq!(
        on_c.payloads().last().unwrap().by,
        person_of(&accounts[2]),
        "a plain member signed the add"
    );

    // An asker whose computer is not on their device list as held here.
    let stranger = uuid::Uuid::new_v4().to_string();
    holds_device_list(&c, &stranger, &[&a]);
    let mut g = person_runtime(&stranger).await;
    let request = Box::pin(ask(&mut g, &channel, GROUP_ID.into())).await;
    assert!(!Box::pin(admitted(&mut c, &mut g, &channel, &stranger, request)).await);
}

/// ADR-150 D9: a group a peko owns gets a roster chain the peko signs
/// with its own key. Its members take that chain once, only from the
/// computer they know as the group's home, and only when it is signed
/// with the key they already hold for its owner.
#[tokio::test]
async fn a_pekos_group_gets_a_chain_its_members_take_only_from_its_home() {
    use crate::tunnel::hub_directory::FakeAgentDirectory;
    let accounts: Vec<String> = (0..2).map(|_| uuid::Uuid::new_v4().to_string()).collect();
    let directory = Arc::new(FakeAgentDirectory::new());
    let mut h = DmRuntime::new(Arc::clone(&directory)).await;
    let (peko, _hub_id) = hub_peko(&h, &directory, "host", peko_auth::Exposure::Public).await;
    let mut p = person_runtime(&accounts[0]).await;
    let mut q = person_runtime(&accounts[1]).await;
    for holder in [&h, &p, &q] {
        holds_device_list(holder, &accounts[0], &[&p]);
        holds_device_list(holder, &accounts[1], &[&q]);
    }
    let (h_port, p_port, q_port) = (
        h.app.tunnel_channel_port(),
        p.app.tunnel_channel_port(),
        q.app.tunnel_channel_port(),
    );
    let peko_did = TunnelHost::principal_signing_keys(&h.app)
        .did_for_principal(&peko.id)
        .await
        .expect("the peko has a key");
    let by_peko = ActorRef::from(&peko.id);

    let channel = h_port
        .create(&peko.id, peko_channel::CreateOpts::runtime("repo"))
        .await
        .unwrap();
    assert!(
        h_port.roster(&channel).await.is_none(),
        "a group that never left its computer needs no chain"
    );
    // The peko invites two people on other computers, as it did before
    // chains; each accepts.
    for (rt, account) in [(&mut p, &accounts[0]), (&mut q, &accounts[1])] {
        h_port
            .invite(
                &channel,
                &peko.id,
                &ActorRef::User(peko_subject::Route::hub(account.clone())),
            )
            .await
            .unwrap();
        relay(&mut h, rt).await;
        let answered = rt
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
        relay(&mut h, rt).await;
    }
    // Once the group reaches another computer it has a chain: created
    // and extended by the peko's own key, no computer named.
    settle(&mut [&mut h, &mut p, &mut q], &channel).await;
    let on_h = h_port.roster(&channel).await.unwrap();
    assert_eq!(on_h.owner(), Some(peko_did.as_str()));
    assert!(on_h
        .payloads()
        .iter()
        .all(|link| link.by == peko_did && link.device.is_none()));
    for account in &accounts {
        assert!(on_h.is_member(&person_of(account)));
    }
    assert_eq!(
        p_port.local().group_owner(&channel).await.unwrap(),
        h_port
            .local()
            .actor_info(&by_peko)
            .await
            .hub_address()
            .unwrap(),
        "the owner did not change on a member's copy"
    );

    // The peko signs on: a rename every copy follows.
    h_port
        .roster_append(
            &channel,
            &by_peko,
            RosterOp::Rename {
                name: "the repo".into(),
            },
        )
        .await
        .unwrap();
    settle(&mut [&mut h, &mut p, &mut q], &channel).await;
    assert_eq!(
        p_port.local().channel_name(&channel).await.unwrap(),
        "the repo"
    );
    let real = links_of(&h, &channel).await;

    // P's copy as it was before chains: the group, its owner, its home,
    // and no chain.
    p_port
        .local()
        .write_roster_links(&channel, &[])
        .await
        .unwrap();
    assert!(p_port.roster(&channel).await.is_none());
    let owner_before = p_port.local().group_owner(&channel).await.unwrap();
    let before = roster_refusals(&p).await;
    let untaken = |why: &str| {
        let (port, channel, why) = (Arc::clone(&p_port), channel.clone(), why.to_string());
        async move {
            assert!(port.roster(&channel).await.is_none(), "{why}");
        }
    };

    // Another peko's chain, even from the home: the owner does not change.
    let rival_key = ed25519_dalek::SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    let rival_did = crate::tunnel::verifying_key_to_did_key(&rival_key.verifying_key());
    let rival = vec![sign_link(
        &rival_key,
        &create_payload(
            channel.as_str(),
            RosterMember::of(rival_did),
            None,
            "repo",
            false,
        ),
    )];
    from_hub(&p, roster_frame(&h, &p, &channel, rival.clone())).await;
    untaken("a chain signed with another key than the owner's").await;
    // A person's chain for the peko's group, signed on the home computer
    // itself (a home that turned on its members).
    let persons = vec![sign_link(
        &h.app.runtime_signing_key,
        &create_payload(
            channel.as_str(),
            RosterMember::of(person_of(&accounts[1])),
            Some(&h.app.runtime_did()),
            "repo",
            false,
        ),
    )];
    from_hub(&p, roster_frame(&h, &p, &channel, persons)).await;
    untaken("a chain that names a person the owner").await;
    // The real chain, from a member's computer that is not the home.
    from_hub(&p, roster_frame(&q, &p, &channel, real.clone())).await;
    untaken("the real chain from a computer that is not the home").await;
    // The real chain, from PekoHub's copy.
    assert!(matches!(
        p_port.take_hub_chain(&channel, &real).await,
        RosterTaken::Refused(_)
    ));
    untaken("the real chain from PekoHub").await;
    // A link on a computer that is not its signer's is refused as an
    // honest lag could cause it; the other three are logged at Security.
    assert_eq!(roster_refusals(&p).await, before + 3);
    assert_eq!(
        p_port.local().group_owner(&channel).await.unwrap(),
        owner_before
    );

    // From the home, it is taken, and the copy says what it said before.
    from_hub(&p, roster_frame(&h, &p, &channel, real)).await;
    assert_eq!(head_of(&p, &channel).await, head_of(&h, &channel).await);
    assert_eq!(
        p_port.local().group_owner(&channel).await.unwrap(),
        owner_before
    );
    assert_eq!(roster_refusals(&p).await, before + 3);
    // And a second first link is refused from then on, home or not.
    from_hub(&p, roster_frame(&h, &p, &channel, rival)).await;
    assert_eq!(head_of(&p, &channel).await, head_of(&h, &channel).await);
    assert_eq!(roster_refusals(&p).await, before + 4);
    drop(q_port);
}

/// ADR-150 D6: a peko's request to join by link is answered only by an
/// invitation from the group's owner whose chain shows the link's maker
/// admitted the peko with that link. A chain someone else starts for the
/// same channel id, making the real admin an admin of theirs, answers
/// nothing; nor does an `add` naming another nonce, nor a request with
/// no link.
#[tokio::test]
async fn only_the_real_groups_chain_answers_a_pekos_join_request() {
    use crate::tunnel::hub_directory::FakeAgentDirectory;
    use crate::tunnel::roster_chain::Roster;
    use ed25519_dalek::SigningKey;

    let directory = Arc::new(FakeAgentDirectory::new());
    let p = DmRuntime::new(Arc::clone(&directory)).await;
    let (ada, _) = hub_peko(&p, &directory, "ada", peko_auth::Exposure::Private).await;
    let ada_did = TunnelHost::principal_signing_keys(&p.app)
        .did_for_principal(&ada.id)
        .await
        .expect("ada has a key");
    let port = p.app.tunnel_channel_port();
    let key = || SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    let did = |k: &SigningKey| crate::tunnel::verifying_key_to_did_key(&k.verifying_key());
    let (owner, admin, forger) = (key(), key(), key());
    let peko = |address: String| RosterMember {
        address,
        hub_id: None,
        identity_key: None,
        name: None,
        runtime: Some("did:key:z6Mkhost".into()),
    };
    // A chain `first` creates, then each `(signer, op)` in turn.
    let chain = |channel: &ChannelId, first: &SigningKey, steps: Vec<(&SigningKey, RosterOp)>| {
        let create = create_payload(channel.as_str(), peko(did(first)), None, "repo", false);
        let mut links = vec![sign_link(first, &create)];
        for (signer, op) in steps {
            let roster = Roster::replay(channel.as_str(), &links).unwrap();
            links.push(sign_link(
                signer,
                &roster.next_payload(&did(signer), None, op),
            ));
        }
        links
    };
    let add = |address: String, nonce: &str| RosterOp::Add {
        member: peko(address),
        link: Some(nonce.to_string()),
    };
    let appoint = |admin: &SigningKey| {
        vec![
            (
                &owner,
                RosterOp::Add {
                    member: peko(did(admin)),
                    link: None,
                },
            ),
            (&owner, RosterOp::Admin { member: did(admin) }),
        ]
    };
    let request = |channel: &ChannelId, by: Option<String>| peko_channel::PekoJoinRequest {
        channel: channel.clone(),
        principal: ada.id.0.clone(),
        link_by: by,
        link_nonce: Some("n1".into()),
        requested_at: chrono::Utc::now(),
    };
    let wait_for = |channel: &ChannelId, by: &SigningKey| {
        let (port, request) = (Arc::clone(&port), request(channel, Some(did(by))));
        async move { port.local().save_peko_join_request(&request).await.unwrap() }
    };

    // An admin's link to a group the real owner keeps.
    let group = ChannelId("chan_joinreal".into());
    wait_for(&group, &admin).await;
    let wanted = request(&group, Some(did(&admin)));

    // Someone else starts a chain for the same channel id, makes the
    // real admin an admin of theirs, and adds the peko with the link's
    // nonce: an invitation from them answers nothing.
    let forged = {
        let mut steps = vec![
            (
                &forger,
                RosterOp::Add {
                    member: peko(did(&admin)),
                    link: None,
                },
            ),
            (
                &forger,
                RosterOp::Admin {
                    member: did(&admin),
                },
            ),
        ];
        steps.push((&forger, add(ada_did.clone(), "n1")));
        chain(&group, &forger, steps)
    };
    port.keep_offered_chain(&group, "did:key:z6Mkforger", &forged)
        .await;
    assert!(!port.chain_answers_join_request(&wanted, &did(&forger), &ada_did));
    assert!(!port.chain_answers_join_request(&wanted, &did(&owner), &ada_did));

    // The real group: the admin admits the peko with the link.
    let mut steps = appoint(&admin);
    steps.push((&admin, add(ada_did.clone(), "n1")));
    port.keep_offered_chain(&group, "did:key:z6Mkhome", &chain(&group, &owner, steps))
        .await;
    assert!(port.chain_answers_join_request(&wanted, &did(&owner), &ada_did));
    assert!(
        !port.chain_answers_join_request(&wanted, &did(&forger), &ada_did),
        "an invitation from someone else still answers nothing"
    );
    assert!(
        !port.chain_answers_join_request(&request(&group, None), &did(&owner), &ada_did),
        "a request with no link answers nothing"
    );
    assert!(port
        .local()
        .take_peko_join_request(&ada.id.0, &group, |r| {
            port.chain_answers_join_request(r, &did(&owner), &ada_did)
        })
        .await
        .unwrap()
        .is_some());

    // The real group, but the `add` names another link's nonce.
    let other = ChannelId("chan_joinnonc".into());
    wait_for(&other, &admin).await;
    let mut steps = appoint(&admin);
    steps.push((&admin, add(ada_did.clone(), "n2")));
    port.keep_offered_chain(&other, "did:key:z6Mkhome", &chain(&other, &owner, steps))
        .await;
    assert!(!port.chain_answers_join_request(
        &request(&other, Some(did(&admin))),
        &did(&owner),
        &ada_did
    ));

    // An owner's link: the owner's own `add` answers it, whoever signs.
    let owned = ChannelId("chan_joinownr".into());
    wait_for(&owned, &owner).await;
    port.keep_offered_chain(
        &owned,
        "did:key:z6Mkhome",
        &chain(&owned, &owner, vec![(&owner, add(ada_did.clone(), "n1"))]),
    )
    .await;
    assert!(port.chain_answers_join_request(
        &request(&owned, Some(did(&owner))),
        &did(&owner),
        &ada_did
    ));

    // An admin's link whose `add` someone else signed (an admin the
    // forger made, in the real group's chain shape): not answered.
    let signed_by_other = ChannelId("chan_joinothr".into());
    wait_for(&signed_by_other, &admin).await;
    let mut steps = appoint(&admin);
    steps.extend(appoint(&forger));
    steps.push((&forger, add(ada_did.clone(), "n1")));
    port.keep_offered_chain(
        &signed_by_other,
        "did:key:z6Mkhome",
        &chain(&signed_by_other, &owner, steps),
    )
    .await;
    assert!(!port.chain_answers_join_request(
        &request(&signed_by_other, Some(did(&admin))),
        &did(&owner),
        &ada_did
    ));
}
