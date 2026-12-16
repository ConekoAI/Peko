//! A group's posts prove their author, so any member's computer can pass
//! them on, and members bring each other up to date (ADR-150 D3–D5). A
//! child module of `tunnel_channel_port` so it shares the port's store
//! and tunnel context.
//!
//! - **Proof (D3).** Each new group post is signed over
//!   [`peko_protocol::channel::canonical_post_bytes`]: a person's by the
//!   key of the computer it was written on, a peko's by the peko's own
//!   key. [`RuntimePostProver`] signs as the store appends
//!   ([`peko_channel::PostProver`]).
//! - **Catching up (D5).** A member's computer tells another what it
//!   holds of a group (`tunnel_group_heads`); the other answers with the
//!   proven posts the first lacks (`tunnel_group_posts`), in pages.
//! - **Acceptance.** A post that arrives from a computer that is not its
//!   author's is taken only by
//!   [`TunnelChannelPort::accept_forwarded_post`].
//!
//! Posts written before this (no `from`, no `proof`) are never passed on:
//! they reach a copy from their author's computer or the group's home, as
//! before.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use ed25519_dalek::{Signature, Signer, SigningKey};
use peko_channel::{
    ChannelId, ChannelPort, ChannelStore, ConversationKind, DeviceHead, PostProver,
};
use peko_protocol::channel::{canonical_post_bytes, post_body_bytes, ChannelEvent};
use peko_subject::{ActorRef, PrincipalId};
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use super::TunnelChannelPort;
use crate::tunnel::cross_runtime_channel::CrossRuntimeChannelCtx;
use crate::tunnel::did_key::did_key_to_verifying_key;
use crate::tunnel::roster_chain::{is_person, Roster, SignerDevice};
use crate::tunnel::tunnel_channel_signature::{jws_sign, jws_verify};
use crate::tunnel::TunnelMessage;

/// Version tag of a heads statement.
pub const GROUP_HEADS_VERSION: &str = "peko-group-heads/1";
/// Version tag of a posts statement.
pub const GROUP_POSTS_VERSION: &str = "peko-group-posts/1";
/// A statement older than this is not believed.
const FRESH_FOR_SECS: i64 = 300;
/// One computer is told this computer's heads for one group at most this
/// often, whatever asks for it (a link coming up, PekoHub saying it is
/// back, the group being opened).
pub const HEADS_EVERY: Duration = Duration::from_mins(1);
/// While the engine runs, every group is caught up at least this often.
pub const CATCH_UP_EVERY: Duration = Duration::from_hours(1);
/// Most posts in one `tunnel_group_posts`.
pub const POSTS_PAGE: usize = 50;
/// About the most bytes of posts in one `tunnel_group_posts`.
pub const POSTS_PAGE_BYTES: usize = 256 * 1024;
/// Heads one computer is answered a minute.
const ANSWERS_PER_MINUTE: usize = 120;

/// What a `tunnel_group_heads` frame signs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupHeadsStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient_runtime_id: String,
    pub channel_id: String,
    /// What the sender holds, per writing device.
    pub heads: Vec<DeviceHead>,
    /// The sender asks for the recipient's heads too.
    pub want: bool,
    /// ADR-150 D2: where the sender's roster chain of the group ends,
    /// when it holds one. A recipient whose chain ends elsewhere hands
    /// its own over (`tunnel_group_roster`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub roster: Option<peko_protocol::channel::RosterHead>,
    pub iat: i64,
}

/// What a `tunnel_group_posts` frame signs.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GroupPostsStatement {
    pub v: String,
    pub runtime_id: String,
    pub recipient_runtime_id: String,
    pub channel_id: String,
    /// Posts the recipient lacks, oldest first, each with its proof.
    pub posts: Vec<ChannelEvent>,
    /// The sender holds more the recipient lacks.
    pub more: bool,
    pub iat: i64,
}

/// Sign `post`'s author proof with `key` (ADR-150 D3): a detached
/// Ed25519 signature over its canonical bytes, base64url. `None` when
/// `post` is not a post with a `msg_id` and a `from`.
#[must_use]
pub fn sign_post_proof(key: &SigningKey, post: &ChannelEvent, author: &str) -> Option<String> {
    let bytes = canonical_post_bytes(post, author)?;
    Some(URL_SAFE_NO_PAD.encode(key.sign(&bytes).to_bytes()))
}

/// Whether `post`'s proof is `signer`'s (a `did:key`) signature over its
/// canonical bytes with `author` as its canonical author.
#[must_use]
pub fn verify_post_proof(signer: &str, post: &ChannelEvent, author: &str) -> bool {
    let (Some(proof), Some(bytes)) = (post.proof(), canonical_post_bytes(post, author)) else {
        return false;
    };
    let Ok(key) = did_key_to_verifying_key(signer) else {
        return false;
    };
    let Some(signature) = URL_SAFE_NO_PAD
        .decode(proof)
        .ok()
        .and_then(|bytes| Signature::from_slice(&bytes).ok())
    else {
        return false;
    };
    key.verify_strict(&bytes, &signature).is_ok()
}

/// Signs each new group post as the store appends it: a peko's post with
/// the peko's key, this computer's own person's post with the runtime
/// key. Anyone else's post written here (a visitor's, a person's without
/// a PekoHub account) gets no proof.
pub(super) struct RuntimePostProver {
    pub(super) store: Weak<ChannelStore>,
    pub(super) ctx: Arc<CrossRuntimeChannelCtx>,
}

