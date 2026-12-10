//! `roster_chain`: what a chain allows, and every way
//! `accept_roster_links` refuses one.

use std::collections::HashMap;

use ed25519_dalek::SigningKey;

use super::*;
use crate::tunnel::verifying_key_to_did_key;

const GROUP: &str = "chan_abcdefgh";

/// A person with one computer, or a peko with its own key.
struct Who {
    address: String,
    device: Option<String>,
    key: SigningKey,
}

fn person(name: &str) -> Who {
    let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    Who {
        address: format!("user:hub:{name}"),
        device: Some(verifying_key_to_did_key(&key.verifying_key())),
        key,
    }
}

fn peko() -> Who {
    let key = SigningKey::from_bytes(&rand::random::<[u8; 32]>());
    Who {
        address: verifying_key_to_did_key(&key.verifying_key()),
        device: None,
        key,
    }
}

/// Device lists as one computer holds them.
#[derive(Default)]
struct Lists(HashMap<(String, String), SignerDevice>, Vec<String>);

impl Lists {
    fn of(people: &[&Who]) -> Self {
        let mut lists = Self::default();
        for who in people {
            lists.hold(who);
        }
        lists
    }

    fn hold(&mut self, who: &Who) {
        if let Some(device) = &who.device {
            self.0
                .insert((who.address.clone(), device.clone()), SignerDevice::On);
            self.1.push(who.address.clone());
        }
    }

    fn check(&self) -> impl Fn(&str, &str) -> SignerDevice + '_ {
        |account, device| {
            if !self.1.iter().any(|held| held == account) {
                return SignerDevice::ListNotHeld;
            }
            self.0
                .get(&(account.to_string(), device.to_string()))
                .copied()
                .unwrap_or(SignerDevice::Never)
        }
    }
}

fn created(owner: &Who, public: bool) -> Roster {
    let payload = create_payload(
        GROUP,
        RosterMember::of(&owner.address),
        owner.device.as_deref(),
        "the plans",
        public,
    );
    Roster::replay(GROUP, &[sign_link(&owner.key, &payload)]).unwrap()
}

/// The link `by` would sign next on `roster`, whether or not the chain
/// allows it.
fn link(roster: &Roster, by: &Who, op: RosterOp) -> RosterLink {
    sign_link(
        &by.key,
        &roster.next_payload(&by.address, by.device.as_deref(), op),
    )
}

fn grown(roster: &Roster, by: &Who, op: RosterOp) -> Roster {
    let mut links = roster.links().to_vec();
    links.push(link(roster, by, op));
    Roster::replay(GROUP, &links).expect("the chain allows it")
}

fn add(who: &Who) -> RosterOp {
    RosterOp::Add {
        member: RosterMember::of(&who.address),
        link: None,
    }
}

fn with(roster: &Roster, more: RosterLink) -> Vec<RosterLink> {
    let mut links = roster.links().to_vec();
    links.push(more);
    links
}

fn forged(verdict: ChainVerdict) -> String {
    match verdict {
        ChainVerdict::Forged(why) => why,
        other => panic!("expected a forged chain, got {other:?}"),
    }
}

fn taken(verdict: ChainVerdict) -> (Roster, Vec<RosterLink>) {
    match verdict {
        ChainVerdict::Taken { roster, dropped } => (*roster, dropped),
        other => panic!("expected the chain to be taken, got {other:?}"),
    }
}

