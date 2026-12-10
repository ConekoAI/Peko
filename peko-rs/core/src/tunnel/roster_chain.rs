//! A group's roster as a chain its owner and admins sign (ADR-149 D2).
//!
//! Who is in a group, who owns it, who its admins are, its name and its
//! settings are one chain of links per group, built like an account's
//! device list (ADR-111, `security::device_list`). Each link is a compact
//! JWS over `{ v, group, seq, prev, op…, by, device?, at }`:
//!
//! - a **person** signs with the key of one of their computers; the link
//!   names the account (`by`) and the computer (`device`), and holds only
//!   when that computer is on the account's device list;
//! - a **peko** signs with its own key (`by` is its `did:key`).
//!
//! [`Roster`] is one verified chain and what it folds to.
//! [`accept_roster_links`] is the only way a chain, or more of one, is
//! taken by a computer. This module is pure: it reads no disk and sends
//! nothing (`tunnel_channel_port::group_roster` does both).

use std::collections::{BTreeMap, BTreeSet};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::SigningKey;
use peko_protocol::channel::{RosterHead, RosterLink};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};

/// Version tag of a link's payload.
pub const ROSTER_VERSION: &str = "peko-roster/1";
/// Most links one chain may have (a protective limit on what one frame
/// and one file hold, as a device list has).
pub const MAX_LINKS: usize = 4096;
/// Longest group name, in characters.
const MAX_NAME_CHARS: usize = 128;

/// A member as the link that added them records them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterMember {
    /// A person's `user:hub:<account>`, or a peko's signing `did:key`.
    pub address: String,
    /// A peko's PekoHub ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_id: Option<String>,
    /// The actor's immutable key (ADR-081).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A peko's host computer when it was added: where to reach it. A
    /// person is reached at the computers on their device list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
}

impl RosterMember {
    /// A member known only by address.
    #[must_use]
    pub fn of(address: impl Into<String>) -> Self {
        Self {
            address: address.into(),
            hub_id: None,
            identity_key: None,
            name: None,
            runtime: None,
        }
    }
}

/// What a link does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RosterOp {
    /// The first link: names the owner, who signs it.
    Create {
        owner: RosterMember,
        name: String,
        /// Anyone signed in who has the group's ID may join (D6).
        #[serde(default)]
        public: bool,
    },
    Add {
        member: RosterMember,
        /// The nonce of the invite link that admitted them (D6), so
        /// every copy counts a link's uses alike.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        link: Option<String>,
    },
    Remove {
        member: String,
    },
    /// The signer leaves. An owner who leaves names who takes the group
    /// over (D10).
    Leave {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        successor: Option<String>,
    },
    Admin {
        member: String,
    },
    Unadmin {
        member: String,
    },
    Rename {
        name: String,
    },
    Settings {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        public: Option<bool>,
        /// Invite-link nonces that no longer admit anyone.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        revoke: Vec<String>,
    },
    Transfer {
        to: String,
    },
}

impl RosterOp {
    fn name(&self) -> &'static str {
        match self {
            Self::Create { .. } => "create",
            Self::Add { .. } => "add",
            Self::Remove { .. } => "remove",
            Self::Leave { .. } => "leave",
            Self::Admin { .. } => "admin",
            Self::Unadmin { .. } => "unadmin",
            Self::Rename { .. } => "rename",
            Self::Settings { .. } => "settings",
            Self::Transfer { .. } => "transfer",
        }
    }
}

/// The signed payload of a link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RosterPayload {
    pub v: String,
    /// The group's channel id.
    pub group: String,
    pub seq: u64,
    /// Hash of the link before it; absent at `seq` 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev: Option<String>,
    #[serde(flatten)]
    pub op: RosterOp,
    /// Who signs: `user:hub:<account>`, or a peko's `did:key`.
    pub by: String,
    /// For a person: the computer whose key signs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// When it was signed (unix seconds); never before the link before it.
    pub at: i64,
}

/// A signer's standing in a group, lowest first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Rank {
    Member,
    Admin,
    Owner,
}

/// What this computer knows of the computer that signed a person's link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignerDevice {
    /// A computer on the signer's device list now.
    On,
    /// It was on the list, and was removed at this time (unix seconds).
    RemovedAt(i64),
    /// The list is held and never had it as a computer.
    Never,
    /// This computer does not hold the signer's device list.
    ListNotHeld,
}

/// Why one link is not taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    /// Its signer's device list is not held here: nothing can be said of
    /// it until the list arrives.
    Wait { account: String },
    /// The signing computer is not on the signer's device list as this
    /// computer holds it (the list here may lag).
    Device { seq: u64, account: String },
    /// It is not what the chain allows there.
    Invalid { seq: u64, reason: String },
}

