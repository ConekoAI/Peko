//! `Channel` — a principal manages its groups (ADR-082 D4–D6).
//!
//! Actions: `create` a group, `invite` an actor into one, `leave` it, set
//! its own `wake` policy there, choose the `role` its turns run in a
//! channel (ADR-087), `register` it on PekoHub
//! and make invite `link`s (ADR-092), change its `board` (ADR-101), and
//! read a channel's `info`. DMs are opened
//! by `ChannelSend` and keep their members and wake policy: only `info`
//! and `role` accept one.
//!
//! Whoever a call names (`actor`, `members`) is made an address in
//! `look_up_names`: once the floor lets the call through, and before the
//! owner is asked to approve it.
//!
//! Authority is split with the dispatcher. The floor refuses `create` /
//! `invite` / `role` to untrusted runs, or sends them to the owner where
//! the access rules say to ask (`security::judge::owner_decides`). This tool keeps every
//! non-owner run inside its own conversation's channel and limits
//! invitees to the principal's owner and learned principal contacts.

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use peko_channel::{ChannelId, ChannelPort, ConversationKind, WakePolicy};
use peko_subject::{ActorRef, PrincipalId};
use peko_tools_core::{ActingFor, Tool, ToolContext};
use serde_json::{json, Value};

use crate::extensions::framework::core::ExtensionServices;
use crate::principal::{Principal, PrincipalManager};
use crate::tunnel::CrossRuntimeA2aCtx;

pub const CHANNEL_TOOL_NAME: &str = "Channel";

pub struct ChannelTool {
    port: Arc<dyn ChannelPort>,
    services: Weak<ExtensionServices>,
}

impl ChannelTool {
    pub fn new(port: Arc<dyn ChannelPort>, services: Weak<ExtensionServices>) -> Self {
        Self { port, services }
    }

    fn manager(&self) -> anyhow::Result<Arc<PrincipalManager>> {
        let services = self
            .services
            .upgrade()
            .ok_or_else(|| anyhow::anyhow!("Channel: the runtime is shutting down"))?;
        let ctx: Arc<CrossRuntimeA2aCtx> = services
            .cross_runtime_a2a_ctx()
            .and_then(|ctx| Arc::downcast(ctx).ok())
            .ok_or_else(|| anyhow::anyhow!("Channel: pekos are unavailable on this runtime"))?;
        Ok(Arc::clone(&ctx.principal_manager))
    }

    async fn principal(&self, id: &PrincipalId) -> anyhow::Result<Arc<Principal>> {
        self.manager()?
            .get(id.clone())
            .await
            .ok_or_else(|| anyhow::anyhow!("Channel: peko {id} is not loaded"))
    }