#[async_trait::async_trait]
impl PostProver for RuntimePostProver {
    fn device(&self) -> String {
        self.ctx.caller_runtime_id.clone()
    }

    async fn prove(&self, post: &ChannelEvent) -> Option<String> {
        let store = self.store.upgrade()?;
        let ChannelEvent::Posted { author, .. } = post else {
            return None;
        };
        let subject = author.parse::<ActorRef>().ok()?;
        match &subject {
            ActorRef::Principal(id) => {
                let pid = PrincipalId::from_did(id);
                let did = self.ctx.principal_keys.did_for_principal(&pid).await?;
                let key = self.ctx.principal_keys.signing_key_for_did(&did).await?;
                sign_post_proof(&key, post, &did)
            }
            ActorRef::User(_) => {
                let actor = store.actor_info(&subject).await;
                // Only the person of this computer: its key is on their
                // device list.
                actor.local_id.as_ref()?;
                let account = actor.hub_address()?;
                sign_post_proof(&self.ctx.signing_key, post, &account)
            }
            _ => None,
        }
    }
}

/// Whose proof a post must carry, as this computer's own roster says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ProofAuthor {
    /// A person, by PekoHub address (`user:hub:<account>`): signed by a
    /// computer on their device list.
    Person(String),
    /// A peko, by the signing DID this computer's roster holds for it.
    Peko(String),
}

impl ProofAuthor {
    /// The author's canonical name in the signed bytes.
    pub(crate) fn canonical(&self) -> &str {
        match self {
            Self::Person(account) => account,
            Self::Peko(did) => did,
        }
    }
}

/// What became of a post another member's computer handed over.
#[derive(Debug, Clone)]
pub(crate) enum Forwarded {
    /// It passed: store it (unsigned fields removed).
    Accept(Box<ChannelEvent>),
    /// This copy already holds exactly this post.
    Held,
    /// Its author's device list is not held: asked for; the post is not
    /// stored and is asked for again once the list is here.
    Later { account: String },
    /// Refused; nothing an honest member would not also be refused for
    /// (a roster that lags, a device since removed).
    Refused(&'static str),
    /// Refused, and logged at Security severity: a proof that does not
    /// verify, or a second, different post under a `(device, n)` or a
    /// `msg_id` this copy already holds.
    Forged(String),
}

/// Limits and what waits, for catching up.
#[derive(Default)]
pub(super) struct GroupSync {
    /// When each `(computer, group)` was last told this copy's heads.
    told: Mutex<HashMap<(String, String), Instant>>,
    /// When each computer's heads were answered, this last minute.
    answered: Mutex<HashMap<String, VecDeque<Instant>>>,
    /// Posts held back for an author's device list: by account, the
    /// `(computer, group)` to ask again once it is here.
    waiting: Mutex<HashMap<String, HashSet<(String, String)>>>,
    /// Posts this copy holds without their proof (they came the way
    /// posts came before proofs) that another copy offered with one: by
    /// group, each writing device's counts. Told with this copy's heads,
    /// so they are not offered again at every catch-up.
    held_unproven: Mutex<HashMap<String, BTreeMap<String, BTreeSet<u64>>>>,
}

impl TunnelChannelPort {
    /// Whether `runtime` is a computer of a current member of `channel`
    /// as this copy's roster has it. A person's computer counts once it
    /// is on their device list (or the list is not held yet: the rule
    /// live posts are sent by, [`Self::routes_allowed`]).
    pub(crate) async fn is_member_computer(&self, channel: &ChannelId, runtime: &str) -> bool {
        // ADR-150 D2: a chain-backed group's members are its chain's.
        if let Some(roster) = self.roster(channel).await {
            return self.chain_member_computer(channel, &roster, runtime).await;
        }
        let Ok(rows) = self.local.list_remote_members(channel).await else {
            return false;
        };
        rows.iter().any(|m| m.runtime_id == runtime) && self.routes_allowed(channel, runtime).await
    }

    /// The other computers `channel`'s members are on.
    pub(super) async fn member_computers(&self, channel: &ChannelId, me: &str) -> Vec<String> {
        let Ok(rows) = self.local.list_remote_members(channel).await else {
            return Vec::new();
        };
        let mut out: Vec<String> = Vec::new();
        for row in rows {
            if row.runtime_id != me && !out.contains(&row.runtime_id) {
                out.push(row.runtime_id);
            }
        }
        out
    }

    pub(super) async fn is_group(&self, channel: &ChannelId) -> bool {
        matches!(
            self.local.conversation_kind(channel).await,
            Ok(ConversationKind::Group)
        )
    }