fn invalid(seq: u64, reason: impl Into<String>) -> LinkError {
    LinkError::Invalid {
        seq,
        reason: reason.into(),
    }
}

/// `user:hub:<account>`.
#[must_use]
pub fn is_person(address: &str) -> bool {
    address
        .strip_prefix("user:hub:")
        .is_some_and(|id| !id.is_empty() && !id.contains(char::is_whitespace))
}

/// A peko's signing `did:key`.
#[must_use]
pub fn is_peko(address: &str) -> bool {
    address.starts_with("did:key:") && did_key_to_verifying_key(address).is_ok()
}

/// The hash the next link names as `prev`: base64url of SHA-256 over the
/// signed JWS.
#[must_use]
pub fn link_hash(link: &RosterLink) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(link.signed.as_bytes()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    member: RosterMember,
    /// The link that added them (this time).
    since: u64,
}

/// One group's roster: a chain whose every link was checked, and what it
/// folds to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    group: String,
    links: Vec<RosterLink>,
    hashes: Vec<String>,
    payloads: Vec<RosterPayload>,
    name: String,
    public: bool,
    /// `None` once an owner left a group with nobody else in it.
    owner: Option<String>,
    admins: BTreeSet<String>,
    members: BTreeMap<String, Entry>,
    revoked: BTreeSet<String>,
    link_uses: BTreeMap<String, u64>,
}

impl Roster {
    fn empty(group: &str) -> Self {
        Self {
            group: group.to_string(),
            links: Vec::new(),
            hashes: Vec::new(),
            payloads: Vec::new(),
            name: String::new(),
            public: false,
            owner: None,
            admins: BTreeSet::new(),
            members: BTreeMap::new(),
            revoked: BTreeSet::new(),
            link_uses: BTreeMap::new(),
        }
    }

    /// Fold `links` this computer already took (its own file): every
    /// signature and every rule is checked again, but not the signing
    /// computers' standing on their device lists, which was checked when
    /// each link was taken.
    ///
    /// # Errors
    ///
    /// A link is not what the chain allows there.
    pub fn replay(group: &str, links: &[RosterLink]) -> Result<Self, LinkError> {
        let mut roster = Self::empty(group);
        for link in links {
            roster.push(link.clone(), None)?;
        }
        Ok(roster)
    }

    /// Check `link` as the next link and apply it. `devices` says whether
    /// a person's signing computer is on their device list; `None` skips
    /// only that (a link already held).
    fn push(
        &mut self,
        link: RosterLink,
        devices: Option<&dyn Fn(&str, &str) -> SignerDevice>,
    ) -> Result<(), LinkError> {
        let seq = self.links.len() as u64;
        if self.links.len() >= MAX_LINKS {
            return Err(invalid(
                seq,
                format!("a roster has at most {MAX_LINKS} links"),
            ));
        }
        // Whose key signs.
        let key_of = match (&link.device, is_person(&link.by)) {
            (Some(device), true) => device.as_str(),
            (None, false) if is_peko(&link.by) => link.by.as_str(),
            (Some(_), false) => return Err(invalid(seq, "only a person's link names a computer")),
            (None, true) => return Err(invalid(seq, "a person's link names no computer")),
            (None, false) => return Err(invalid(seq, "its signer is neither a person nor a peko")),
        };
        let key = did_key_to_verifying_key(key_of)
            .map_err(|e| invalid(seq, format!("its signing key is not a did:key: {e}")))?;
        let (_, bytes) =
            jws_verify(&key, &link.signed).map_err(|e| invalid(seq, format!("signature: {e}")))?;
        let payload: RosterPayload =
            serde_json::from_slice(&bytes).map_err(|e| invalid(seq, format!("payload: {e}")))?;
        if payload.v != ROSTER_VERSION {
            return Err(invalid(seq, format!("version must be {ROSTER_VERSION:?}")));
        }
        if payload.group != self.group {
            return Err(invalid(seq, "names another group"));
        }
        if payload.by != link.by || payload.device != link.device {
            return Err(invalid(seq, "its signer is not the one it was signed as"));
        }
        if payload.seq != seq {
            return Err(invalid(seq, format!("says it is link {}", payload.seq)));
        }
        if payload.prev.as_ref() != self.hashes.last() {
            return Err(invalid(seq, "does not follow the link before it"));
        }
        if self
            .payloads
            .last()
            .is_some_and(|last| payload.at < last.at)
        {
            return Err(invalid(seq, "is dated before the link before it"));
        }
        // Whether the signer may do this here.
        self.may(&payload.by, &payload.op)
            .map_err(|reason| invalid(seq, reason))?;
        // A person's computer must be theirs.
        if let (Some(devices), Some(device)) = (devices, &payload.device) {
            match devices(&payload.by, device) {
                SignerDevice::On => {}
                SignerDevice::RemovedAt(removed) if payload.at <= removed => {}
                SignerDevice::RemovedAt(_) | SignerDevice::Never => {
                    return Err(LinkError::Device {
                        seq,
                        account: payload.by.clone(),
                    })
                }
                SignerDevice::ListNotHeld => {
                    return Err(LinkError::Wait {
                        account: payload.by.clone(),
                    })
                }
            }
        }
        self.apply(seq, &payload);
        self.hashes.push(link_hash(&link));
        self.links.push(link);
        self.payloads.push(payload);
        Ok(())
    }