#[test]
fn a_chain_verifies_end_to_end_and_folds_to_its_roster() {
    let (owner, admin, member, bot) = (person("owner"), person("admin"), person("member"), peko());
    let lists = Lists::of(&[&owner, &admin, &member]);
    let roster = created(&owner, false);
    let roster = grown(&roster, &owner, add(&admin));
    let roster = grown(
        &roster,
        &owner,
        RosterOp::Admin {
            member: admin.address.clone(),
        },
    );
    // An admin adds a person and a peko; the peko, once an admin, signs
    // with its own key.
    let roster = grown(&roster, &admin, add(&member));
    let roster = grown(&roster, &admin, add(&bot));
    let roster = grown(
        &roster,
        &admin,
        RosterOp::Admin {
            member: bot.address.clone(),
        },
    );
    let roster = grown(
        &roster,
        &bot,
        RosterOp::Rename {
            name: "the plans, again".into(),
        },
    );
    let roster = grown(&roster, &member, RosterOp::Leave { successor: None });

    let (folded, dropped) = taken(accept_roster_links(
        GROUP,
        Held::Nothing,
        "did:key:zAnyone",
        roster.links(),
        &lists.check(),
    ));
    assert!(dropped.is_empty());
    assert_eq!(folded, roster);
    assert_eq!(folded.owner(), Some(owner.address.as_str()));
    assert_eq!(
        folded.admins().collect::<Vec<_>>().len(),
        2,
        "the admin and the peko"
    );
    assert_eq!(folded.name(), "the plans, again");
    assert!(folded.is_member(&bot.address));
    assert!(!folded.is_member(&member.address), "they left");
    assert_eq!(folded.head().seq, 7);
    assert_eq!(folded.rank(&admin.address), Some(Rank::Admin));

    // The same chain again, or less of it, changes nothing.
    for links in [roster.links(), &roster.links()[..3]] {
        assert!(matches!(
            accept_roster_links(GROUP, Held::Chain(&roster), "x", links, &lists.check()),
            ChainVerdict::Unchanged
        ));
    }
    // More of it extends what is held.
    let more = grown(&roster, &owner, add(&member));
    let (extended, dropped) = taken(accept_roster_links(
        GROUP,
        Held::Chain(&roster),
        "x",
        more.links(),
        &lists.check(),
    ));
    assert!(dropped.is_empty());
    assert!(extended.is_member(&member.address));
}

#[test]
fn a_link_keeps_the_payload_shape_of_the_adr() {
    let owner = person("owner");
    let roster = created(&owner, false);
    let payload = roster.next_payload(
        &owner.address,
        owner.device.as_deref(),
        RosterOp::Remove {
            member: "user:hub:gone".into(),
        },
    );
    let json = serde_json::to_value(&payload).unwrap();
    assert_eq!(json["v"], ROSTER_VERSION);
    assert_eq!(json["group"], GROUP);
    assert_eq!(json["seq"], 1);
    assert_eq!(json["prev"], roster.head().hash);
    assert_eq!(json["op"], "remove");
    assert_eq!(json["member"], "user:hub:gone");
    assert_eq!(json["by"], owner.address);
    assert_eq!(json["device"], owner.device.clone().unwrap());
    assert!(json["at"].is_i64());
    assert_eq!(
        serde_json::from_value::<RosterPayload>(json).unwrap(),
        payload
    );
}

#[test]
fn a_link_that_does_not_follow_the_one_before_it_is_refused() {
    let (owner, friend) = (person("owner"), person("friend"));
    let lists = Lists::of(&[&owner, &friend]);
    let roster = created(&owner, false);
    let next = grown(&roster, &owner, add(&friend));

    // Wrong `prev`.
    let mut payload = next.next_payload(
        &owner.address,
        owner.device.as_deref(),
        RosterOp::Rename { name: "x".into() },
    );
    payload.prev = Some(roster.head().hash);
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&next),
        "x",
        &with(&next, sign_link(&owner.key, &payload)),
        &lists.check(),
    ));
    assert!(why.contains("does not follow the link before it"), "{why}");

    // Wrong `seq`.
    let mut payload = next.next_payload(
        &owner.address,
        owner.device.as_deref(),
        RosterOp::Rename { name: "x".into() },
    );
    payload.seq = 5;
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&next),
        "x",
        &with(&next, sign_link(&owner.key, &payload)),
        &lists.check(),
    ));
    assert!(why.contains("says it is link 5"), "{why}");

    // Dated before the link before it.
    let mut payload = next.next_payload(
        &owner.address,
        owner.device.as_deref(),
        RosterOp::Rename { name: "x".into() },
    );
    payload.at -= 3600;
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&next),
        "x",
        &with(&next, sign_link(&owner.key, &payload)),
        &lists.check(),
    ));
    assert!(why.contains("dated before"), "{why}");

    // Another group's link, and a link changed after it was signed.
    let mut payload = next.next_payload(
        &owner.address,
        owner.device.as_deref(),
        RosterOp::Rename { name: "x".into() },
    );
    payload.group = "chan_otherone".into();
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&next),
        "x",
        &with(&next, sign_link(&owner.key, &payload)),
        &lists.check(),
    ));
    assert!(why.contains("names another group"), "{why}");
    let mut tampered = link(&next, &owner, RosterOp::Rename { name: "x".into() });
    tampered.signed.push('A');
    assert!(forged(accept_roster_links(
        GROUP,
        Held::Chain(&next),
        "x",
        &with(&next, tampered),
        &lists.check(),
    ))
    .contains("signature"));

    // An empty chain.
    forged(accept_roster_links(
        GROUP,
        Held::Chain(&next),
        "x",
        &[],
        &lists.check(),
    ));
}