    /// Whose proof a post by `author` in `channel` must carry: `author`
    /// must be a current member on this computer's roster, and a peko's
    /// key is the one that roster holds, never one the sender supplies.
    pub(crate) async fn proof_author(
        &self,
        channel: &ChannelId,
        author: &str,
    ) -> Result<ProofAuthor, &'static str> {
        let subject = author
            .parse::<ActorRef>()
            .map_err(|_| "its author is not an actor address")?;
        let actor = self.local.actor_info(&subject).await;
        // ADR-150 D2: a chain-backed group's members are its chain's,
        // and a peko's key is the one its `add` link names.
        if let Some(roster) = self.roster(channel).await {
            let address = self
                .roster_address(Some(&roster), &subject)
                .await
                .filter(|a| roster.is_member(a))
                .ok_or("its author is not a member of the group")?;
            return Ok(if actor.kind == "user" {
                ProofAuthor::Person(address)
            } else {
                ProofAuthor::Peko(address)
            });
        }
        let mut member = false;
        for m in self
            .list_members(channel)
            .await
            .map_err(|_| "this copy has no roster")?
        {
            if self.local.actor_info(&m).await.identity_key == actor.identity_key {
                member = true;
                break;
            }
        }
        if !member {
            return Err("its author is not a member of the group");
        }
        match actor.kind.as_str() {
            "user" => actor
                .hub_address()
                .map(ProofAuthor::Person)
                .ok_or("its author has no PekoHub account"),
            "principal" => {
                // The key the roster routes this peko by.
                let rows = self
                    .local
                    .list_remote_members(channel)
                    .await
                    .map_err(|_| "this copy has no roster")?;
                for row in rows
                    .iter()
                    .filter(|r| r.principal_id.starts_with("did:key:"))
                {
                    let known = self
                        .local
                        .actor_info(&ActorRef::Principal(row.principal_id.clone().into()))
                        .await;
                    if known.identity_key == actor.identity_key {
                        return Ok(ProofAuthor::Peko(row.principal_id.clone()));
                    }
                }
                // A peko hosted here: the key this computer registered.
                if actor.local_id.is_some() {
                    if let Some(did) = self
                        .local
                        .signing_did_of(&subject)
                        .filter(|did| did.starts_with("did:key:"))
                    {
                        return Ok(ProofAuthor::Peko(did));
                    }
                }
                Err("this copy's roster holds no key for its author")
            }
            _ => Err("its author is neither a person nor a peko"),
        }
    }

    /// ADR-111 D5, strict: whether `device` is a computer on `person`'s
    /// device list. `None` when this computer does not hold that list:
    /// there is no first-contact allowance here, unlike
    /// [`Self::person_route_allowed`].
    pub(crate) fn person_device_strict(&self, person: &str, device: &str) -> Option<bool> {
        use crate::security::device_list::DeviceKind;
        let list = self.device_lists.get()?.list(person)?;
        Some(list.device_of(device) == Some(DeviceKind::Computer))
    }

    /// Ask PekoHub for `person`'s device list, at most once a minute.
    pub(super) async fn ask_device_list(&self, person: &str) {
        let due = {
            let mut asked = self.lists_asked.lock().unwrap();
            let due = asked
                .get(person)
                .is_none_or(|at| at.elapsed() > Duration::from_mins(1));
            if due {
                asked.insert(person.to_string(), Instant::now());
            }
            due
        };
        if !due {
            return;
        }
        let handle = match self.ctx.read().await.clone() {
            Some(ctx) => ctx.tunnel.read().await.clone(),
            None => None,
        };
        if let Some(handle) = handle {
            let _ = handle.send(TunnelMessage::DeviceListRequest {
                request_id: format!("devices_{}", uuid::Uuid::new_v4().simple()),
                account: person.to_string(),
                after: None,
            });
        }
    }