    /// Whether `by` may sign `op` as the next link (D2 "who may").
    ///
    /// # Errors
    ///
    /// Why not, in words for whoever asked.
    pub fn may(&self, by: &str, op: &RosterOp) -> Result<(), String> {
        if self.links.is_empty() {
            let RosterOp::Create { owner, name, .. } = op else {
                return Err("the first link must create the group".into());
            };
            if owner.address != by {
                return Err("the owner must sign the link that creates the group".into());
            }
            if !is_person(by) && !is_peko(by) {
                return Err("an owner is a person on PekoHub or a peko".into());
            }
            return check_name(name);
        }
        let Some(rank) = self.rank(by) else {
            return Err(format!("{by} is not a member of the group"));
        };
        let manages = rank >= Rank::Admin;
        let managers = "only the group's owner or an admin";
        match op {
            RosterOp::Create { .. } => Err("only the first link creates the group".into()),
            RosterOp::Add { member, link } => {
                if !is_person(&member.address) && !is_peko(&member.address) {
                    return Err("a member is a person on PekoHub or a peko".into());
                }
                if self.members.contains_key(&member.address) {
                    return Err(format!("{} is already a member", member.address));
                }
                if link.as_ref().is_some_and(|n| self.revoked.contains(n)) {
                    return Err("that invite link no longer admits anyone".into());
                }
                // D6: in a public group any member adds a person.
                if manages || (self.public && is_person(&member.address)) {
                    Ok(())
                } else {
                    Err(format!("{managers} adds members"))
                }
            }
            RosterOp::Remove { member } => {
                if !manages {
                    return Err(format!("{managers} removes members"));
                }
                if member == by {
                    return Err("nobody removes themself; they leave".into());
                }
                if !self.members.contains_key(member) {
                    return Err(format!("{member} is not a member"));
                }
                if self.owner.as_deref() == Some(member.as_str()) {
                    return Err("the group's owner cannot be removed".into());
                }
                // ADR-133 D11.
                if self.admins.contains(member) && rank != Rank::Owner {
                    return Err("only the group's owner removes an admin".into());
                }
                Ok(())
            }
            RosterOp::Leave { successor } => {
                if rank != Rank::Owner {
                    return if successor.is_some() {
                        Err("only an owner who leaves names who takes the group over".into())
                    } else {
                        Ok(())
                    };
                }
                // D10: the longest-standing admin, else member.
                if *successor == self.successor() {
                    Ok(())
                } else {
                    Err(
                        "an owner who leaves hands the group to its longest-standing admin, \
                         else its longest-standing member"
                            .into(),
                    )
                }
            }
            RosterOp::Admin { member } => {
                if !manages {
                    return Err(format!("{managers} makes admins"));
                }
                if !self.members.contains_key(member) {
                    return Err(format!("{member} is not a member"));
                }
                if self.rank(member) != Some(Rank::Member) {
                    return Err(format!("{member} already manages the group"));
                }
                Ok(())
            }
            RosterOp::Unadmin { member } => {
                if !manages {
                    return Err(format!("{managers} unmakes admins"));
                }
                if !self.admins.contains(member) {
                    return Err(format!("{member} is not an admin"));
                }
                Ok(())
            }
            RosterOp::Rename { name } => {
                if !manages {
                    return Err(format!("{managers} renames the group"));
                }
                check_name(name)
            }
            RosterOp::Settings { .. } => {
                if manages {
                    Ok(())
                } else {
                    Err(format!("{managers} changes its settings"))
                }
            }
            RosterOp::Transfer { to } => {
                if rank != Rank::Owner {
                    return Err("only the group's owner hands it over".into());
                }
                if to == by || !self.members.contains_key(to) {
                    return Err("a group is handed to another of its members".into());
                }
                Ok(())
            }
        }
    }