#[test]
fn a_signer_does_only_what_their_standing_allows() {
    let (owner, admin, other_admin, member, outsider, new) = (
        person("owner"),
        person("admin"),
        person("admin2"),
        person("member"),
        person("outsider"),
        person("new"),
    );
    let lists = Lists::of(&[&owner, &admin, &other_admin, &member, &outsider, &new]);
    let mut roster = created(&owner, false);
    for who in [&admin, &other_admin, &member] {
        roster = grown(&roster, &owner, add(who));
    }
    for who in [&admin, &other_admin] {
        roster = grown(
            &roster,
            &owner,
            RosterOp::Admin {
                member: who.address.clone(),
            },
        );
    }
    let refused = |by: &Who, op: RosterOp| {
        forged(accept_roster_links(
            GROUP,
            Held::Chain(&roster),
            "x",
            &with(&roster, link(&roster, by, op)),
            &lists.check(),
        ))
    };
    let remove = |who: &Who| RosterOp::Remove {
        member: who.address.clone(),
    };

    // A member signs only their own leave: not an add in a private group.
    assert!(refused(&member, add(&new)).contains("only the group's owner or an admin adds"));
    assert!(refused(&member, remove(&admin)).contains("removes members"));
    assert!(refused(
        &member,
        RosterOp::Rename {
            name: "mine".into()
        }
    )
    .contains("renames"));
    assert!(refused(
        &member,
        RosterOp::Settings {
            public: Some(true),
            revoke: Vec::new()
        }
    )
    .contains("settings"));
    assert!(refused(
        &member,
        RosterOp::Admin {
            member: member.address.clone()
        }
    )
    .contains("makes admins"));
    // Nobody outside the group signs anything.
    assert!(refused(&outsider, add(&new)).contains("is not a member"));
    assert!(refused(&outsider, RosterOp::Leave { successor: None }).contains("is not a member"));

    // An admin never removes the owner, and not another admin.
    assert!(refused(&admin, remove(&owner)).contains("owner cannot be removed"));
    assert!(
        refused(&admin, remove(&other_admin)).contains("only the group's owner removes an admin")
    );
    assert!(refused(&admin, remove(&admin)).contains("they leave"));
    // Only the owner hands the group over, and only to a member.
    assert!(refused(
        &admin,
        RosterOp::Transfer {
            to: admin.address.clone()
        }
    )
    .contains("only the group's owner hands it over"));
    assert!(refused(
        &owner,
        RosterOp::Transfer {
            to: outsider.address.clone()
        }
    )
    .contains("another of its members"));
    // A second `create`, and adding someone twice.
    assert!(refused(
        &owner,
        RosterOp::Create {
            owner: RosterMember::of(&owner.address),
            name: "again".into(),
            public: false
        }
    )
    .contains("only the first link creates"));
    assert!(refused(&owner, add(&member)).contains("already a member"));

    // What an admin may: add, remove a member, make and unmake admins.
    let ok = grown(&roster, &admin, add(&new));
    let ok = grown(&ok, &admin, remove(&member));
    let ok = grown(
        &ok,
        &admin,
        RosterOp::Admin {
            member: new.address.clone(),
        },
    );
    let ok = grown(
        &ok,
        &admin,
        RosterOp::Unadmin {
            member: other_admin.address.clone(),
        },
    );
    assert_eq!(ok.rank(&other_admin.address), Some(Rank::Member));
    assert_eq!(ok.rank(&new.address), Some(Rank::Admin));
    assert!(!ok.is_member(&member.address));
}