    pub(crate) fn tool_parameters() -> Value {
        let channel = json!({"type":"string", "minLength":1,
            "description":"The conversation's id: group:<slug> or chan_…; dm_… for info, role and sit."});
        let actor = json!({"type":"string", "minLength":1,
            "description":"invite: who to add (your owner, or a peko in Contacts); remove: the member to take out. An address or a name."});
        let members = json!({"type":"array", "items":{"type":"string", "minLength":1},
            "description":"create, invite: who to add, as in `actor`; `owner` is your owner."});
        peko_tools_core::schema::action_schema(&[
            (
                "create",
                json!({"type":"object", "properties":{
                    "name":{"type":"string", "minLength":1, "description":"Display name."},
                    "slug":{"type":"string", "minLength":1, "pattern":"^[a-z0-9][a-z0-9-]*$",
                        "description":"Optional id slug: the group becomes group:<slug>."},
                    "members": members
                }, "required":["name"], "additionalProperties":false}),
            ),
            (
                "invite",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "actor": actor,
                    "members": members
                }, "required":["channel"], "additionalProperties":false}),
            ),
            (
                "leave",
                json!({"type":"object", "properties":{"channel": channel},
                    "required":["channel"], "additionalProperties":false}),
            ),
            (
                "wake",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "policy":{"type":"string", "enum":["human", "mention", "off"],
                        "description":"mention: a post that addresses you starts a turn (a mention of you, a reply to your post, a board item for you); human: so does a person's post that addresses no one (a chair's setting, the owner's decision); off: nothing does."}
                }, "required":["channel", "policy"], "additionalProperties":false}),
            ),
            (
                "role",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "role":{"type":"string", "minLength":1,
                        "description":"A role id from RoleCatalog. Omit to return to your default conversation role."}
                }, "required":["channel"], "additionalProperties":false}),
            ),
            (
                "remove",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "actor": actor
                }, "required":["channel", "actor"], "additionalProperties":false}),
            ),
            (
                "board",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "op":{"type":"string", "enum":["add", "claim", "update", "release", "drop"],
                        "description":"add an item; claim one for yourself; update yours (state + note); release one you hold; drop one you added."},
                    "title":{"type":"string", "minLength":1,
                        "description":"add: the work, in one line of at most 120 characters."},
                    "for":{"type":"string", "minLength":1,
                        "description":"add: the member it is asked of (address or name); it wakes them like a mention."},
                    "item":{"type":"string", "minLength":1,
                        "description":"claim/update/release/drop: the item's id from the board (e.g. b3f9a1)."},
                    "state":{"type":"string", "enum":["doing", "blocked", "done"],
                        "description":"update: the item's new state. add: `doing` takes the new item yourself."},
                    "note":{"type":"string", "minLength":1, "maxLength":500,
                        "description":"update: what changed, what it waits on, or the outcome, in a line or two."},
                    "check_at":{"type":"string", "minLength":1,
                        "description":"add (takes the item yourself), claim, update: when to bring the item back to you, once: a date and time (2026-01-31T09:00) or a length (90m, 2d), 10 minutes to 30 days ahead. blocked without one gets 24 hours."}
                }, "required":["channel", "op"], "additionalProperties":false}),
            ),
            (
                "register",
                json!({"type":"object", "properties":{
                    "channel": channel,
                }, "required":["channel"], "additionalProperties":false}),
            ),
            (
                "link",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "days":{"type":"integer", "minimum":1, "maximum":30,
                        "description":"How long the link works; default 7."},
                    "revoke":{"type":"boolean",
                        "description":"true stops every link to the group from working instead of making one."}
                }, "required":["channel"], "additionalProperties":false}),
            ),
            (
                "join",
                json!({"type":"object", "properties":{
                    "link":{"type":"string", "minLength":1,
                        "description":"A group's invite link (…/g/<id>?invite=<token>), or its token."}
                }, "required":["link"], "additionalProperties":false}),
            ),
            (
                "info",
                json!({"type":"object", "properties":{"channel": channel},
                    "required":["channel"], "additionalProperties":false}),
            ),
            (
                "sit",
                json!({"type":"object", "properties":{
                    "channel": channel,
                    "on":{"type":"string", "enum":["others", "all", "off"],
                        "description":"others (default): each message someone other than your owner writes there starts a turn of yours; all: your owner's messages too; off: you stop sitting in."},
                    "brief":{"type":"string", "maxLength":4000,
                        "description":"Your owner's words for what you do there, as they said them; each of those turns is shown it. Left out, the words already kept stay."}
                }, "required":["channel"], "additionalProperties":false}),
            ),
            (
                "conversations",
                json!({"type":"object", "properties":{}, "additionalProperties":false}),
            ),
        ])
    }

    fn validate_params(params: &Value) -> anyhow::Result<()> {
        static SCHEMA: std::sync::OnceLock<crate::tools::action_schema::ActionSchema> =
            std::sync::OnceLock::new();
        SCHEMA
            .get_or_init(|| {
                crate::tools::action_schema::ActionSchema::new(
                    CHANNEL_TOOL_NAME,
                    Self::tool_parameters(),
                )
            })
            .validate(params)
    }

    /// The `channel` argument, which a non-owner run may only name when
    /// it is its own conversation (ADR-078 D4: everything else reads as
    /// missing).
    async fn channel_arg(&self, params: &Value, stamp: &ActingFor) -> anyhow::Result<ChannelId> {
        let raw = params["channel"].as_str().unwrap_or_default();
        let channel = ChannelId::parse(raw)
            .ok_or_else(|| anyhow::anyhow!("Channel: {raw} is not a conversation's id"))?;
        // ADR-095 D7: an id kept from before a DM moved still reaches it.
        let channel = self.port.forwarded(&channel).await;
        anyhow::ensure!(
            stamp.is_owner() || stamp.compartment.channel() == Some(channel.as_str()),
            "Channel: channel {raw} not found"
        );
        Ok(channel)
    }

    async fn require_member(&self, channel: &ChannelId, id: &PrincipalId) -> anyhow::Result<()> {
        let members = self
            .port
            .list_members(channel)
            .await
            .map_err(|e| anyhow::anyhow!("Channel: {channel}: {e}"))?;
        anyhow::ensure!(
            members.contains(&ActorRef::from(id)),
            "Channel: you are not a member of {channel}"
        );
        Ok(())
    }

    async fn require_group(&self, channel: &ChannelId) -> anyhow::Result<()> {
        anyhow::ensure!(
            self.port.conversation_kind(channel).await? == ConversationKind::Group,
            "Channel: {channel} is a DM; a DM keeps its two members and always wakes on \
             their posts. Use create to start a group."
        );
        Ok(())
    }

    /// The canonical actor for `reference`, if `principal` may invite
    /// it: its owner, or a principal it learned (ADR-082 D5).
    async fn invitee(&self, principal: &Principal, reference: &str) -> anyhow::Result<ActorRef> {
        let subject =
            ActorRef::parse_scoped(reference).map_err(|_| anyhow::anyhow!("{NAME_SOMEONE}"))?;
        let key = self.port.key_of(&subject);
        let owner = principal.config.read().await.owner.clone();
        if self.port.key_of(&owner) == key {
            return Ok(self.port.actor_info(&owner).await.subject());
        }
        anyhow::ensure!(
            matches!(subject, ActorRef::Principal(_)),
            "a peko can add only its owner among people; {reference} can be added by your owner"
        );
        let runtime = self.manager()?.runtime_did().to_string();
        let learned = crate::principal::contacts::ContactBook::of(principal)
            .list()?
            .iter()
            .filter_map(|c| c.subject_on(&runtime))
            .any(|c| self.port.key_of(&c) == key);
        anyhow::ensure!(
            learned,
            "{reference} is not in your contacts; learn it with Contacts resolve first"
        );
        Ok(self.port.resolve_actor(reference).await?.subject())
    }

    /// Everyone `params` asks to add, in `members` and `actor`, once each.
    /// The first who may not be added refuses the call.
    async fn invitees(
        &self,
        principal: &Principal,
        params: &Value,
    ) -> anyhow::Result<Vec<ActorRef>> {
        let mut out: Vec<ActorRef> = Vec::new();
        let members = params["members"].as_array().into_iter().flatten();
        for reference in members.chain(params.get("actor")).filter_map(Value::as_str) {
            let invitee = self.invitee(principal, reference).await?;
            if !out.contains(&invitee) {
                out.push(invitee);
            }
        }
        Ok(out)
    }

    /// Invite each of `invitees`; the addresses added, and who was not
    /// with the reason.
    async fn invite_all(
        &self,
        principal: &Principal,
        channel: &ChannelId,
        invitees: Vec<ActorRef>,
    ) -> anyhow::Result<(Vec<String>, Vec<Value>)> {
        let (mut invited, mut not_invited) = (Vec::new(), Vec::new());
        for invitee in invitees {
            let info = self.port.actor_info(&invitee).await;
            if let Err(e) = self.port.invite(channel, &principal.id, &invitee).await {
                not_invited.push(json!({"member": info.address, "reason": e.to_string()}));
                continue;
            }
            if let (ActorRef::Principal(_), Some(local)) = (&invitee, info.local_id) {
                self.manager()?
                    .ensure_channel_subscriber(&PrincipalId(local), channel);
            }
            invited.push(info.address);
        }
        Ok((invited, not_invited))
    }

    /// The address `reference` stands for: `owner`, or a name as Contacts
    /// resolves it. An address stays as it is; whether it may be added is
    /// [`Self::invitee`]'s to say.
    async fn someone(
        &self,
        id: &PrincipalId,
        stamp: &ActingFor,
        reference: &str,
    ) -> anyhow::Result<String> {
        let reference = reference.trim();
        if reference.eq_ignore_ascii_case("owner") {
            return crate::security::owners::owner_of(&id.0)
                .ok_or_else(|| anyhow::anyhow!("your owner is not known on this computer"));
        }
        if let Some(address) = address_of(reference)? {
            return Ok(address);
        }
        let found =
            super::contacts::ContactsTool::new(Arc::clone(&self.port), self.services.clone())
                .resolve_reference(id, stamp, reference)
                .await?;
        Ok(found["actor"]["address"]
            .as_str()
            .unwrap_or(reference)
            .to_string())
    }

    /// The address of the member of `channel` that `reference` names. Only
    /// the group's own participants are looked at.
    async fn member(&self, channel: &ChannelId, reference: &str) -> anyhow::Result<String> {
        if let Some(address) = address_of(reference)? {
            return Ok(address);
        }
        let name = reference.trim().trim_start_matches('@');
        let found: Vec<Value> = self
            .port
            .participants(channel)
            .await?
            .into_iter()
            .map(|p| json!(p))
            .filter(|p| super::contacts::is_named(p, name))
            .collect();
        match found.as_slice() {
            [one] => Ok(one["address"].as_str().unwrap_or(reference).to_string()),
            [] => anyhow::bail!(
                "no member of {channel} is called {name}; `info` lists them with their addresses"
            ),
            several => anyhow::bail!(
                "several members are called {name}: {}. Name one by its address.",
                super::contacts::candidates(several)
            ),
        }
    }

    /// ADR-101: post one board change in `channel` as `id`; its `msg_id`.
    async fn post_board(
        &self,
        id: &PrincipalId,
        channel: &ChannelId,
        op: &peko_protocol::channel::BoardOp,
        ctx: &ToolContext,
    ) -> peko_channel::Result<String> {
        let msg_id = peko_channel::new_msg_id();
        let mut msg = peko_channel::PostMsg::root(String::new())
            .with_board(op.clone())
            .with_msg_id(msg_id.clone());
        msg.acted_for = super::acted_for(ctx);
        if let Some(via) = crate::tools::builtin::channel::channel_send::via_for_ctx(ctx).await {
            msg = msg.with_via(via);
        }
        self.port.post(channel, &ActorRef::from(id), msg).await?;
        Ok(msg_id)
    }

    /// ADR-101: make one board change in `channel` as `id`, and return
    /// the item as the board now folds it.
    async fn board(
        &self,
        id: &PrincipalId,
        channel: &ChannelId,
        params: &Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        use peko_protocol::channel::{BoardOp, BoardState};
        let text = |key: &str| params[key].as_str().map(str::to_string);
        let item = || text("item").ok_or_else(|| anyhow::anyhow!("Channel: board: name the item"));
        let now = chrono::Utc::now();
        // Read as the other tools read a time; posted as RFC 3339.
        let check_at = text("check_at")
            .map(|at| {
                use peko_cron::tools::{parse_when, When};
                parse_when(&at, now, &chrono::Local, When::Ahead)
                    .map(|at| at.with_timezone(&chrono::Local).to_rfc3339())
                    .map_err(|e| anyhow::anyhow!("Channel: board: check_at: {e}"))
            })
            .transpose()?;
        let state = params["state"].as_str();
        let name = params["op"].as_str().unwrap_or_default();
        if matches!(name, "add" | "claim") {
            anyhow::ensure!(
                params["note"].is_null(),
                "Channel: board {name}: `note` goes with `update`, once you hold the item"
            );
            anyhow::ensure!(
                matches!(state, None | Some("doing")),
                "Channel: board {name}: the item starts open or `doing`; `update` sets `{}`",
                state.unwrap_or_default()
            );
        }
        // An item added with a check-in, or as `doing`, is taken as well.
        let mut takes = None;
        let mut op = match name {
            "add" => {
                let title = text("title")
                    .ok_or_else(|| anyhow::anyhow!("Channel: board add: give the item a title"))?;
                let for_member = text("for");
                if state.is_some() || check_at.is_some() {
                    anyhow::ensure!(
                        for_member.is_none(),
                        "Channel: board add: an item for someone else takes no `check_at` or \
                         `state`; they set those when they claim it"
                    );
                    let claim = BoardOp::Claim {
                        item: "new".into(),
                        check_at: check_at.clone(),
                    };
                    peko_channel::board::validate_op(&claim, now)
                        .map_err(|e| anyhow::anyhow!("Channel: board: {e}"))?;
                    takes = Some(check_at);
                }
                BoardOp::Add { title, for_member }
            }
            "claim" => BoardOp::Claim {
                item: item()?,
                check_at,
            },
            "update" => {
                let state = match params["state"].as_str() {
                    Some("doing") => BoardState::Doing,
                    Some("blocked") => BoardState::Blocked,
                    Some("done") => BoardState::Done,
                    _ => anyhow::bail!("Channel: board update: state is doing, blocked, or done"),
                };
                BoardOp::Update {
                    item: item()?,
                    state,
                    note: text("note"),
                    check_at,
                }
            }
            "release" => BoardOp::Release { item: item()? },
            "drop" => BoardOp::Drop { item: item()? },
            other => anyhow::bail!("Channel: board: unknown op {other:?}"),
        };
        let msg_id = self
            .post_board(id, channel, &op, ctx)
            .await
            .map_err(|e| anyhow::anyhow!("Channel: {e}"))?;
        let mut not_taken = None;
        if let Some(check_at) = takes {
            let claim = BoardOp::Claim {
                item: msg_id.clone(),
                check_at,
            };
            match self.post_board(id, channel, &claim, ctx).await {
                Ok(_) => op = claim,
                Err(e) => not_taken = Some(e.to_string()),
            }
        }
        let board = self.port.board(channel).await?.unwrap_or_default();
        let item = match op.item() {
            None => board.items.iter().find(|i| i.id == msg_id),
            Some(reference) => board.find(reference).ok(),
        };
        // ADR-134 D2: a check-in on this item later acts for whoever's turn
        // claimed or updated it.
        if let (true, Some(item)) = (
            matches!(op, BoardOp::Claim { .. } | BoardOp::Update { .. }),
            item,
        ) {
            if let Ok(principal) = self.principal(id).await {
                crate::principal::board_stamps::record(
                    &crate::principal::board_stamps::path_in_sessions_parent(
                        &principal.memory.sessions_dir(),
                    ),
                    channel.as_str(),
                    &item.id,
                    &ctx.acting_for(),
                );
            }
        }
        let mut result = json!({
            "channel": channel.as_str(),
            "op": name,
            "item": item.map(item_json),
            "note": "The group sees this change on the board.",
        });
        // Finished work often leaves a step nobody holds (2026-11-09: a
        // pushed branch nobody merged).
        if matches!(
            op,
            BoardOp::Update {
                state: BoardState::Done,
                ..
            }
        ) {
            result["note"] = json!(
                "The group sees this change on the board. Follow-up work it leaves (a merge, a \
                 release, a check) is on the board only as an item of its own."
            );
        }
        // Two pekos asked at once each add an item before they see the
        // other's: show the second one what is already there.
        if matches!(op, BoardOp::Add { .. } | BoardOp::Claim { .. }) {
            let similar: Vec<Value> = item
                .map(|item| board.similar_to(item).into_iter().map(item_json).collect())
                .unwrap_or_default();
            if !similar.is_empty() {
                result["similar"] = json!(similar);
                result["note"] = json!("Other open items look like the same work (see similar).");
            }
        }
        if let Some(reason) = not_taken {
            result["note"] = json!(format!(
                "The item was added, but not claimed for you: {reason}. `claim` takes it."
            ));
        }
        Ok(result)
    }

    async fn info(
        &self,
        id: &PrincipalId,
        channel: &ChannelId,
        stamp: &ActingFor,
    ) -> anyhow::Result<Value> {
        self.require_member(channel, id).await?;
        let membership = self.port.membership(channel).await?;
        let binding = self.port.binding_for(channel, id).await?;
        let kind = self.port.conversation_kind(channel).await?;
        let wake = match kind {
            ConversationKind::Dm => WakePolicy::Human,
            ConversationKind::Group => binding
                .as_ref()
                .map_or(WakePolicy::default_for(kind), |b| b.wake),
        };
        // A local creator is stored as its principal id; a mirror's as
        // the source's address.
        let creator = membership
            .creator
            .parse::<ActorRef>()
            .unwrap_or_else(|_| ActorRef::from(&PrincipalId(membership.creator.clone())));
        let creator = self.port.actor_info(&creator).await.address;
        let role = binding.as_ref().and_then(|b| b.role.clone());
        let mut you = json!({"member": true, "wake": wake, "role": role});
        if kind == ConversationKind::Group {
            // ADR-128 D2: how often other pekos may wake this one here.
            if let Ok(principal) = self.principal(id).await {
                let status = crate::principal::group_wakes::WakeBook::open(
                    &crate::principal::group_wakes::dir_for(&principal),
                    channel,
                )
                .status(chrono::Utc::now());
                you["wakes_by_pekos"] = json!({
                    "per_hour": status.per_hour.to_string(),
                    "per_day": status.per_day.to_string(),
                    "spent_hour": status.spent_hour,
                    "spent_day": status.spent_day,
                    "held": status.held,
                });
            }
        }
        if stamp.is_owner() {
            you["session"] = json!(binding.map(|b| b.session));
        }
        let mut info = json!({
            "channel": channel.as_str(),
            "kind": kind,
            "name": membership.name,
            "creator": creator,
            "participants": self.port.participants(channel).await?,
            "you": you,
        });
        // ADR-092 D1: who runs the group.
        if let Some(group) = self.port.group_info(channel).await? {
            let me = self.port.actor_info(&ActorRef::from(id)).await.address;
            info["you"]["owner"] = json!(group.owner == me);
            info["owner"] = json!(group.owner);
            // ADR-101: the group's board.
            if let Some(board) = self.port.board(channel).await? {
                let now = chrono::Utc::now();
                info["board"] = json!(board.visible(now).map(item_json).collect::<Vec<_>>());
            }
            // ADR-092 D5: its PekoHub ID, once registered.
            if let Some(hub_id) = group.hub_id {
                info["hub_id"] = json!(hub_id);
            }
        }
        Ok(info)
    }
}