    /// ADR-150 D3: whether a post of group `channel` that the computer
    /// `forwarder` handed over, and that `forwarder` did not write, is
    /// taken into this copy. This is the only way such a post gets in.
    /// The caller has already checked the envelope: sealed to this
    /// computer and signed by `forwarder`'s runtime key.
    ///
    /// A post is accepted only when **all** of these hold:
    ///
    /// 1. It is a post of `channel`, which is a group here, and carries a
    ///    `msg_id`, a `from { device, n }` and a `proof`. A post without
    ///    a proof is never taken from anyone but its author's computer or
    ///    the group's home (the paths that existed before proofs).
    /// 2. `forwarder` is a computer of a current member of the group on
    ///    this copy's roster ([`Self::is_member_computer`]).
    /// 3. The post's author is a current member on this copy's roster.
    /// 4. A **person's** post: `from.device` is a computer on that
    ///    person's signed device list, and this computer holds the list.
    ///    When it does not, the post is not stored: the list is asked
    ///    for, and the post again once it arrives ([`Forwarded::Later`]).
    ///    There is no first-contact allowance.
    /// 5. A **peko's** post: the key is the peko's own, as this copy's
    ///    roster holds it; a key the forwarder supplies is never used.
    /// 6. The proof is that key's signature over the post's canonical
    ///    bytes (`from.device`'s key for a person, the peko's for a peko).
    /// 7. This copy holds no different post as `from.device`'s `n`-th,
    ///    and none under the same `msg_id`. A different one is refused
    ///    and logged at Security severity ([`Forwarded::Forged`]); the
    ///    same one is ignored ([`Forwarded::Held`]).
    ///
    /// What is accepted comes back without the fields the proof does not
    /// sign (`via`, each file's `path`), to be stored as a post that
    /// arrived directly is.
    pub(crate) async fn accept_forwarded_post(
        &self,
        channel: &ChannelId,
        forwarder: &str,
        post: &ChannelEvent,
    ) -> Forwarded {
        // 1. A proven post of this group.
        let ChannelEvent::Posted {
            channel: inner,
            author,
            msg_id: Some(msg_id),
            from: Some(from),
            proof: Some(_),
            ..
        } = post
        else {
            return Forwarded::Refused("it is not a post with an author proof");
        };
        if inner != channel || !self.is_group(channel).await {
            return Forwarded::Refused("it is not a post of a group held here");
        }
        // 2. From a member's computer.
        if !self.is_member_computer(channel, forwarder).await {
            return Forwarded::Refused("the computer that sent it is not a member's");
        }
        // 3. By a member.
        let proof_author = match self.proof_author(channel, author).await {
            Ok(proof_author) => proof_author,
            Err(why) => return Forwarded::Refused(why),
        };
        // 4, 5. Whose key signed it.
        let signer = match &proof_author {
            ProofAuthor::Person(account) => {
                match self.person_device_strict(account, &from.device) {
                    Some(true) => from.device.clone(),
                    Some(false) => {
                        return Forwarded::Refused(
                            "it was not written on a computer of its author's device list",
                        )
                    }
                    None => {
                        self.ask_device_list(account).await;
                        return Forwarded::Later {
                            account: account.clone(),
                        };
                    }
                }
            }
            ProofAuthor::Peko(did) => did.clone(),
        };
        // 6. The proof.
        if !verify_post_proof(&signer, post, proof_author.canonical()) {
            return Forwarded::Forged(format!(
                "the author proof of {msg_id} does not verify for {}",
                proof_author.canonical()
            ));
        }
        // 7. Nothing else held in its place. A copy that cannot be read
        // takes nothing.
        match self
            .local
            .post_from_device(channel, &from.device, from.n)
            .await
        {
            Ok(None) => {}
            Ok(Some(held)) => {
                return if self.same_post(channel, &held, post, &proof_author).await {
                    Forwarded::Held
                } else {
                    Forwarded::Forged(format!(
                        "{} wrote two different posts as its number {} in this group",
                        from.device, from.n
                    ))
                };
            }
            Err(_) => return Forwarded::Refused("this copy could not be read"),
        }
        match self.local.post_by_id(channel, msg_id).await {
            Ok(None) => {}
            Ok(Some(held)) => {
                return if self.same_post(channel, &held, post, &proof_author).await {
                    Forwarded::Held
                } else {
                    Forwarded::Forged(format!(
                        "a different post is held here under the id {msg_id}"
                    ))
                };
            }
            Err(_) => return Forwarded::Refused("this copy could not be read"),
        }
        let mut accepted = post.clone();
        if let ChannelEvent::Posted {
            via, attachments, ..
        } = &mut accepted
        {
            *via = None;
            for file in attachments {
                file.path.clear();
            }
        }
        Forwarded::Accept(Box::new(accepted))
    }

    /// Whether `held` (this copy's) and `offered` are one post: the same
    /// author, the same signed content, and the same `from` when this
    /// copy holds one.
    async fn same_post(
        &self,
        channel: &ChannelId,
        held: &ChannelEvent,
        offered: &ChannelEvent,
        author: &ProofAuthor,
    ) -> bool {
        let ChannelEvent::Posted {
            author: held_author,
            ..
        } = held
        else {
            return false;
        };
        if self.proof_author(channel, held_author).await.as_ref() != Ok(author) {
            return false;
        }
        if held.post_from().is_some() && held.post_from() != offered.post_from() {
            return false;
        }
        let name = author.canonical();
        post_body_bytes(held, name).is_some()
            && post_body_bytes(held, name) == post_body_bytes(offered, name)
    }

    /// A proven post that arrived from its author's own computer, by the
    /// path that existed before proofs (which has already admitted it):
    /// its `from` and `proof` are kept only when they check out, so this
    /// copy never passes on a proof others would refuse. Otherwise the
    /// post is kept without them, as a post written before proofs is.
    /// Returns the post, and what to log at Security severity if its
    /// `(device, n)` was already another post's.
    pub(crate) async fn checked_direct_post(
        &self,
        channel: &ChannelId,
        source_runtime: &str,
        source_author: &str,
        mut post: ChannelEvent,
    ) -> (ChannelEvent, Option<String>) {
        let ChannelEvent::Posted {
            author,
            msg_id,
            from,
            proof,
            ..
        } = &post
        else {
            return (post, None);
        };
        if from.is_none() && proof.is_none() {
            return (post, None);
        }
        let mut forged = None;
        let sound = match (from, proof, self.is_group(channel).await) {
            (Some(from), Some(_), true) => {
                // The sender is the author's computer (a person's), or
                // the peko's host, which proved the peko's key.
                let (signer, name) = if source_author.starts_with("did:key:") {
                    (source_author.to_string(), source_author.to_string())
                } else {
                    (from.device.clone(), source_author.to_string())
                };
                let sound = from.device == source_runtime
                    && self
                        .proof_author(channel, author)
                        .await
                        .is_ok_and(|a| a.canonical() == name)
                    && verify_post_proof(&signer, &post, &name);
                if sound {
                    match self
                        .local
                        .post_from_device(channel, &from.device, from.n)
                        .await
                    {
                        Ok(Some(ChannelEvent::Posted {
                            msg_id: held_id, ..
                        })) if &held_id != msg_id => {
                            forged = Some(format!(
                                "{} wrote two different posts as its number {} in this group",
                                from.device, from.n
                            ));
                            false
                        }
                        _ => true,
                    }
                } else {
                    false
                }
            }
            _ => false,
        };
        if !sound {
            warn!(%channel, source = %source_runtime, "a post's author proof does not check out; kept without it");
            if let ChannelEvent::Posted { from, proof, .. } = &mut post {
                *from = None;
                *proof = None;
            }
        }
        (post, forged)
    }