    fn apply(&mut self, seq: u64, payload: &RosterPayload) {
        match &payload.op {
            RosterOp::Create {
                owner,
                name,
                public,
            } => {
                self.name.clone_from(name);
                self.public = *public;
                self.owner = Some(owner.address.clone());
                self.members.insert(
                    owner.address.clone(),
                    Entry {
                        member: owner.clone(),
                        since: seq,
                    },
                );
            }
            RosterOp::Add { member, link } => {
                self.members.insert(
                    member.address.clone(),
                    Entry {
                        member: member.clone(),
                        since: seq,
                    },
                );
                if let Some(nonce) = link {
                    *self.link_uses.entry(nonce.clone()).or_default() += 1;
                }
            }
            RosterOp::Remove { member } => {
                self.members.remove(member);
                self.admins.remove(member);
            }
            RosterOp::Leave { successor } => {
                self.members.remove(&payload.by);
                self.admins.remove(&payload.by);
                if self.owner.as_deref() == Some(payload.by.as_str()) {
                    self.owner.clone_from(successor);
                    if let Some(next) = successor {
                        self.admins.remove(next);
                    }
                }
            }
            RosterOp::Admin { member } => {
                self.admins.insert(member.clone());
            }
            RosterOp::Unadmin { member } => {
                self.admins.remove(member);
            }
            RosterOp::Rename { name } => self.name.clone_from(name),
            RosterOp::Settings { public, revoke } => {
                if let Some(public) = public {
                    self.public = *public;
                }
                self.revoked.extend(revoke.iter().cloned());
            }
            RosterOp::Transfer { to } => {
                self.owner = Some(to.clone());
                self.admins.remove(to);
            }
        }
    }

    /// Who takes the group over when its owner leaves (D10): the
    /// longest-standing admin, else the longest-standing member; `None`
    /// when the owner is alone.
    #[must_use]
    pub fn successor(&self) -> Option<String> {
        let others = || {
            self.members
                .iter()
                .filter(|(address, _)| self.owner.as_deref() != Some(address.as_str()))
        };
        others()
            .filter(|(address, _)| self.admins.contains(*address))
            .min_by_key(|(_, entry)| entry.since)
            .or_else(|| others().min_by_key(|(_, entry)| entry.since))
            .map(|(address, _)| address.clone())
    }

    /// `address`'s standing; `None` when not a member.
    #[must_use]
    pub fn rank(&self, address: &str) -> Option<Rank> {
        if !self.members.contains_key(address) {
            return None;
        }
        Some(if self.owner.as_deref() == Some(address) {
            Rank::Owner
        } else if self.admins.contains(address) {
            Rank::Admin
        } else {
            Rank::Member
        })
    }

    #[must_use]
    pub fn group(&self) -> &str {
        &self.group
    }

    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    #[must_use]
    pub fn public(&self) -> bool {
        self.public
    }

    #[must_use]
    pub fn owner(&self) -> Option<&str> {
        self.owner.as_deref()
    }

    pub fn admins(&self) -> impl Iterator<Item = &str> {
        self.admins.iter().map(String::as_str)
    }

    /// The members, by address.
    pub fn members(&self) -> impl Iterator<Item = &RosterMember> {
        self.members.values().map(|entry| &entry.member)
    }

    #[must_use]
    pub fn is_member(&self, address: &str) -> bool {
        self.members.contains_key(address)
    }

    /// Whether an invite link's nonce was revoked.
    #[must_use]
    pub fn link_revoked(&self, nonce: &str) -> bool {
        self.revoked.contains(nonce)
    }

    /// How many members an invite link admitted.
    #[must_use]
    pub fn link_uses(&self, nonce: &str) -> u64 {
        self.link_uses.get(nonce).copied().unwrap_or(0)
    }

    /// The nonces of the invite links that admitted someone.
    pub fn used_links(&self) -> impl Iterator<Item = &str> {
        self.link_uses.keys().map(String::as_str)
    }

    /// The links, oldest first.
    #[must_use]
    pub fn links(&self) -> &[RosterLink] {
        &self.links
    }

    /// What each link says, oldest first.
    #[must_use]
    pub fn payloads(&self) -> &[RosterPayload] {
        &self.payloads
    }

    /// Where the chain ends.
    #[must_use]
    pub fn head(&self) -> RosterHead {
        RosterHead {
            seq: (self.links.len() - 1) as u64,
            hash: self.hashes[self.hashes.len() - 1].clone(),
        }
    }