/// How to name someone, for a reference that is neither an address nor a
/// name.
const NAME_SOMEONE: &str = "name someone by an address such as principal:hub:<id>, or by a name \
     Contacts resolves (ada, @frank/ada)";

/// `reference` as a canonical address, `None` when it is a name.
fn address_of(reference: &str) -> anyhow::Result<Option<String>> {
    let reference = reference.trim();
    let address = reference.strip_prefix('@').unwrap_or(reference);
    match ActorRef::parse_scoped(address) {
        Ok(subject) => Ok(Some(subject.canonical_address())),
        Err(_) if address.is_empty() || address.contains(':') => anyhow::bail!("{NAME_SOMEONE}"),
        Err(_) => Ok(None),
    }
}

/// What `sit` answers: who sits in on `channel` now.
fn sit_in_json(channel: &ChannelId, view: &crate::principal::sit_in::SitInView) -> Value {
    json!({
        "channel": channel.as_str(),
        "sitting_in": view.peko.is_some(),
        "peko": view.peko.as_ref().map(|(_, name)| name),
        "on": view.on,
        "brief": view.brief,
    })
}

/// What `create` and `invite` answer.
fn invited_json(channel: &ChannelId, invited: &[String], not_invited: &[Value]) -> Value {
    let mut out = json!({"channel": channel.as_str(), "invited": invited});
    if !not_invited.is_empty() {
        out["not_invited"] = json!(not_invited);
    }
    out
}