    /// Log a refusal at Security severity (the daemon's audit log).
    async fn audit_forged(&self, channel: &ChannelId, forwarder: &str, why: &str) {
        warn!(%channel, %forwarder, "a forwarded group post was refused: {why}");
        if let Some(observability) = self.observability.get() {
            let _ = observability
                .audit_security(
                    "group.forwarded_post_refused",
                    None,
                    serde_json::json!({
                        "channel": channel.as_str(),
                        "forwarder": forwarder,
                        "reason": why,
                    }),
                )
                .await;
        }
    }

    /// Run `posts` of `channel` that `forwarder` handed over through
    /// [`Self::accept_forwarded_post`], and keep what passes with what
    /// this copy already holds (`keep_held`). Refusals are logged.
    pub(crate) async fn accepted_from(
        &self,
        channel: &ChannelId,
        forwarder: &str,
        posts: Vec<ChannelEvent>,
        keep_held: bool,
    ) -> Vec<ChannelEvent> {
        let mut out = Vec::new();
        for post in posts {
            match self.accept_forwarded_post(channel, forwarder, &post).await {
                Forwarded::Accept(post) => out.push(*post),
                Forwarded::Held => {
                    self.note_held(channel, &post).await;
                    if keep_held {
                        out.push(post);
                    }
                }
                Forwarded::Later { account } => {
                    self.group_sync
                        .waiting
                        .lock()
                        .unwrap()
                        .entry(account)
                        .or_default()
                        .insert((forwarder.to_string(), channel.as_str().to_string()));
                }
                Forwarded::Refused(why) => {
                    debug!(%channel, %forwarder, "a forwarded group post was not taken: {why}");
                }
                Forwarded::Forged(why) => self.audit_forged(channel, forwarder, &why).await,
            }
        }
        out
    }

    /// This copy holds `offered` already. When it holds it without its
    /// proof, remember its count, so this copy's heads say it is here.
    async fn note_held(&self, channel: &ChannelId, offered: &ChannelEvent) {
        let (
            Some(from),
            ChannelEvent::Posted {
                msg_id: Some(id), ..
            },
        ) = (offered.post_from(), offered)
        else {
            return;
        };
        let unproven = matches!(
            self.local.post_by_id(channel, id).await,
            Ok(Some(held)) if held.post_from().is_none()
        );
        if unproven {
            self.group_sync
                .held_unproven
                .lock()
                .unwrap()
                .entry(channel.as_str().to_string())
                .or_default()
                .entry(from.device.clone())
                .or_default()
                .insert(from.n);
        }
    }

    /// Posts `host` served as a group's home (ADR-092 D3: the home is
    /// believed for what a post says, as before proofs). A post's `from`
    /// and `proof` are kept only when [`Self::accept_forwarded_post`]
    /// takes them, so this copy never passes on a proof others would
    /// refuse; otherwise the post is kept without them.
    pub(super) async fn proofs_checked(
        &self,
        channel: &ChannelId,
        host: &str,
        posts: Vec<ChannelEvent>,
    ) -> Vec<ChannelEvent> {
        let mut out = Vec::with_capacity(posts.len());
        for mut post in posts {
            if post.post_from().is_none() && post.proof().is_none() {
                out.push(post);
                continue;
            }
            match self.accept_forwarded_post(channel, host, &post).await {
                Forwarded::Accept(accepted) => out.push(*accepted),
                verdict => {
                    if let Forwarded::Forged(why) = &verdict {
                        self.audit_forged(channel, host, why).await;
                    }
                    if !matches!(verdict, Forwarded::Held) {
                        if let ChannelEvent::Posted { from, proof, .. } = &mut post {
                            *from = None;
                            *proof = None;
                        }
                    }
                    out.push(post);
                }
            }
        }
        out
    }

    /// Store a post [`Self::accept_forwarded_post`] accepted, exactly as
    /// one that arrived directly: once, with its files, waking whom a
    /// direct post wakes. `true` when it was added.
    async fn apply_forwarded(
        &self,
        channel: &ChannelId,
        forwarder: &str,
        post: ChannelEvent,
    ) -> bool {
        let lock = self.apply_lock(channel);
        let _guard = lock.lock().await;
        let ChannelEvent::Posted {
            msg_id: Some(msg_id),
            attachments,
            ..
        } = &post
        else {
            return false;
        };
        // The direct copy arrived meanwhile: no second line, no second wake.
        if self.holds_post(channel, msg_id).await {
            return false;
        }
        // Or another post took its count since it was checked.
        if let Some(from) = post.post_from() {
            if !matches!(
                self.local
                    .post_from_device(channel, &from.device, from.n)
                    .await,
                Ok(None)
            ) {
                return false;
            }
        }
        // ADR-081 D7: only the linked copy receives.
        if !self.has_online_local_member(channel).await {
            return false;
        }
        // ADR-094: its files, from whoever handed it over.
        self.fetch_attachments(channel, attachments, forwarder)
            .await;
        match self.append_remote_event(channel, &post).await {
            Ok(_) => true,
            Err(e) => {
                warn!(%channel, "a forwarded group post could not be stored: {e}");
                false
            }
        }
    }