    /// The payload of the link `by` (on `device`, for a person) would
    /// sign next.
    #[must_use]
    pub fn next_payload(&self, by: &str, device: Option<&str>, op: RosterOp) -> RosterPayload {
        let now = chrono::Utc::now().timestamp();
        RosterPayload {
            v: ROSTER_VERSION.into(),
            group: self.group.clone(),
            seq: self.links.len() as u64,
            prev: self.hashes.last().cloned(),
            op,
            by: by.to_string(),
            device: device.map(str::to_owned),
            at: self.payloads.last().map_or(now, |last| now.max(last.at)),
        }
    }
}

fn check_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty()
        || name.chars().count() > MAX_NAME_CHARS
        || name.chars().any(char::is_control)
    {
        return Err(format!(
            "a group's name is 1 to {MAX_NAME_CHARS} characters, without control characters"
        ));
    }
    Ok(())
}

/// The payload of the link that creates `group`: `owner` signs it (on
/// `device`, for a person).
#[must_use]
pub fn create_payload(
    group: &str,
    owner: RosterMember,
    device: Option<&str>,
    name: &str,
    public: bool,
) -> RosterPayload {
    RosterPayload {
        v: ROSTER_VERSION.into(),
        group: group.to_string(),
        seq: 0,
        prev: None,
        by: owner.address.clone(),
        op: RosterOp::Create {
            owner,
            name: name.to_string(),
            public,
        },
        device: device.map(str::to_owned),
        at: chrono::Utc::now().timestamp(),
    }
}

/// Sign `payload` with `key`: a person's computer's key, or a peko's own.
#[must_use]
pub fn sign_link(key: &SigningKey, payload: &RosterPayload) -> RosterLink {
    RosterLink {
        by: payload.by.clone(),
        device: payload.device.clone(),
        signed: jws_sign(
            key,
            &serde_json::to_vec(payload).expect("a roster payload serializes"),
        ),
    }
}

/// What this computer holds of a group before a chain is offered.
#[derive(Debug, Clone, Copy)]
pub enum Held<'a> {
    /// Nothing: the group is not here.
    Nothing,
    /// The group, without a chain (made before chains): the owner this
    /// copy records (a canonical address), the signing key this copy's
    /// registry holds for that owner when it is a peko, and the computer
    /// this copy knows as the group's home.
    Legacy {
        owner: &'a str,
        owner_key: Option<&'a str>,
        home: Option<&'a str>,
    },
    /// The group, with this chain.
    Chain(&'a Roster),
}

/// What became of an offered chain.
#[derive(Debug, Clone)]
pub enum ChainVerdict {
    /// It passed and says more than this computer held: store it.
    /// `dropped` are the held links it replaces (a fork this computer's
    /// branch lost), oldest first; empty when it only extends.
    Taken {
        roster: Box<Roster>,
        dropped: Vec<RosterLink>,
    },
    /// Nothing this computer does not already hold.
    Unchanged,
    /// A fork the held chain wins: nothing changes here, and the sender
    /// is told this chain so it can try again on it.
    Lost,
    /// A signer's device list is not held here: the list is asked for
    /// and the chain again once it arrives. Nothing is stored.
    Wait { account: String },
    /// Refused, in a way an honest computer can cause: a signing computer
    /// is not on its signer's device list as held here (the list may lag;
    /// it is asked for again).
    Refused { account: String, reason: String },
    /// Refused, and logged at Security severity: a link that is not what
    /// the chain allows, or a chain that would replace what this
    /// computer holds.
    Forged(String),
}