#[test]
fn in_a_public_group_any_member_adds_a_person() {
    let (owner, member, new, bot) = (person("owner"), person("member"), person("new"), peko());
    let lists = Lists::of(&[&owner, &member, &new]);
    let roster = grown(&created(&owner, true), &owner, add(&member));
    let (public, _) = taken(accept_roster_links(
        GROUP,
        Held::Chain(&roster),
        "x",
        &with(&roster, link(&roster, &member, add(&new))),
        &lists.check(),
    ));
    assert!(public.is_member(&new.address));
    // A person, not a peko; and nothing else a member could not do.
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&roster),
        "x",
        &with(&roster, link(&roster, &member, add(&bot))),
        &lists.check(),
    ));
    assert!(why.contains("adds members"), "{why}");
    // The owner closes the group: the same add is refused after it.
    let closed = grown(
        &roster,
        &owner,
        RosterOp::Settings {
            public: Some(false),
            revoke: Vec::new(),
        },
    );
    forged(accept_roster_links(
        GROUP,
        Held::Chain(&closed),
        "x",
        &with(&closed, link(&closed, &member, add(&new))),
        &lists.check(),
    ));
}

#[test]
fn a_persons_link_needs_a_computer_on_their_device_list() {
    let (owner, friend) = (person("owner"), person("friend"));
    let roster = created(&owner, false);
    let next = with(&roster, link(&roster, &owner, add(&friend)));

    // The owner's list is not held: the chain waits, and nothing is
    // taken on first contact.
    let nobody = Lists::default();
    assert!(matches!(
        accept_roster_links(GROUP, Held::Nothing, "x", &next, &nobody.check()),
        ChainVerdict::Wait { account } if account == owner.address
    ));
    // Once it is held, the same chain is taken.
    let lists = Lists::of(&[&owner]);
    taken(accept_roster_links(
        GROUP,
        Held::Nothing,
        "x",
        &next,
        &lists.check(),
    ));

    // Signed by a key that is not on the owner's list: someone who holds
    // any key cannot sign as an account.
    let thief = Who {
        address: owner.address.clone(),
        ..person("thief")
    };
    let stolen = with(&roster, link(&roster, &thief, add(&friend)));
    assert!(matches!(
        accept_roster_links(GROUP, Held::Chain(&roster), "x", &stolen, &lists.check()),
        ChainVerdict::Refused { account, .. } if account == owner.address
    ));

    // A computer since removed: what it signed while on the list stands,
    // what it signs afterwards does not.
    let mut later = Lists::of(&[&owner]);
    let signed_at = roster.payloads()[0].at;
    later.0.insert(
        (owner.address.clone(), owner.device.clone().unwrap()),
        SignerDevice::RemovedAt(signed_at),
    );
    taken(accept_roster_links(
        GROUP,
        Held::Nothing,
        "x",
        roster.links(),
        &later.check(),
    ));
    let mut after = roster.next_payload(&owner.address, owner.device.as_deref(), add(&friend));
    after.at = signed_at + 60;
    assert!(matches!(
        accept_roster_links(
            GROUP,
            Held::Chain(&roster),
            "x",
            &with(&roster, sign_link(&owner.key, &after)),
            &later.check()
        ),
        ChainVerdict::Refused { .. }
    ));

    // A person's link that names no computer, a peko's that names one,
    // and a link signed as someone else than its payload says.
    let mut bare = link(&roster, &owner, add(&friend));
    bare.device = None;
    forged(accept_roster_links(
        GROUP,
        Held::Chain(&roster),
        "x",
        &with(&roster, bare),
        &lists.check(),
    ));
    let other = person("other");
    let mut relabelled = link(&roster, &owner, add(&friend));
    relabelled.by.clone_from(&other.address);
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&roster),
        "x",
        &with(&roster, relabelled),
        &Lists::of(&[&owner, &other]).check(),
    ));
    assert!(why.contains("not the one it was signed as"), "{why}");
}

#[test]
fn a_held_chain_is_never_replaced_from_its_first_link() {
    let (owner, taker) = (person("owner"), person("taker"));
    let lists = Lists::of(&[&owner, &taker]);
    let held = grown(&created(&owner, false), &owner, add(&taker));

    // Another `create` for the same group, by a member of it, however
    // long: a takeover, refused.
    let mut theirs = created(&taker, false);
    for _ in 0..3 {
        theirs = grown(
            &theirs,
            &taker,
            RosterOp::Rename {
                name: "mine now".into(),
            },
        );
    }
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&held),
        "x",
        theirs.links(),
        &lists.check(),
    ));
    assert!(why.contains("first link"), "{why}");

    // The same owner signing a second, different first link.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let again = created(&owner, true);
    assert_ne!(again.links()[0], held.links()[0]);
    let why = forged(accept_roster_links(
        GROUP,
        Held::Chain(&held),
        "x",
        again.links(),
        &lists.check(),
    ));
    assert!(why.contains("first link"), "{why}");
}