/// One board item as tools and clients see it: its short id.
fn item_json(item: &peko_channel::BoardItem) -> Value {
    let mut v = json!(item);
    v["id"] = json!(item.short_id());
    v
}

#[async_trait]
impl Tool for ChannelTool {
    fn name(&self) -> &'static str {
        CHANNEL_TOOL_NAME
    }

    /// Roster and binding changes run alone (ADR-071 exclusive dispatch).
    fn parallelizable(&self) -> bool {
        false
    }

    fn description(&self) -> String {
        "Manage your group channels. DMs are opened by `ChannelSend`, keep their two members and \
         have no board. The `peko` skill's `groups` page says how wake policies, the board, \
         PekoHub IDs and invite links work.\n\
         - `create`: starts a group with you in it (and your owner, when made for them). Groups \
         are invite-only. `invite`: adds your owner or a peko from Contacts (a group you own). \
         `leave`: takes you out. `remove`: takes a member out (a group you own; it does not \
         stop them, see `Access`).\n\
         - `wake`: sets what starts a turn for you in a group.\n\
         - `role`: the role your turns run in a DM or group.\n\
         - `board`: changes a group's board of work.\n\
         - `register`: gives a group you own an ID on PekoHub, which `link` needs. `link`: makes \
         an invite link to a group you own, or with `revoke` stops all links. `join`: joins by \
         invite link.\n\
         - `info`: a channel's kind, members, owner and board, and your wake policy, \
         role and how many wakes by other pekos are spent.\n\
         - `conversations`: your owner's conversations on this computer (their direct messages \
         with people, their groups), each with its id, who is in it, whether you are a member, \
         and which peko sits in. Only in a turn acting for your owner.\n\
         - `sit`: you sit in on a conversation your owner is in and you are not a member of. \
         Each message written there then starts a turn of yours with that message, acting for \
         its author at a visitor's standing. That turn can read the conversation, write \
         annotations on its messages (`Annotate`) and write to your owner; nothing it writes \
         is posted there, and the people in it are told nothing. `brief` keeps your owner's \
         words for those turns. One peko sits in on a conversation at a time; `on: off` ends \
         it. Only in a turn acting for your owner. Each message costs one turn of your budget.\n\
         In a turn that does not act for your owner, create, invite, join, role, register, \
         link and wake `human` are refused, or wait for your owner where your access rules say \
         to ask; remove is always refused."
            .into()
    }

    fn parameters(&self) -> Value {
        Self::tool_parameters()
    }

    /// Names of people and pekos become addresses, so whoever approves the
    /// call sees who it is about.
    async fn look_up_names(
        &self,
        params: &Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Option<Value>> {
        let action = params["action"].as_str().unwrap_or_default();
        let (Some(id), "create" | "invite" | "remove") = (ctx.principal_id.as_deref(), action)
        else {
            return Ok(None);
        };
        let id = PrincipalId(id.to_string());
        let stamp = ctx.acting_for();
        let mut resolved = params.clone();
        if action == "remove" {
            let Some(reference) = params["actor"].as_str() else {
                return Ok(None);
            };
            let channel = self.channel_arg(params, &stamp).await?;
            self.require_member(&channel, &id).await?;
            let address = self
                .member(&channel, reference)
                .await
                .map_err(|e| anyhow::anyhow!("Channel: remove: {e}"))?;
            resolved["actor"] = json!(address);
            return Ok(Some(resolved));
        }
        let failed = |e: anyhow::Error| match action {
            "create" => anyhow::anyhow!("Channel: create: nothing was created. {e}"),
            _ => anyhow::anyhow!("Channel: invite: {e}"),
        };
        if let Some(Value::String(actor)) = resolved.get_mut("actor") {
            *actor = self.someone(&id, &stamp, actor).await.map_err(failed)?;
        }
        if let Some(members) = resolved.get_mut("members").and_then(Value::as_array_mut) {
            for member in members {
                if let Value::String(member) = member {
                    *member = self.someone(&id, &stamp, member).await.map_err(failed)?;
                }
            }
        }
        Ok(Some(resolved))
    }

    async fn execute(&self, params: Value) -> anyhow::Result<Value> {
        Self::validate_params(&params)?;
        anyhow::bail!("Channel requires peko context")
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        Self::validate_params(&params)?;
        let params = self.look_up_names(&params, ctx).await?.unwrap_or(params);
        let id = PrincipalId(
            ctx.principal_id
                .clone()
                .ok_or_else(|| anyhow::anyhow!("Channel requires peko context"))?,
        );
        let stamp = ctx.acting_for();
        match params["action"].as_str() {
            Some("info") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.info(&id, &channel, &stamp).await
            }
            Some("create") => {
                let principal = self.principal(&id).await?;
                let mut invitees = self
                    .invitees(&principal, &params)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: create: nothing was created. {e}"))?;
                // A group made for the owner has them in it: they asked
                // for it, and otherwise could not read or post there
                // (2026-11-08 field test). They can leave.
                if stamp.is_owner() {
                    let owner = principal.config.read().await.owner.clone();
                    let owner = self.port.actor_info(&owner).await.subject();
                    invitees.retain(|invitee| *invitee != owner);
                    invitees.insert(0, owner);
                }
                let name = params["name"].as_str().unwrap_or_default();
                let mut opts = peko_channel::CreateOpts::runtime(name);
                if let Some(slug) = params["slug"].as_str() {
                    opts = opts.with_id(ChannelId::for_group(slug));
                }
                let channel = self
                    .port
                    .create(&id, opts)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: create: {e}"))?;
                let manager = self.manager()?;
                manager.ensure_group_binding(&principal, &channel).await?;
                manager.ensure_channel_subscriber(&id, &channel);
                let (invited, not_invited) =
                    self.invite_all(&principal, &channel, invitees).await?;
                Ok(invited_json(&channel, &invited, &not_invited))
            }
            Some("invite") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_group(&channel).await?;
                let principal = self.principal(&id).await?;
                let invitees = self
                    .invitees(&principal, &params)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: invite: {e}"))?;
                anyhow::ensure!(
                    !invitees.is_empty(),
                    "Channel: invite: name who to add in `members`"
                );
                let (invited, not_invited) =
                    self.invite_all(&principal, &channel, invitees).await?;
                if let (true, Some(failed)) = (invited.is_empty(), not_invited.first()) {
                    anyhow::bail!(
                        "Channel: invite {}: {}",
                        failed["member"].as_str().unwrap_or_default(),
                        failed["reason"].as_str().unwrap_or_default()
                    );
                }
                Ok(invited_json(&channel, &invited, &not_invited))
            }
            Some("remove") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_group(&channel).await?;
                self.require_member(&channel, &id).await?;
                let reference = params["actor"].as_str().unwrap_or_default();
                let actor = self
                    .port
                    .resolve_actor(reference)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: remove {reference}: {e}"))?
                    .subject();
                let removal = self
                    .port
                    .remove_member(&channel, &ActorRef::from(&id), &actor)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: remove: {e}"))?;
                Ok(json!({"channel": channel.as_str(), "removed": removal.address()}))
            }
            Some("board") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                anyhow::ensure!(
                    self.port.conversation_kind(&channel).await? == ConversationKind::Group,
                    "Channel: boards are for groups; a DM has none"
                );
                self.require_member(&channel, &id).await?;
                self.board(&id, &channel, &params, ctx).await
            }
            Some("register") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_group(&channel).await?;
                self.require_member(&channel, &id).await?;
                let visibility = peko_channel::GroupVisibility::InviteOnly;
                let hub = self
                    .port
                    .register_group(&channel, &id, visibility)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: register: {e}"))?;
                Ok(json!({
                    "channel": channel.as_str(),
                    "id": hub.id,
                    "page": hub.page,
                }))
            }
            Some("link") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_group(&channel).await?;
                self.require_member(&channel, &id).await?;
                if params["revoke"].as_bool() == Some(true) {
                    let revoked = self
                        .port
                        .revoke_group_links(&channel, &id)
                        .await
                        .map_err(|e| anyhow::anyhow!("Channel: link: {e}"))?;
                    return Ok(json!({"channel": channel.as_str(), "revoked": revoked}));
                }
                let days = params["days"]
                    .as_u64()
                    .and_then(|d| u32::try_from(d).ok())
                    .unwrap_or(crate::tunnel::tunnel_channel_port::INVITE_LINK_DAYS);
                let (link, expires) = self
                    .port
                    .group_invite_link(&channel, &id, days)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: link: {e}"))?;
                if let Some(session) = ctx.session_id.as_deref() {
                    super::invite_links::remember(session, &link);
                }
                let expires = chrono::DateTime::from_timestamp(expires, 0)
                    .map(|t| t.to_rfc3339())
                    .unwrap_or_default();
                Ok(json!({"channel": channel.as_str(), "link": link, "expires": expires}))
            }
            Some("join") => {
                // ADR-098 D2: the peko joins, for itself; the admitting
                // computer's roster chain reaches its runtime and completes
                // it (ADR-150 §4.4).
                let link = params["link"].as_str().unwrap_or_default();
                let (channel, name) = self
                    .port
                    .join_group_as(&id, link)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: join: {e}"))?;
                let joined = self
                    .port
                    .list_members(&channel)
                    .await
                    .is_ok_and(|m| m.contains(&ActorRef::from(&id)));
                Ok(json!({
                    "channel": channel.as_str(),
                    "name": name,
                    "status": if joined { "joined" } else { "requested" },
                    "note": if joined {
                        "You are a member; post there with ChannelSend."
                    } else {
                        "Asked to join; you become a member when the computer of the group's \
                         owner lets you in (the owner must be online). Contacts \
                         list shows the group then."
                    },
                }))
            }
            Some("sit") => {
                anyhow::ensure!(
                    stamp.is_owner(),
                    "Channel: sit: where you sit in is your owner's to say; only a turn acting \
                     for your owner sets it"
                );
                let channel = self.channel_arg(&params, &stamp).await?;
                let view = crate::principal::sit_in::set(
                    self.port.as_ref(),
                    &channel,
                    Some(&id.0),
                    params["on"].as_str(),
                    params["brief"].as_str(),
                )
                .await
                .map_err(|reason| anyhow::anyhow!("Channel: sit: {reason}"))?;
                // The engine starts or stops the conversation's watcher.
                if let Ok(manager) = self.manager() {
                    manager.sit_in_changed(Some(&channel));
                }
                Ok(sit_in_json(&channel, &view))
            }
            Some("conversations") => {
                anyhow::ensure!(
                    stamp.is_owner(),
                    "Channel: conversations: your owner's conversations are listed only for a \
                     turn acting for your owner"
                );
                anyhow::ensure!(
                    crate::principal::owner_conversations::belongs_to_local_owner(
                        self.port.as_ref(),
                        &id.0
                    ),
                    "Channel: conversations: this computer's person is not your owner"
                );
                let me = ActorRef::from(&id);
                let mine = self
                    .port
                    .actor_info(&crate::principal::owner_conversations::local_owner())
                    .await
                    .identity_key;
                let mut out = Vec::new();
                for (channel, kind) in self.port.person_channels().await? {
                    let with: Vec<Value> = self
                        .port
                        .participants(&channel)
                        .await
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|p| p.identity_key != mine)
                        .map(|p| {
                            json!({
                                "address": p.address,
                                "name": crate::principal::owner_conversations::shown_name(&p),
                            })
                        })
                        .collect();
                    let member = self
                        .port
                        .list_members(&channel)
                        .await
                        .is_ok_and(|members| members.contains(&me));
                    let view = crate::principal::sit_in::view(self.port.as_ref(), &channel).await;
                    let mut row = json!({
                        "channel": channel.as_str(),
                        "kind": kind,
                        "with": with,
                        "you_are_member": member,
                    });
                    if kind == ConversationKind::Group {
                        if let Ok(membership) = self.port.membership(&channel).await {
                            row["name"] = json!(membership.name);
                        }
                    }
                    if let Some((local_id, name)) = view.peko {
                        row["sitting_in"] =
                            json!({"peko": name, "local_id": local_id, "on": view.on});
                    }
                    out.push(row);
                }
                Ok(json!({ "conversations": out }))
            }
            Some("leave") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_group(&channel).await?;
                self.require_member(&channel, &id).await?;
                self.port
                    .leave(&channel, &id)
                    .await
                    .map_err(|e| anyhow::anyhow!("Channel: leave: {e}"))?;
                Ok(json!({"channel": channel.as_str(), "left": true}))
            }
            Some("wake") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_group(&channel).await?;
                self.require_member(&channel, &id).await?;
                let policy = params["policy"]
                    .as_str()
                    .and_then(WakePolicy::parse)
                    .ok_or_else(|| anyhow::anyhow!("Channel: policy is human, mention, or off"))?;
                if self.port.binding_for(&channel, &id).await?.is_none() {
                    let principal = self.principal(&id).await?;
                    self.manager()?
                        .ensure_group_binding(&principal, &channel)
                        .await?;
                }
                let binding = self.port.set_wake(&channel, &id, policy).await?;
                Ok(json!({"channel": channel.as_str(), "wake": binding.wake}))
            }
            Some("role") => {
                let channel = self.channel_arg(&params, &stamp).await?;
                self.require_member(&channel, &id).await?;
                let principal = self.principal(&id).await?;
                let role = params["role"].as_str().map(str::to_string);
                if let Some(role) = &role {
                    let roles_dir = principal.workspace_path.join("roles");
                    crate::principal::agent_prompt::resolve_agent_prompt(role, &roles_dir)
                        .map_err(|_| {
                            anyhow::anyhow!(
                                "Channel: no role {role}; RoleCatalog lists the roles you have"
                            )
                        })?;
                }
                if self.port.binding_for(&channel, &id).await?.is_none() {
                    self.require_group(&channel).await?;
                    self.manager()?
                        .ensure_group_binding(&principal, &channel)
                        .await?;
                }
                let binding = self.port.set_role(&channel, &id, role).await?;
                // ADR-128 D5: a group's chair also takes people's posts
                // that address no one.
                let chairs = binding.role.as_deref() == Some(crate::principal::genesis::CHAIR_ROLE)
                    && self.port.conversation_kind(&channel).await? == ConversationKind::Group;
                let wake = if chairs {
                    self.port
                        .set_wake(&channel, &id, WakePolicy::Human)
                        .await?
                        .wake
                } else {
                    binding.wake
                };
                Ok(json!({"channel": channel.as_str(), "role": binding.role, "wake": wake}))
            }
            other => anyhow::bail!("Channel: unknown action {other:?}"),
        }
    }
}

#[cfg(test)]
#[path = "channel_tool_tests.rs"]
mod tests;