/// ADR-149 D2: whether `offered`, a roster chain of `group` from its
/// first link that the computer `from` handed over, is taken by this
/// computer. This is the only way a roster chain, or more of one, gets
/// in: an invitation's chain, a member's catch-up, and a link this
/// computer signs itself all pass through here. The caller has already
/// checked the envelope (sealed to this computer, signed by `from`).
///
/// `devices(account, computer)` says whether a computer is on a person's
/// device list as this computer holds it.
///
/// A chain is taken only when **all** of these hold:
///
/// 1. It has a first link and no more than [`MAX_LINKS`].
/// 2. **A held chain's first link stands.** If this computer holds a
///    chain for the group, the offered first link is that same link,
///    byte for byte. A chain from another first link is never taken,
///    whoever signed it.
/// 3. **A group held without a chain keeps its owner and its home** (a
///    group made before chains, D9). Its chain is taken once, and only
///    when that copy knows a home for the group, the computer that hands
///    the chain over is that home, and the first link names the owner
///    this copy records:
///    - a **person** owner (`user:hub:<account>`): the first link names
///      that account and was signed on the home computer;
///    - a **peko** owner: the first link names, and is signed by, the
///      signing key this copy's registry already holds for that peko
///      (`owner_key`), and names no computer. A copy that holds no key
///      for its owner takes no chain.
///
///    A chain from PekoHub's copy never passes this rule (PekoHub is not
///    a computer, so it is nobody's home): a group held without a chain
///    gets its chain from its home, or not at all.
/// 4. Links this computer already holds (the common start of both
///    chains) are not checked again. Every link after them must be, in
///    order, all of:
///    a. signed: a valid JWS by the key of `device` (a person's link) or
///       of `by` (a peko's), over a payload that names this group, this
///       `seq`, the same `by` and `device`, and the hash of the link
///       before it as `prev`;
///    b. dated no earlier than the link before it;
///    c. allowed: the signer may sign that op at that point of the chain
///       ([`Roster::may`]): the owner anything; an admin `add`, `remove`
///       (never the owner, and an admin only by the owner), `admin`,
///       `unadmin`, `rename`, `settings`; any member their own `leave`,
///       and in a public group the `add` of a person; `transfer` the
///       owner only; an owner's `leave` names the successor D10 gives;
///    d. for a person's link, signed on a computer that is on the
///       signer's device list, or was when the link is dated. When this
///       computer does not hold that list the chain waits
///       ([`ChainVerdict::Wait`]); there is no first-contact allowance.
/// 5. **It extends, or validly forks, what is held.** If the held chain
///    is the start of the offered one, the rest is appended. If the
///    offered chain is the start of the held one, nothing changes. If
///    they part at some `seq`, the two links there are a fork. A link
///    signed on a computer that is still on its signer's device list
///    beats one that is not; then the one whose signer ranks higher wins
///    (owner, then admin, then member), a signer's rank being the lower
///    of what they had at that point and what the *other* chain leaves
///    them at its end, so nobody signs over a chain that demoted or
///    removed them with the standing they had before; then the one with
///    the lower hash. The offered chain
///    replaces the held links from that `seq` only when its link wins;
///    otherwise the held chain stays ([`ChainVerdict::Lost`]).
///
/// Whether this computer then *joins* a group it did not hold is not
/// decided here: the caller does that only for a group its own person
/// accepted or asked for, and only when the chain names them a member.
pub fn accept_roster_links(
    group: &str,
    held: Held<'_>,
    from: &str,
    offered: &[RosterLink],
    devices: &dyn Fn(&str, &str) -> SignerDevice,
) -> ChainVerdict {
    // 1. A chain, within the limit.
    if offered.is_empty() {
        return ChainVerdict::Forged("an empty roster chain".into());
    }
    if offered.len() > MAX_LINKS {
        return ChainVerdict::Forged(format!("a roster chain of over {MAX_LINKS} links"));
    }
    let empty: &[RosterLink] = &[];
    let held_links = match held {
        Held::Chain(roster) => roster.links(),
        _ => empty,
    };
    // 2. A held chain's first link stands.
    if let Some(first) = held_links.first() {
        if *first != offered[0] {
            return ChainVerdict::Forged(
                "its first link is not the first link of the chain held here".into(),
            );
        }
    }
    // 4. What both chains start with is held already.
    let common = held_links
        .iter()
        .zip(offered)
        .take_while(|(held, offered)| held == offered)
        .count();
    if common == offered.len() {
        // 5. Nothing more than is held.
        return ChainVerdict::Unchanged;
    }
    let mut roster = match Roster::replay(group, &held_links[..common]) {
        Ok(roster) => roster,
        Err(e) => return ChainVerdict::Forged(format!("the chain held here does not fold: {e:?}")),
    };
    let before_fork = roster.clone();
    // 4a–4d. Every link not held, in order.
    for link in &offered[common..] {
        match roster.push(link.clone(), Some(devices)) {
            Ok(()) => {}
            Err(LinkError::Wait { account }) => return ChainVerdict::Wait { account },
            Err(LinkError::Device { seq, account }) => {
                return ChainVerdict::Refused {
                    reason: format!(
                        "link {seq} was not signed on a computer of {account}'s device list"
                    ),
                    account,
                }
            }
            Err(LinkError::Invalid { seq, reason }) => {
                return ChainVerdict::Forged(format!("link {seq}: {reason}"))
            }
        }
    }
    // 3. A group held without a chain keeps its owner and its home.
    if let Held::Legacy {
        owner,
        owner_key,
        home,
    } = held
    {
        if let Err(why) = legacy_chain_allowed(&roster.payloads()[0], owner, owner_key, home, from)
        {
            return ChainVerdict::Forged(why.into());
        }
    }
    // 5. It extends what is held, or forks it.
    if common == held_links.len() {
        return ChainVerdict::Taken {
            roster: Box::new(roster),
            dropped: Vec::new(),
        };
    }
    let Held::Chain(held) = held else {
        unreachable!("only a held chain has links")
    };
    let (ours, theirs) = (&held.payloads()[common], &roster.payloads()[common]);
    // What a fork link weighs: whether its computer is still its
    // signer's, then its signer's standing, then the lower hash. The
    // standing is the lower of what the signer had where the chains part
    // and what the other chain leaves them at its end, so someone the
    // other chain has since demoted, removed or taken ownership from
    // cannot sign over it with the standing they used to have. A link
    // signed on a computer since taken off its signer's device list
    // stands where it is held but wins no fork.
    let current = |link: &RosterPayload| match &link.device {
        Some(device) => matches!(devices(&link.by, device), SignerDevice::On),
        None => true,
    };
    let standing = |link: &RosterPayload, other: &Roster| {
        (
            current(link),
            before_fork.rank(&link.by).min(other.rank(&link.by)),
        )
    };
    let offered_wins = match standing(theirs, held).cmp(&standing(ours, &roster)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Less => false,
        std::cmp::Ordering::Equal => roster.hashes[common] < held.hashes[common],
    };
    if offered_wins {
        ChainVerdict::Taken {
            dropped: held.links()[common..].to_vec(),
            roster: Box::new(roster),
        }
    } else {
        ChainVerdict::Lost
    }
}