#[test]
fn a_group_held_without_a_chain_keeps_its_owner() {
    let (owner, taker) = (person("owner"), person("taker"));
    let lists = Lists::of(&[&owner, &taker]);
    let home = owner.device.clone().unwrap();
    let legacy = Held::Legacy {
        owner: &owner.address,
        home: Some(&home),
    };
    let honest = grown(&created(&owner, false), &owner, add(&taker));

    // From the home, naming the owner this copy records: taken once.
    taken(accept_roster_links(
        GROUP,
        legacy,
        &home,
        honest.links(),
        &lists.check(),
    ));
    // The same chain handed over by another computer.
    let why = forged(accept_roster_links(
        GROUP,
        legacy,
        taker.device.as_deref().unwrap(),
        honest.links(),
        &lists.check(),
    ));
    assert!(why.contains("does not come from the computer"), "{why}");
    // A member mints a chain that names themself owner.
    let theirs = created(&taker, false);
    let why = forged(accept_roster_links(
        GROUP,
        legacy,
        taker.device.as_deref().unwrap(),
        theirs.links(),
        &lists.check(),
    ));
    assert!(why.contains("names another owner"), "{why}");
    // A group a peko owns has no chain yet.
    let bot = peko();
    let why = forged(accept_roster_links(
        GROUP,
        Held::Legacy {
            owner: &bot.address,
            home: Some(&home),
        },
        &home,
        created(&bot, false).links(),
        &lists.check(),
    ));
    assert!(why.contains("names another owner"), "{why}");
}

#[test]
fn a_fork_goes_to_the_higher_rank_then_the_lower_hash() {
    let (owner, a, b, x, y) = (
        person("owner"),
        person("a"),
        person("b"),
        person("x"),
        person("y"),
    );
    let lists = Lists::of(&[&owner, &a, &b, &x, &y]);
    let mut base = created(&owner, false);
    for who in [&a, &b] {
        base = grown(&base, &owner, add(who));
        base = grown(
            &base,
            &owner,
            RosterOp::Admin {
                member: who.address.clone(),
            },
        );
    }
    // Two admins append at the same seq.
    let by_a = grown(&base, &a, add(&x));
    let by_b = grown(&base, &b, add(&y));
    let a_wins = by_a.head().hash < by_b.head().hash;
    let (winner, loser) = if a_wins {
        (&by_a, &by_b)
    } else {
        (&by_b, &by_a)
    };

    // Whoever holds the loser takes the winner, and is told what it
    // dropped; whoever holds the winner keeps it.
    let (after, dropped) = taken(accept_roster_links(
        GROUP,
        Held::Chain(loser),
        "x",
        winner.links(),
        &lists.check(),
    ));
    assert_eq!(&after, winner);
    assert_eq!(dropped, loser.links()[loser.links().len() - 1..].to_vec());
    assert!(matches!(
        accept_roster_links(
            GROUP,
            Held::Chain(winner),
            "x",
            loser.links(),
            &lists.check()
        ),
        ChainVerdict::Lost
    ));

    // The owner outranks an admin, whatever the hashes; and everything
    // built on the losing link goes with it.
    let admin_branch = grown(
        &grown(&base, &a, add(&x)),
        &a,
        RosterOp::Rename {
            name: "built on it".into(),
        },
    );
    let owner_branch = grown(&base, &owner, add(&y));
    let (after, dropped) = taken(accept_roster_links(
        GROUP,
        Held::Chain(&admin_branch),
        "x",
        owner_branch.links(),
        &lists.check(),
    ));
    assert_eq!(after, owner_branch);
    assert_eq!(dropped.len(), 2);
    assert!(matches!(
        accept_roster_links(
            GROUP,
            Held::Chain(&owner_branch),
            "x",
            admin_branch.links(),
            &lists.check()
        ),
        ChainVerdict::Lost
    ));

    // Someone the held chain has since taken ownership from cannot sign
    // over it with the standing they had: the owner hands the group to
    // `a`, then signs another link in the transfer's place. It loses
    // whatever its hash, and a computer holding it takes the real chain.
    let handed_on = grown(
        &grown(
            &base,
            &owner,
            RosterOp::Transfer {
                to: a.address.clone(),
            },
        ),
        &a,
        add(&x),
    );
    for name in ["one", "two", "three", "four", "five", "six"] {
        let rewrite = grown(&base, &owner, RosterOp::Rename { name: name.into() });
        assert!(matches!(
            accept_roster_links(
                GROUP,
                Held::Chain(&handed_on),
                "x",
                rewrite.links(),
                &lists.check()
            ),
            ChainVerdict::Lost
        ));
        let (after, _) = taken(accept_roster_links(
            GROUP,
            Held::Chain(&rewrite),
            "x",
            handed_on.links(),
            &lists.check(),
        ));
        assert_eq!(after, handed_on);
    }

    // A fork whose link the chain does not allow there is not a fork.
    let outsider = person("outsider");
    let mut bad = base.links().to_vec();
    bad.push(link(&base, &outsider, add(&y)));
    forged(accept_roster_links(
        GROUP,
        Held::Chain(&by_a),
        "x",
        &bad,
        &Lists::of(&[&owner, &a, &b, &outsider]).check(),
    ));
}