    fn may_tell(&self, peer: &str, channel: &ChannelId, force: bool) -> bool {
        let mut told = self.group_sync.told.lock().unwrap();
        let key = (peer.to_string(), channel.as_str().to_string());
        if !force && told.get(&key).is_some_and(|at| at.elapsed() < HEADS_EVERY) {
            return false;
        }
        told.insert(key, Instant::now());
        true
    }

    /// Tell `peer` what this copy of `channel` holds; `want` asks for its
    /// heads back.
    async fn send_heads(&self, channel: &ChannelId, peer: &str, want: bool) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let Ok(mut held) = self.local.proven_counts(channel).await else {
            return;
        };
        if let Some(unproven) = self
            .group_sync
            .held_unproven
            .lock()
            .unwrap()
            .get(channel.as_str())
        {
            for (device, counts) in unproven {
                held.entry(device.clone())
                    .or_default()
                    .extend(counts.iter().copied());
            }
        }
        let heads = DeviceHead::list(&held);
        let statement = GroupHeadsStatement {
            v: GROUP_HEADS_VERSION.into(),
            runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            channel_id: channel.as_str().to_string(),
            heads,
            want,
            roster: self.roster(channel).await.map(|r| r.head()),
            iat: chrono::Utc::now().timestamp(),
        };
        let msg = TunnelMessage::TunnelGroupHeads {
            request_id: format!("heads_{}", uuid::Uuid::new_v4().simple()),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            statement: jws_sign(
                &ctx.signing_key,
                &serde_json::to_vec(&statement).expect("heads serialize"),
            ),
        };
        if let Err(e) = handle.send(msg) {
            debug!(recipient = %peer, "group heads not sent: {e}");
        }
    }

    async fn send_posts(&self, channel: &str, peer: &str, posts: Vec<ChannelEvent>, more: bool) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Some(handle) = ctx.tunnel.read().await.clone() else {
            return;
        };
        let statement = GroupPostsStatement {
            v: GROUP_POSTS_VERSION.into(),
            runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            channel_id: channel.to_string(),
            posts,
            more,
            iat: chrono::Utc::now().timestamp(),
        };
        let msg = TunnelMessage::TunnelGroupPosts {
            request_id: format!("gposts_{}", uuid::Uuid::new_v4().simple()),
            source_runtime_id: ctx.caller_runtime_id.clone(),
            recipient_runtime_id: peer.to_string(),
            statement: jws_sign(
                &ctx.signing_key,
                &serde_json::to_vec(&statement).expect("posts serialize"),
            ),
        };
        if let Err(e) = handle.send(msg) {
            debug!(recipient = %peer, "group posts not sent: {e}");
        }
    }

    /// ADR-150 D5: bring this copy of group `channel` and the other
    /// members' copies up to date: tell each member's computer (or only
    /// `only`) what is held here and ask for its heads. Each computer is
    /// told at most once per [`HEADS_EVERY`] unless `force`.
    pub async fn group_catch_up(&self, channel: &ChannelId, only: Option<&str>, force: bool) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        if !self.is_group(channel).await {
            return;
        }
        for peer in self.member_computers(channel, &ctx.caller_runtime_id).await {
            if only.is_some_and(|only| only != peer) {
                continue;
            }
            if !self.routes_allowed(channel, &peer).await {
                continue;
            }
            if self.may_tell(&peer, channel, force) {
                self.send_heads(channel, &peer, true).await;
            }
        }
    }

    /// [`Self::group_catch_up`] for every group held here: with every
    /// member's computer, or only with `only` (it just came back).
    pub(crate) async fn catch_up_groups(&self, only: Option<&str>, force: bool) {
        let Ok(groups) = self.local.groups().await else {
            return;
        };
        for channel in groups {
            self.group_catch_up(&channel, only, force).await;
        }
    }

    /// Catch every group up every [`CATCH_UP_EVERY`], until the engine
    /// stops.
    pub(super) async fn run_group_catch_up(self) {
        let mut tick = tokio::time::interval(CATCH_UP_EVERY);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        tick.tick().await;
        loop {
            tick.tick().await;
            self.catch_up_groups(None, false).await;
        }
    }

    /// ADR-150 D2, ADR-111 D5: a post arrived from `runtime` in the
    /// name of the person `author`, and this copy does not reach that
    /// person there yet (a computer they added after this copy learned
    /// of them). It is taken as theirs only when the group's roster
    /// chain names them a member and `runtime` is on their device list
    /// as this computer holds it (strict: without the list it is asked
    /// for and the post waits, unanswered, to be sent again). The
    /// computer is then one this copy reaches them at.
    pub(crate) async fn learn_person_computer(
        &self,
        channel: &ChannelId,
        author: &str,
        runtime: &str,
    ) -> bool {
        let Some(roster) = self.roster(channel).await else {
            return false;
        };
        if !is_person(author) || !roster.is_member(author) {
            return false;
        }
        match self.signer_device(author, runtime) {
            SignerDevice::On => self
                .local
                .add_remote_member(channel, runtime, author)
                .await
                .is_ok(),
            SignerDevice::ListNotHeld => {
                self.ask_device_list(author).await;
                false
            }
            SignerDevice::RemovedAt(_) | SignerDevice::Never => false,
        }
    }

    /// A member's device list is here (new, or changed): reach them at
    /// every computer on it, in each group whose roster chain names
    /// them, so a computer they added gets what is said from now on.
    async fn reach_member_computers(&self, account: &str) {
        let Some(me) = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone())
        else {
            return;
        };
        let computers: Vec<String> = self
            .device_lists
            .get()
            .and_then(|lists| lists.list(account))
            .map(|list| list.computers().map(|d| d.id.clone()).collect())
            .unwrap_or_default();
        if computers.is_empty() {
            return;
        }
        for channel in self.local.groups().await.unwrap_or_default() {
            let Some(roster) = self.roster(&channel).await else {
                continue;
            };
            if !roster.is_member(account) {
                continue;
            }
            for computer in computers.iter().filter(|c| **c != me) {
                if !self
                    .local
                    .is_remote_member(&channel, computer, account)
                    .await
                    .unwrap_or(true)
                {
                    let _ = self
                        .local
                        .add_remote_member(&channel, computer, account)
                        .await;
                }
            }
        }
    }

    /// Reach every person `roster` names at the computers of their
    /// device list as held here; a list not held is asked for, and
    /// [`Self::reach_member_computers`] finishes when it arrives.
    pub(super) async fn reach_roster_people(&self, channel: &ChannelId, roster: &Roster) {
        let Some(me) = self
            .ctx
            .read()
            .await
            .as_ref()
            .map(|c| c.caller_runtime_id.clone())
        else {
            return;
        };
        for member in roster.members().filter(|m| is_person(&m.address)) {
            let listed = self
                .device_lists
                .get()
                .and_then(|lists| lists.list(&member.address))
                .map(|list| list.computers().map(|d| d.id.clone()).collect::<Vec<_>>());
            let Some(computers) = listed else {
                self.ask_device_list(&member.address).await;
                continue;
            };
            for computer in computers.iter().filter(|c| **c != me) {
                if !self
                    .local
                    .is_remote_member(channel, computer, &member.address)
                    .await
                    .unwrap_or(true)
                {
                    let _ = self
                        .local
                        .add_remote_member(channel, computer, &member.address)
                        .await;
                }
            }
        }
    }

    /// An author's device list arrived: ask again for the posts held
    /// back for it.
    pub(crate) async fn on_device_list(&self, account: &str) {
        self.reach_member_computers(account).await;
        let mut waiting = self
            .group_sync
            .waiting
            .lock()
            .unwrap()
            .remove(account)
            .unwrap_or_default();
        // ADR-150 D2: and for the roster chains held back for it.
        waiting.extend(self.roster_on_device_list(account).await);
        for (peer, channel) in waiting {
            if let Some(channel) = ChannelId::parse(&channel) {
                // A chain from PekoHub's copy waited: read it again.
                if peer == super::group_chain_hub::PEKOHUB {
                    self.retake_hub_chain(&channel).await;
                    continue;
                }
                self.send_heads(&channel, &peer, false).await;
            }
        }
    }

    fn may_answer(&self, source: &str) -> bool {
        let mut answered = self.group_sync.answered.lock().unwrap();
        if answered.len() > 1024 {
            answered.retain(|_, times| {
                times
                    .back()
                    .is_some_and(|at| at.elapsed() <= Duration::from_mins(1))
            });
        }
        let times = answered.entry(source.to_string()).or_default();
        while times
            .front()
            .is_some_and(|at| at.elapsed() > Duration::from_mins(1))
        {
            times.pop_front();
        }
        if times.len() >= ANSWERS_PER_MINUTE {
            return false;
        }
        times.push_back(Instant::now());
        true
    }

    /// Another computer told its heads for a group (ADR-150 D5): answer
    /// with the proven posts it lacks, and with this copy's heads when it
    /// asked. A computer that is not a current member's, or a group not
    /// held here, gets the same empty answer, so a probe learns nothing.
    pub(crate) async fn on_group_heads(&self, source: &str, compact: &str) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Ok(key) = did_key_to_verifying_key(source) else {
            return;
        };
        let Ok((_, bytes)) = jws_verify(&key, compact) else {
            debug!(%source, "group heads failed verification");
            return;
        };
        let Ok(statement) = serde_json::from_slice::<GroupHeadsStatement>(&bytes) else {
            return;
        };
        if statement.v != GROUP_HEADS_VERSION
            || statement.runtime_id != source
            || statement.recipient_runtime_id != ctx.caller_runtime_id
            || (chrono::Utc::now().timestamp() - statement.iat).abs() > FRESH_FOR_SECS
        {
            debug!(%source, "group heads are not for this computer, or stale");
            return;
        }
        if !self.may_answer(source) {
            return;
        }
        let channel =
            ChannelId::parse(&statement.channel_id).filter(|c| c.as_str() == statement.channel_id);
        let member = match &channel {
            Some(channel) => {
                self.is_group(channel).await && self.is_member_computer(channel, source).await
            }
            None => false,
        };
        let Some(channel) = channel.filter(|_| member) else {
            if statement.want {
                self.send_posts(&statement.channel_id, source, Vec::new(), false)
                    .await;
            }
            return;
        };
        // ADR-150 D2: a member's computer whose roster chain ends
        // elsewhere is handed this copy's; a computer this copy had no
        // route to is reached from now on.
        if let Some(roster) = self.roster(&channel).await {
            self.note_member_computer(&channel, &roster, source).await;
            if statement.roster.as_ref() != Some(&roster.head()) {
                self.send_roster(&channel, source).await;
            }
        }
        let mut heads = statement.heads;
        heads.truncate(peko_channel::MAX_HEAD_DEVICES);
        let (posts, more) = self
            .local
            .proven_posts_beyond(&channel, &heads, POSTS_PAGE, POSTS_PAGE_BYTES)
            .await
            .unwrap_or_default();
        if statement.want || !posts.is_empty() {
            let mut wire = Vec::with_capacity(posts.len());
            for post in posts {
                wire.push(self.served(post, true).await);
            }
            self.send_posts(channel.as_str(), source, wire, more).await;
        }
        if statement.want {
            self.send_heads(&channel, source, false).await;
        }
    }

    /// Another computer handed over posts of a group (ADR-150 D5): each
    /// is taken only by [`Self::accept_forwarded_post`]. When the sender
    /// holds more and this page added something, it is told the new
    /// heads, which asks for the next page.
    pub(crate) async fn on_group_posts(&self, source: &str, compact: &str) {
        let Some(ctx) = self.ctx.read().await.clone() else {
            return;
        };
        let Ok(key) = did_key_to_verifying_key(source) else {
            return;
        };
        let Ok((_, bytes)) = jws_verify(&key, compact) else {
            debug!(%source, "group posts failed verification");
            return;
        };
        let Ok(statement) = serde_json::from_slice::<GroupPostsStatement>(&bytes) else {
            return;
        };
        if statement.v != GROUP_POSTS_VERSION
            || statement.runtime_id != source
            || statement.recipient_runtime_id != ctx.caller_runtime_id
            || (chrono::Utc::now().timestamp() - statement.iat).abs() > FRESH_FOR_SECS
        {
            debug!(%source, "group posts are not for this computer, or stale");
            return;
        }
        let Some(channel) = ChannelId::parse(&statement.channel_id) else {
            return;
        };
        if statement.posts.len() > POSTS_PAGE {
            debug!(%source, %channel, "a page of group posts is over the limit; dropped");
            return;
        }
        let mut added = 0;
        for post in self
            .accepted_from(&channel, source, statement.posts, false)
            .await
        {
            if self.has_all_files(&channel, &post).await {
                if self.apply_forwarded(&channel, source, post).await {
                    added += 1;
                }
            } else {
                // ADR-094: a fetch waits for chunks that are dispatched
                // too, so it runs outside this frame's dispatch.
                added += 1;
                let (port, channel, source) = (self.clone(), channel.clone(), source.to_string());
                tokio::spawn(async move {
                    port.apply_forwarded(&channel, &source, post).await;
                });
            }
        }
        if added > 0 {
            debug!(%channel, %source, added, "group caught up from a member's copy");
        }
        if statement.more && added > 0 {
            self.send_heads(&channel, source, false).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peko_protocol::channel::PostFrom;

    fn post(text: &str) -> ChannelEvent {
        ChannelEvent::Posted {
            from: Some(PostFrom {
                device: "did:key:zDevice".into(),
                n: 3,
            }),
            about: None,
            proof: None,
            acted_for: None,
            notice: None,
            channel: ChannelId("chan_abcdefgh".into()),
            author: "user:local:local".into(),
            parent: None,
            text: text.into(),
            at: "2026-12-10T10:00:00+00:00".into(),
            via: Some("/local-user".into()),
            msg_id: Some("msg_1".into()),
            reply_to: None,
            attachments: Vec::new(),
            options: Vec::new(),
            model: None,
            board: None,
            ask: None,
            answers: None,
            react: None,
        }
    }

    fn with_proof(mut post: ChannelEvent, signature: Option<String>) -> ChannelEvent {
        if let ChannelEvent::Posted { proof, .. } = &mut post {
            *proof = signature;
        }
        post
    }

    #[test]
    fn a_proof_holds_for_its_post_its_author_and_its_key_only() {
        let key = SigningKey::from_bytes(&[7u8; 32]);
        let did = crate::tunnel::verifying_key_to_did_key(&key.verifying_key());
        let account = "user:hub:6f1c2a52-58b6-4b8e-9d1c-6a3f0b6f1a01";
        let signed = with_proof(
            post("hello"),
            sign_post_proof(&key, &post("hello"), account),
        );
        assert!(verify_post_proof(&did, &signed, account));
        // Unsigned fields may differ between copies.
        let mut elsewhere = signed.clone();
        if let ChannelEvent::Posted { via, author, .. } = &mut elsewhere {
            *via = None;
            *author = account.into();
        }
        assert!(verify_post_proof(&did, &elsewhere, account));
        // Another text, another author, another key, another count.
        let other_text = with_proof(post("hullo"), signed.proof().map(str::to_string));
        assert!(!verify_post_proof(&did, &other_text, account));
        assert!(!verify_post_proof(&did, &signed, "user:hub:someone-else"));
        let other = SigningKey::from_bytes(&[8u8; 32]);
        let other_did = crate::tunnel::verifying_key_to_did_key(&other.verifying_key());
        assert!(!verify_post_proof(&other_did, &signed, account));
        let mut renumbered = signed.clone();
        if let ChannelEvent::Posted { from, .. } = &mut renumbered {
            from.as_mut().unwrap().n = 4;
        }
        assert!(!verify_post_proof(&did, &renumbered, account));
        // No proof, or not a signature.
        assert!(!verify_post_proof(&did, &post("hello"), account));
        assert!(!verify_post_proof(
            &did,
            &with_proof(post("hello"), Some("not-a-signature".into())),
            account
        ));
    }
}