/// ADR-149 D9, rule 3 of [`accept_roster_links`]: whether `first`, the
/// first link of a chain that already passed every signature and rule,
/// may become the chain of a group this computer holds without one.
/// `owner` is the owner this copy records, `owner_key` the signing key
/// its registry holds for a peko owner, `home` the computer it knows as
/// the group's home, `from` the computer that hands the chain over.
///
/// # Errors
///
/// Why not. Every refusal is logged at Security severity by the caller.
pub fn legacy_chain_allowed(
    first: &RosterPayload,
    owner: &str,
    owner_key: Option<&str>,
    home: Option<&str>,
    from: &str,
) -> Result<(), &'static str> {
    const OWNER: &str = "it names another owner than the group has on this computer";
    const HOME: &str = "it does not come from the computer this group's roster comes from";
    let RosterOp::Create { owner: named, .. } = &first.op else {
        return Err("its first link does not create the group");
    };
    // The link's signer is its owner (`Roster::may`), so `first.by` is
    // `named.address` and the signature was checked against that key (a
    // peko's) or against `first.device` (a person's computer).
    if first.by != named.address {
        return Err(OWNER);
    }
    // The owner this copy records, and no other.
    if is_person(owner) {
        if named.address != owner {
            return Err(OWNER);
        }
    } else {
        // A peko: the key this copy already holds for it.
        let Some(key) = owner_key.filter(|key| is_peko(key)) else {
            return Err(OWNER);
        };
        if is_person(&named.address) || named.address != key || first.device.is_some() {
            return Err(OWNER);
        }
    }
    // The home is known, and it is the computer handing the chain over.
    let Some(home) = home else {
        return Err(HOME);
    };
    if from != home {
        return Err(HOME);
    }
    // A person's first link was signed on the home computer.
    if is_person(owner) && first.device.as_deref() != Some(home) {
        return Err(HOME);
    }
    Ok(())
}

/// Version tag of an invite link a chain-backed group's owner or admin
/// signs (ADR-149 D6).
pub const INVITE_LINK_VERSION: &str = "peko-group-invite/2";

/// An invite link to a chain-backed group (ADR-149 D6): a compact JWS by
/// the owner or an admin (`by`), on a person's computer (`device`) or
/// with a peko's own key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteLinkToken {
    pub v: String,
    /// The group's PekoHub ID.
    pub g: String,
    /// The group's channel id: the `group` of its roster chain.
    pub c: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    /// The nonce an `add` it admitted names, and a `settings` link revokes.
    pub n: String,
    pub exp: i64,
    /// How many members it may admit; absent for no limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uses: Option<u64>,
}

/// What an invite link says, read without checking it.
#[must_use]
pub fn peek_invite_link(compact: &str) -> Option<InviteLinkToken> {
    let segment = compact.split('.').nth(1)?;
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(segment).ok()?).ok()
}

/// Sign an invite link with `key`: the computer's (`token.device`) or the
/// peko's (`token.by`).
#[must_use]
pub fn sign_invite_link(key: &SigningKey, token: &InviteLinkToken) -> String {
    jws_sign(
        key,
        &serde_json::to_vec(token).expect("an invite link serializes"),
    )
}