#[test]
fn an_owner_who_leaves_hands_the_group_on() {
    let (owner, old_member, admin, late_admin) = (
        person("owner"),
        person("old"),
        person("admin"),
        person("late"),
    );
    let mut roster = created(&owner, false);
    for who in [&old_member, &late_admin, &admin] {
        roster = grown(&roster, &owner, add(who));
    }
    // Made admins in the other order than they joined.
    for who in [&admin, &late_admin] {
        roster = grown(
            &roster,
            &owner,
            RosterOp::Admin {
                member: who.address.clone(),
            },
        );
    }
    // The longest-standing admin, not the longest-standing member.
    assert_eq!(roster.successor(), Some(late_admin.address.clone()));
    // Naming nobody, or someone else, is refused.
    for successor in [None, Some(old_member.address.clone())] {
        assert!(roster
            .may(&owner.address, &RosterOp::Leave { successor })
            .is_err());
    }
    let left = grown(
        &roster,
        &owner,
        RosterOp::Leave {
            successor: roster.successor(),
        },
    );
    assert_eq!(left.owner(), Some(late_admin.address.as_str()));
    assert!(!left.is_member(&owner.address));
    assert_eq!(left.rank(&late_admin.address), Some(Rank::Owner));
    // The owner who left signs nothing more.
    assert!(left.may(&owner.address, &add(&person("anyone"))).is_err());

    // No admins: the longest-standing member. A member who leaves names
    // nobody.
    let mut plain = created(&owner, false);
    for who in [&old_member, &admin] {
        plain = grown(&plain, &owner, add(who));
    }
    assert_eq!(plain.successor(), Some(old_member.address.clone()));
    assert!(plain
        .may(
            &admin.address,
            &RosterOp::Leave {
                successor: Some(old_member.address.clone())
            }
        )
        .is_err());

    // Handing over: the old owner stays, as a member.
    let handed = grown(
        &roster,
        &owner,
        RosterOp::Transfer {
            to: admin.address.clone(),
        },
    );
    assert_eq!(handed.owner(), Some(admin.address.as_str()));
    assert_eq!(handed.rank(&owner.address), Some(Rank::Member));
    assert_eq!(
        handed.admins().collect::<Vec<_>>(),
        [late_admin.address.as_str()]
    );

    // Alone: the group is left with nobody, and takes no more links.
    let alone = created(&owner, false);
    assert_eq!(alone.successor(), None);
    let empty = grown(&alone, &owner, RosterOp::Leave { successor: None });
    assert_eq!(empty.owner(), None);
    assert!(empty.may(&owner.address, &add(&admin)).is_err());
}

#[test]
fn invite_links_are_counted_and_revoked_on_the_chain() {
    let (owner, one, two) = (person("owner"), person("one"), person("two"));
    let roster = created(&owner, false);
    let by_link = |who: &Who| RosterOp::Add {
        member: RosterMember::of(&who.address),
        link: Some("nonce-1".into()),
    };
    let roster = grown(&roster, &owner, by_link(&one));
    assert_eq!(roster.link_uses("nonce-1"), 1);
    let roster = grown(
        &roster,
        &owner,
        RosterOp::Settings {
            public: None,
            revoke: vec!["nonce-1".into()],
        },
    );
    assert!(roster.link_revoked("nonce-1"));
    assert!(roster
        .may(&owner.address, &by_link(&two))
        .unwrap_err()
        .contains("no longer admits"));
}