/// ADR-149 D6: whether the invite link `compact` admits one more member
/// to the group of `roster`, judged by the chain alone. Returns its
/// nonce, which the `add` it admits must name.
///
/// It admits only when **all** of these hold:
///
/// 1. it is a JWS by the key of `device` (a person's link) or of `by` (a
///    peko's), with version [`INVITE_LINK_VERSION`], naming this group's
///    channel;
/// 2. `by` is the group's owner or an admin **now**, by the chain: a link
///    signed by someone since demoted or removed admits nobody;
/// 3. a person's link was signed on a computer that is on their device
///    list as this computer holds it (strict: without the list, nobody
///    is admitted);
/// 4. it has not expired;
/// 5. the chain has not revoked its nonce (`settings`);
/// 6. the chain's `add` links name its nonce fewer times than `uses`.
///
/// # Errors
///
/// Why not, in words for whoever asked.
pub fn link_admits(
    roster: &Roster,
    compact: &str,
    now: i64,
    devices: &dyn Fn(&str, &str) -> SignerDevice,
) -> Result<String, String> {
    let claimed = peek_invite_link(compact).ok_or("that is not an invite link to this group")?;
    let key_of = match (&claimed.device, is_person(&claimed.by)) {
        (Some(device), true) => device.as_str(),
        (None, false) if is_peko(&claimed.by) => claimed.by.as_str(),
        _ => return Err("that invite link names no signer".into()),
    };
    let key = did_key_to_verifying_key(key_of).map_err(|e| format!("invite link signer: {e}"))?;
    let (_, bytes) =
        jws_verify(&key, compact).map_err(|e| format!("invite link signature: {e}"))?;
    let token: InviteLinkToken =
        serde_json::from_slice(&bytes).map_err(|e| format!("invite link: {e}"))?;
    if token.v != INVITE_LINK_VERSION || token.c != roster.group() {
        return Err("that is not an invite link to this group".into());
    }
    if roster.rank(&token.by).is_none_or(|rank| rank < Rank::Admin) {
        return Err("whoever made that invite link no longer manages the group".into());
    }
    if let Some(device) = &token.device {
        if devices(&token.by, device) != SignerDevice::On {
            return Err(
                "that invite link was not made on a computer of its maker's device list".into(),
            );
        }
    }
    if token.exp <= now {
        return Err("that invite link has expired".into());
    }
    if roster.link_revoked(&token.n) {
        return Err("that invite link no longer admits anyone".into());
    }
    if token
        .uses
        .is_some_and(|uses| roster.link_uses(&token.n) >= uses)
    {
        return Err("that invite link has admitted everyone it could".into());
    }
    Ok(token.n)
}

/// ADR-149 D6: whether `joiner` (a person's `user:hub:<account>` or a
/// peko's signing `did:key`), who asked to join with `invite` or without
/// one, is let in, judged by the chain this computer holds and nothing
/// else. PekoHub relaying the request says nothing: it is not asked
/// whether the link is good or the group public.
///
/// - Someone already on the chain is in: `Ok(None)`, and no link is signed.
/// - With an invite link: only when [`link_admits`] passes it; the nonce
///   comes back for the `add`.
/// - Without one: only when the chain says the group is public.
///
/// Whether anyone on this computer may then sign the `add` is
/// [`Roster::may`]'s to say.
///
/// # Errors
///
/// Why not, in words for whoever asked.
pub fn join_admission(
    roster: &Roster,
    joiner: &str,
    invite: Option<&str>,
    now: i64,
    devices: &dyn Fn(&str, &str) -> SignerDevice,
) -> Result<Option<String>, String> {
    if !is_person(joiner) && !is_peko(joiner) {
        return Err("only a person on PekoHub or a peko asks to join".into());
    }
    if roster.is_member(joiner) {
        return Ok(None);
    }
    match invite {
        Some(compact) => link_admits(roster, compact, now, devices).map(Some),
        None if roster.public() => Ok(None),
        None => Err("the group is not public, and no invite link was given".into()),
    }
}

/// Short words for a link, for logs: `add user:hub:… by user:hub:…`.
#[must_use]
pub fn describe(payload: &RosterPayload) -> String {
    let what = match &payload.op {
        RosterOp::Add { member, .. } => member.address.clone(),
        RosterOp::Remove { member } | RosterOp::Admin { member } | RosterOp::Unadmin { member } => {
            member.clone()
        }
        RosterOp::Transfer { to } => to.clone(),
        RosterOp::Create { name, .. } | RosterOp::Rename { name } => name.clone(),
        RosterOp::Leave { .. } | RosterOp::Settings { .. } => String::new(),
    };
    format!("{} {what} by {}", payload.op.name(), payload.by).replace("  ", " ")
}

#[cfg(test)]
#[path = "roster_chain_tests.rs"]
mod tests;
