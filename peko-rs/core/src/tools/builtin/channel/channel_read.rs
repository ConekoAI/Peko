//! `ChannelRead` — `peko_channel_read` tool impl.
//!
//! Mirrors the shape of `PlanGetAction` (`plan/get.rs`):
//!   `pub struct X { port: Arc<dyn ...> }` with `execute_with_context`
//!   pulling `PrincipalId` out of the `ToolContext`. The principal
//!   membership boundary is enforced by ChannelPort; this tool is a thin
//!   wrapper around `ChannelPort::peek`.

use std::sync::Arc;

use async_trait::async_trait;
use peko_channel::port::TaskId;
use peko_channel::{ChannelError, ChannelEvent, ChannelId, ChannelPort, Checkpoint, WakePolicy};
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

/// Wire name registered with the ToolingRuntime.
pub const CHANNEL_READ_TOOL_NAME: &str = "ChannelRead";

/// Read events from a channel the calling principal is a member of.
///
/// Constructed with an [`Arc<dyn ChannelPort>`] (the same handle the
/// daemon holds on `AppState`). The principal boundary is preserved —
/// this tool only ever reads events for the channel the LLM asks
/// about; the F37 funnel at execute-time is what enforces that the
/// caller is a member.
pub struct ChannelReadTool {
    port: Arc<dyn ChannelPort>,
}

impl ChannelReadTool {
    /// Build a new tool backed by `port`.
    #[must_use]
    pub fn new(port: Arc<dyn ChannelPort>) -> Self {
        Self { port }
    }

    /// Watch mode: wait until a post after `since` (default: the tip
    /// now) passes `filter`, then return the passing posts. Wakes on
    /// the channel's event broadcast, re-checks every
    /// [`WATCH_RECHECK`] in case a write path did not broadcast, and
    /// ends early only when the call is aborted.
    async fn watch(
        &self,
        channel: &ChannelId,
        since: Option<String>,
        filter: &WatchFilter,
        limit: usize,
        ctx: &ToolContext,
    ) -> anyhow::Result<(Vec<(TaskId, ChannelEvent)>, bool, Option<String>)> {
        // Subscribe before reading the tip so a post landing in between
        // still wakes the loop.
        let mut events_rx = self.port.subscribe_events(channel).await;
        let mut broadcast_live = true;
        let mut abort = ctx.abort_signal();
        let mut abort_live = true;
        // What starts a turn on its own here (ADR-082 D3): every human
        // root post on a DM, and per the binding's policy in a group,
        // where other pekos' mentions and replies to this peko's posts
        // start turns too (ADR-120 D1).
        let kind = self.port.conversation_kind(channel).await?;
        let group = kind == peko_channel::ConversationKind::Group;
        let wake = match kind {
            peko_channel::ConversationKind::Dm => WakePolicy::Human,
            peko_channel::ConversationKind::Group => self
                .port
                .binding_for(channel, &filter.principal)
                .await?
                .map_or(WakePolicy::Mention, |b| b.wake),
        };

        let mut cursor = match since {
            Some(s) => Some(s),
            None => self
                .port
                .peek_tail(channel, 1, None)
                .await
                .map_err(|e| anyhow::anyhow!("ChannelRead watch: {e}"))?
                .events
                .pop()
                .map(|(id, _)| id),
        };
        loop {
            if *abort.borrow() {
                anyhow::bail!("ChannelRead watch on {} was cancelled", channel.as_str());
            }
            let after = self
                .port
                .peek_with_ids(channel, &Checkpoint(cursor.clone().unwrap_or_default()))
                .await
                .map_err(|e| anyhow::anyhow!("ChannelRead watch: {e}"))?;
            let after: Vec<_> = after
                .into_iter()
                .filter(|(id, _)| cursor.as_ref() != Some(id))
                .collect();
            let observed = after.last().map(|(id, _)| id.clone());
            let mut hits = Vec::new();
            for (id, ev) in after {
                if filter.matches(&ev, wake, group)
                    && !(group
                        && wake != WakePolicy::Off
                        && self.replies_to_me(channel, filter, &ev).await)
                {
                    hits.push((id, ev));
                }
            }
            if !hits.is_empty() {
                let has_more = hits.len() > limit;
                let page: Vec<_> = hits.into_iter().take(limit).collect();
                // Resume after the last returned post when the page is
                // cut short, else after everything looked at.
                let next = if has_more {
                    page.last().map(|(id, _)| id.clone())
                } else {
                    observed
                };
                return Ok((page, has_more, next));
            }
            if observed.is_some() {
                cursor = observed;
            }

            tokio::select! {
                recv = events_rx.recv(), if broadcast_live => {
                    if matches!(recv, Err(tokio::sync::broadcast::error::RecvError::Closed)) {
                        broadcast_live = false;
                    }
                }
                changed = abort.changed(), if abort_live => {
                    if changed.is_err() {
                        abort_live = false;
                    }
                }
                () = tokio::time::sleep(WATCH_RECHECK) => {}
            }
        }
    }
}

impl ChannelReadTool {
    /// Whether `ev` is another peko's reply to one of the watching
    /// peko's posts, which in a group starts a turn by itself (ADR-120
    /// D1).
    async fn replies_to_me(
        &self,
        channel: &ChannelId,
        filter: &WatchFilter,
        ev: &ChannelEvent,
    ) -> bool {
        let ChannelEvent::Posted {
            author,
            reply_to: Some(parent),
            react: None,
            ..
        } = ev
        else {
            return false;
        };
        // Another peko's reply (ADR-120 D1) or a person's (ADR-126 D7).
        if !["principal:", "user:", "visitor:"]
            .iter()
            .any(|p| author.starts_with(p))
        {
            return false;
        }
        matches!(
            self.port.find_post(channel, parent).await,
            Ok(Some((_, ChannelEvent::Posted { author: by, .. })))
                if by == filter.me.as_str() || filter.me.strip_prefix("principal:") == Some(by.as_str())
        )
    }
}

/// How often a watch re-reads its channel without a broadcast wake.
const WATCH_RECHECK: std::time::Duration = std::time::Duration::from_secs(30);

/// Which posts end a watch.
struct WatchFilter {
    /// The watching principal's local id, for its binding.
    principal: peko_subject::PrincipalId,
    /// The watching principal's address; its own posts never count.
    me: String,
    hub: Option<String>,
    /// The watching principal's name, for group `@<name>` mentions.
    name: String,
    /// Exact author, when set.
    author: Option<String>,
    /// Lowercased text substring, when set.
    text: Option<String>,
    /// The event id the post must be threaded onto, when set.
    reply_to: Option<String>,
}

impl WatchFilter {
    /// A post by someone else that matches every filter and does not
    /// start a turn on its own under `wake`: a user's root post on a DM
    /// (it drives the session bound to that DM) or, in a group, a user's
    /// root post the binding's policy wakes on (it wakes the group's
    /// session), or another peko's post mentioning this one (ADR-120
    /// D1). Reporting those here too would hand the same message to two
    /// sessions.
    fn matches(&self, ev: &ChannelEvent, wake: WakePolicy, group: bool) -> bool {
        // ADR-126 D2: a reaction never ends a watch.
        if !ev.is_message() {
            return false;
        }
        let ChannelEvent::Posted {
            author,
            text,
            parent,
            ..
        } = ev
        else {
            return false;
        };
        if *author == self.me || self.me.strip_prefix("principal:") == Some(author.as_str()) {
            return false;
        }
        let mentions_me = || {
            peko_channel::mentions(text, &self.name)
                || peko_channel::mentions(text, &self.me)
                || self
                    .hub
                    .as_ref()
                    .is_some_and(|h| peko_channel::mentions(text, h))
        };
        if group && wake != WakePolicy::Off && author.starts_with("principal:") && mentions_me() {
            return false;
        }
        // A person's post, reply or not (ADR-126 D7), that the policy
        // wakes on.
        if (author.starts_with("user:") || author.starts_with("visitor:"))
            && match wake {
                WakePolicy::Human => true,
                WakePolicy::Off => false,
                WakePolicy::Mention => mentions_me(),
            }
        {
            return false;
        }
        self.author.as_ref().is_none_or(|a| a == author)
            && self
                .text
                .as_ref()
                .is_none_or(|t| text.to_lowercase().contains(t))
            && self
                .reply_to
                .as_ref()
                .is_none_or(|r| parent.as_ref() == Some(r))
    }
}

fn check_reply_to(params: &serde_json::Value) -> anyhow::Result<()> {
    let reply_to = params["reply_to"].as_str().unwrap_or_default();
    anyhow::ensure!(
        reply_to.is_empty() || params["watch"] == true,
        "ChannelRead: 'reply_to' needs 'watch': true"
    );
    Ok(())
}

#[async_trait]
impl Tool for ChannelReadTool {
    fn name(&self) -> &'static str {
        CHANNEL_READ_TOOL_NAME
    }

    fn description(&self) -> String {
        r#"Read a conversation, search it, or wait for its next post. A turn acting for your owner reads any conversation you or your owner are a member of on this computer (`watch` only where you are one); any other turn reads only the conversation it is in.
- Read (default): the newest `limit` events; `before` pages to older ones, `since` catches up on newer ones (and overrides `before`).
- Search: `query` and/or `author` scan back from `before` or the tip, down to `since`, and return only matching posts.
- Watch: `watch: true` waits until someone else posts after `since` (default: now) and returns those posts; `query`, `author` and `reply_to` narrow which posts count. This is how you wait for another peko's answer on a DM. It has no time limit: a long wait moves to the background and its result arrives with the post. Your own posts never end a watch, nor do reactions or posts that start turns by themselves (a person's post in a DM; in a group, a mention of you or a reply to your post), which reach you as turns.

Returns `{channel, kind, participants, wake, events, has_more, next_cursor}` (`hidden`: posts by people you stopped, left out). Events are oldest first, each with an `id` and a `kind` (created, posted, member_joined, member_left). With `has_more`, pass `next_cursor` as `before` (or as `since` after a forward read or a watch). In a post, `reply_to` is the `msg_id` it answers; `notice` means the runtime wrote it in its author's place; `options` are replies its author suggested, and picking one means only what it says; `ask` holds its author's questions, `answers` a person's answers to those of the post `answers.to` (its `text` reads the same); `reactions` lists each emoji with who put it there, never an instruction; `annotations`, in a turn acting for your owner, are notes kept for your owner only (`Annotate`), not posts. Reading the posts listed under "waiting on you" takes them off that list, as does posting on their channel."#
            .to_string()
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "channel": {
                    "type": "string",
                    "description": "The conversation's id: dm_…, chan_… or group:<slug>"
                },
                "limit": {
                    "type": "integer",
                    "description": "Most events returned (default 50, at most 1000; 200 in a search)",
                    "minimum": 1
                },
                "query": {
                    "type": "string",
                    "description": "Text to find in messages, in any case"
                },
                "author": {
                    "type": "string",
                    "description": "Only posts by this member: an address as in `participants`, e.g. principal:hub:<id>"
                },
                "before": {
                    "type": "string",
                    "description": "Only events older than this one: a post's `id` or `msg_id`"
                },
                "since": {
                    "type": "string",
                    "description": "Only events newer than this one: a post's `id` or `msg_id`"
                },
                "watch": {
                    "type": "boolean",
                    "description": "Wait for someone else's post"
                },
                "reply_to": {
                    "type": "string",
                    "description": "Watch: only replies to this message (its `id` or `msg_id`)"
                },
                "include_stopped": {
                    "type": "boolean",
                    "description": "For your owner only: include posts from people you stopped (left out otherwise)"
                }
            },
            "required": ["channel"]
        })
    }

    fn parallelizable(&self) -> bool {
        // Reads are pure + idempotent; multiple ChannelRead calls can
        // safely overlap.
        true
    }

    async fn resolve_call(
        &self,
        params: &serde_json::Value,
        _ctx: &ToolContext,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        check_reply_to(params).map(|()| None)
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        // ChannelRead requires a principal context (the F37 funnel
        // surfaces this), so the bare `execute` path is never hit in
        // production — surface a clear error if it is.
        Err(anyhow::anyhow!(
            "ChannelRead requires a ToolContext (use execute_with_context)"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        // Parse + validate arguments.
        check_reply_to(&params)?;
        let channel_str = params
            .get("channel")
            .and_then(|v| v.as_str())
            .ok_or_else(|| anyhow::anyhow!("ChannelRead requires 'channel' (string)"))?;

        let channel_id = ChannelId::parse(channel_str).ok_or_else(|| {
            anyhow::anyhow!(
                "ChannelRead: '{channel_str}' is not a conversation id (expected 'dm_…', \
                 'chan_…' or 'group:<slug>')"
            )
        })?;
        // ADR-095 D7: an id kept from before a DM moved still reaches it.
        let channel_id = self.port.forwarded(&channel_id).await;

        // ADR-078 D4: a run acting for anyone but the owner reads only its
        // own conversation; every other channel reads as missing.
        let stamp = ctx.acting_for();
        if !stamp.is_owner() && stamp.compartment.channel() != Some(channel_id.as_str()) {
            anyhow::bail!("ChannelRead: channel '{channel_str}' not found");
        }

        let since = params
            .get("since")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let before = params
            .get("before")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let query_text = params
            .get("query")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let author = params
            .get("author")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let author = match author {
            Some(reference) => Some(
                self.port
                    .resolve_actor(&reference)
                    .await
                    .map_err(|e| anyhow::anyhow!("ChannelRead: author: {e}"))?
                    .address,
            ),
            None => None,
        };

        let watch = params
            .get("watch")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let reply_to = params
            .get("reply_to")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());

        let limit = params
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| (n as usize).clamp(1, 1000))
            .unwrap_or(50);

        // Pull the principal id out of the ToolContext. The F37 funnel
        // supplies this; bare `execute` callers (none in production)
        // get a hard error.
        let principal_str = ctx
            .principal_id
            .clone()
            .ok_or_else(|| anyhow::anyhow!("ChannelRead requires a peko context"))?;

        // Resolve membership: a missing channel or a non-member caller is
        // a tool error naming the channel.
        let is_member = match self.port.list_members(&channel_id).await {
            // ADR-049 Phase 1: members are ActorRef-typed. Compare
            // against the caller's principal ActorRef exactly (no
            // cross-kind match on the bare id string).
            Ok(members) => members.contains(&peko_subject::ActorRef::from(
                &peko_subject::PrincipalId(principal_str.clone()),
            )),
            Err(ChannelError::NotFound(_)) => {
                anyhow::bail!("ChannelRead: channel {} not found", channel_id.as_str());
            }
            Err(e) => return Err(anyhow::anyhow!("ChannelRead list_members: {e}")),
        };
        // ADR-155 D2: the notes kept on this conversation's messages for
        // the owner are shown to a run that may write them: an owner run
        // on a conversation its owner is in.
        let owner_view = super::annotate::annotation_refusal(
            self.port.as_ref(),
            &principal_str,
            &channel_id,
            ctx,
        )
        .await
        .is_none();
        // Such a run also reads a conversation its owner is in and the
        // peko is not; everyone else reads only where the peko is a member.
        if !is_member && !owner_view {
            anyhow::bail!(
                "ChannelRead: you are not a member of channel {}",
                channel_id.as_str()
            );
        }
        if !is_member && watch {
            anyhow::bail!(
                "ChannelRead: `watch` works in a conversation you are a member of; you read {} \
                 as your owner's conversation",
                channel_id.as_str()
            );
        }

        let (mut since, mut before, mut reply_to) = (since, before, reply_to);
        for (field, value) in [
            ("ChannelRead: since", &mut since),
            ("ChannelRead: before", &mut before),
            ("ChannelRead: reply_to", &mut reply_to),
        ] {
            if let Some(reference) = value {
                *reference =
                    super::line_of(self.port.as_ref(), &channel_id, field, reference).await?;
            }
        }

        // ADR-126 D2, D3: reaction posts are not events here, so they do not
        // count toward `limit` either; each post carries the reactions on it.
        //
        // Fetch. Search mode (query/author set) runs the store's
        // bounded backward scan; `since` is a forward catch-up walk;
        // the default path is the tail read — the newest `limit`
        // events, parsed at the store without decoding the whole log.
        let (events, has_more, next_cursor) = if watch {
            let filter = WatchFilter {
                principal: peko_subject::PrincipalId(principal_str.clone()),
                hub: self
                    .port
                    .actor_info(&peko_subject::ActorRef::from(&peko_subject::PrincipalId(
                        principal_str.clone(),
                    )))
                    .await
                    .hub_address(),
                me: self
                    .port
                    .actor_info(&peko_subject::ActorRef::from(&peko_subject::PrincipalId(
                        principal_str.clone(),
                    )))
                    .await
                    .address,
                name: {
                    let name = ctx.principal_name.clone().unwrap_or_default();
                    let actor = self
                        .port
                        .actor_info(&peko_subject::ActorRef::from(&peko_subject::PrincipalId(
                            principal_str.clone(),
                        )))
                        .await;
                    if peko_channel::short_name_unambiguous(
                        &self.port.participants(&channel_id).await?,
                        &name,
                        &actor.address,
                    ) {
                        name
                    } else {
                        String::new()
                    }
                },
                author,
                text: query_text.map(|t| t.to_lowercase()),
                reply_to,
            };
            self.watch(&channel_id, since, &filter, limit, ctx).await?
        } else if query_text.is_some() || author.is_some() {
            let q = peko_channel::ChannelQuery {
                text: query_text,
                author,
                before,
                limit,
            };
            let page = self
                .port
                .search(&channel_id, &q)
                .await
                .map_err(|e| anyhow::anyhow!("ChannelRead search: {e}"))?;
            let line = |id: &str| id.parse::<u64>().unwrap_or_default();
            let after = since.as_deref().map(line);
            // The scan goes back; `since` is where it ends.
            let ended = after.is_some_and(|after| {
                page.resume_before
                    .as_deref()
                    .is_some_and(|resume| line(resume) <= after + 1)
                    || page.events.iter().any(|(id, _)| line(id) <= after)
            });
            let events = page
                .events
                .into_iter()
                .filter(|(id, _)| after.is_none_or(|after| line(id) > after))
                .collect();
            (
                events,
                page.has_more && !ended,
                page.resume_before.filter(|_| !ended),
            )
        } else {
            match &since {
                Some(s) => {
                    // The store's checkpoint is an inclusive line offset;
                    // `since` names the last event the caller has seen,
                    // so its own line is dropped to return strictly newer
                    // events (a fed-back `next_cursor` must not repeat).
                    let items: Vec<_> = self
                        .port
                        .peek_with_ids(&channel_id, &Checkpoint(s.clone()))
                        .await
                        .map_err(|e| anyhow::anyhow!("ChannelRead peek: {e}"))?
                        .into_iter()
                        .filter(|(id, ev)| id != s && ev.reaction().is_none())
                        .collect();
                    let has_more = items.len() > limit;
                    let page: Vec<_> = items.into_iter().take(limit).collect();
                    let next_cursor = page.last().map(|(id, _)| id.clone());
                    (page, has_more, next_cursor)
                }
                None => {
                    let mut events: Vec<(TaskId, ChannelEvent)> = Vec::new();
                    let mut before = before;
                    loop {
                        let mut page = self
                            .port
                            .peek_tail(&channel_id, limit - events.len(), before.as_ref())
                            .await
                            .map_err(|e| anyhow::anyhow!("ChannelRead peek_tail: {e}"))?;
                        before = page
                            .events
                            .first()
                            .filter(|_| page.has_more)
                            .map(|(id, _)| id.clone());
                        page.events.retain(|(_, ev)| ev.reaction().is_none());
                        page.events.append(&mut events);
                        events = page.events;
                        // Reactions took places in the page: read further back.
                        if events.len() >= limit || before.is_none() {
                            break (events, before.is_some(), before);
                        }
                    }
                }
            }
        };

        // Reading marks everything up to the newest returned line as
        // seen by this session (2026-09-12): the `{{session_context}}`
        // digest advances its read mark on the same (channel, session)
        // pair, so a post the agent just read here never re-reports as
        // "new". Captured before the events are consumed below; the
        // store's monotonic guard keeps a backward page (`before`)
        // from rewinding the mark.
        let max_seen = events.last().map(|(id, _)| id.clone());
        let returned: std::collections::HashSet<String> =
            events.iter().map(|(id, _)| id.clone()).collect();

        // ADR-133 D10: what someone the peko stopped wrote is left out,
        // with a count; an owner run may ask for it.
        let include_stopped = ctx.acting_for().is_owner()
            && params
                .get("include_stopped")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
        let stopped = match (&ctx.workspace, include_stopped) {
            (Some(workspace), false) => {
                crate::principal::stopped_view::keys_for_workspace(workspace)
            }
            _ => std::collections::HashSet::new(),
        };
        let (events, hidden) =
            crate::principal::stopped_view::hide(self.port.as_ref(), &stopped, events);
        let hidden = hidden.line(self.port.as_ref()).await;
        let reactions = if events.is_empty() {
            peko_channel::Reactions::default()
        } else {
            self.port.reactions(&channel_id).await.unwrap_or_default()
        };
        let annotations = if events.is_empty() || !owner_view {
            peko_channel::ChannelAnnotations::default()
        } else {
            self.port.annotations(&channel_id).await.unwrap_or_default()
        };

        // Serialize each event with its line-number id merged in, so
        // the caller can thread replies (`parent`) and page cursors.
        let events = events
            .into_iter()
            .map(|(id, ev)| {
                let mut v = serde_json::to_value(&ev)?;
                if let serde_json::Value::Object(map) = &mut v {
                    // The result names the channel once; the proof of who
                    // wrote a post is the runtime's to check.
                    for field in ["channel", "from", "proof"] {
                        map.remove(field);
                    }
                    map.insert("id".into(), serde_json::Value::String(id));
                    if let ChannelEvent::Posted {
                        msg_id: Some(msg_id),
                        ..
                    } = &ev
                    {
                        let on = reactions.on(msg_id);
                        if !on.is_empty() {
                            map.insert("reactions".into(), serde_json::to_value(on)?);
                        }
                        let noted = annotations.on(msg_id);
                        if !noted.is_empty() {
                            map.insert("annotations".into(), serde_json::to_value(noted)?);
                        }
                    }
                }
                Ok(v)
            })
            .collect::<serde_json::Result<Vec<_>>>()?;

        // Advance the session's digest read mark to the newest returned
        // line — only on success and only when the page was non-empty.
        // Best-effort: a persistence failure must not fail the read.
        // The marks are keyed per principal: every trunk shares one id
        // (`channel_digest::session_channel_state`).
        // A conversation the peko only reads as its owner's keeps no read
        // position or waiting list for it: nothing there waits on it.
        if let (true, Some(session_id), Some(mark)) = (
            is_member,
            ctx.session_id.clone().filter(|s| !s.is_empty()),
            max_seen,
        ) {
            let address = self
                .port
                .actor_info(&peko_subject::ActorRef::from(&peko_subject::PrincipalId(
                    principal_str.clone(),
                )))
                .await
                .address;
            let state = crate::principal::channel_digest::session_channel_state(
                self.port.as_ref(),
                &channel_id,
                &principal_str,
                &session_id,
                &[principal_str.as_str(), address.as_str()],
                true,
            )
            .await;
            let session_key = peko_session::principal_session_key(&principal_str, &session_id);
            if let Err(e) = self
                .port
                .advance_read_mark(&channel_id, &session_key, mark)
                .await
            {
                tracing::debug!("ChannelRead: advance_read_mark failed: {e}");
            }
            // Posts this read returned are no longer waiting on the
            // session (`peko_channel::attention`).
            match state.map(|s| s.waiting) {
                Ok(waiting) if waiting.iter().any(|w| returned.contains(&w.id)) => {
                    let left = waiting
                        .into_iter()
                        .filter(|w| !returned.contains(&w.id))
                        .collect();
                    if let Err(e) = self
                        .port
                        .set_attention(&channel_id, &session_key, left)
                        .await
                    {
                        tracing::debug!("ChannelRead: set_attention failed: {e}");
                    }
                }
                Ok(_) => {}
                Err(e) => tracing::debug!("ChannelRead: attention failed: {e}"),
            }
        }

        let binding = self
            .port
            .binding_for(&channel_id, &peko_subject::PrincipalId(principal_str))
            .await?;
        let participants: Vec<_> = self
            .port
            .participants(&channel_id)
            .await?
            .into_iter()
            .map(|p| {
                let mut shown = json!({"address": p.address});
                for (field, value) in [
                    ("name", p.name),
                    ("display_name", p.display_name),
                    ("handle", p.handle),
                ] {
                    if let Some(value) = value {
                        shown[field] = json!(value);
                    }
                }
                shown
            })
            .collect();
        let mut out = json!({
            "channel": channel_id.as_str(),
            "kind": self.port.conversation_kind(&channel_id).await?,
            "events": events,
            "participants": participants,
            "wake": binding.map(|b| b.wake),
            "has_more": has_more,
            "next_cursor": next_cursor,
        });
        if let Some(hidden) = hidden {
            out["hidden"] = json!(hidden);
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use peko_channel::{ChannelConfig, ChannelStore, CreateOpts, PostMsg};
    use peko_subject::{ActorRef, PrincipalId};
    use serde_json::json;

    /// A real file-backed channel store holding one channel created by
    /// alice, with bob (a user) invited.
    struct Fixture {
        _dir: tempfile::TempDir,
        store: Arc<ChannelStore>,
        tool: ChannelReadTool,
        alice: PrincipalId,
        channel: ChannelId,
    }

    impl Fixture {
        async fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let store = Arc::new(ChannelStore::new(ChannelConfig {
                runtime_dir: dir.path().to_path_buf(),
                shared_dir: None,
            }));
            let alice = PrincipalId::generate();
            let channel = store
                .create(
                    &alice,
                    CreateOpts {
                        name: "team".into(),
                        ..CreateOpts::default()
                    },
                )
                .await
                .unwrap();
            store
                .invite(&channel, &alice, &ActorRef::User("bob".into()))
                .await
                .unwrap();
            Self {
                tool: ChannelReadTool::new(store.clone()),
                _dir: dir,
                store,
                alice,
                channel,
            }
        }

        async fn post(&self, author: &ActorRef, text: &str) -> String {
            self.store
                .post(&self.channel, author, PostMsg::root(text))
                .await
                .unwrap()
        }

        fn ctx(&self, session: Option<&str>) -> ToolContext {
            let ctx = ToolContext::for_hook_run("run", "tc", CHANNEL_READ_TOOL_NAME)
                .with_acting_for(peko_tools_core::ActingFor::runtime())
                .with_principal_id(self.alice.0.clone())
                .with_principal_name("alice");
            match session {
                Some(s) => ctx.with_session_id(s),
                None => ctx,
            }
        }

        async fn read(&self, mut params: serde_json::Value) -> serde_json::Value {
            params["channel"] = json!(self.channel.as_str());
            self.tool
                .execute_with_context(params, &self.ctx(None))
                .await
                .unwrap()
        }
    }

    fn texts(page: &serde_json::Value) -> Vec<String> {
        page["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| match e["kind"].as_str().unwrap() {
                "posted" => e["text"].as_str().unwrap().to_string(),
                other => format!("<{other}>"),
            })
            .collect()
    }

    /// Without a cursor the newest `limit` events come back; `next_cursor`
    /// pages backward through `before` until the channel's start.
    #[tokio::test]
    async fn tail_read_pages_backward_to_the_start() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        let first = fx.post(&alice, "first").await;
        fx.post(&alice, "second").await;

        let page = fx.read(json!({ "limit": 2 })).await;
        assert_eq!(texts(&page), ["first", "second"]);
        assert_eq!(page["has_more"], true);
        assert_eq!(page["next_cursor"], first.as_str());
        assert_eq!(
            page["events"][0]["id"],
            first.as_str(),
            "events carry their ids"
        );

        let mut seen = Vec::new();
        let mut before = page["next_cursor"].clone();
        while !before.is_null() {
            let older = fx.read(json!({ "limit": 1, "before": before })).await;
            seen.extend(texts(&older));
            before = older["next_cursor"].clone();
        }
        assert_eq!(
            seen.last().map(String::as_str),
            Some("<created>"),
            "{seen:?}"
        );
        assert!(
            !seen.iter().any(|t| t == "first" || t == "second"),
            "{seen:?}"
        );
    }

    /// `since` returns only events strictly after the cursor, oldest first,
    /// and `next_cursor` continues the forward walk.
    #[tokio::test]
    async fn since_walks_forward_from_the_cursor() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        let first = fx.post(&alice, "first").await;
        let second = fx.post(&alice, "second").await;
        fx.post(&alice, "third").await;

        let page = fx.read(json!({ "since": first, "limit": 1 })).await;
        assert_eq!(texts(&page), ["second"]);
        assert_eq!(page["has_more"], true);
        assert_eq!(page["next_cursor"], second.as_str());

        let page = fx.read(json!({ "since": second })).await;
        assert_eq!(texts(&page), ["third"]);
        assert_eq!(page["has_more"], false);

        // Exactly `limit` events remaining: complete, nothing more.
        let page = fx.read(json!({ "since": first, "limit": 2 })).await;
        assert_eq!(texts(&page), ["second", "third"]);
        assert_eq!(page["has_more"], false);
    }

    /// `limit` is clamped to 1..=1000 events.
    #[tokio::test]
    async fn limit_is_clamped_to_one_through_a_thousand() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        for i in 0..1005 {
            fx.post(&alice, &format!("m{i}")).await;
        }
        let page = fx.read(json!({ "limit": 0 })).await;
        assert_eq!(texts(&page), ["m1004"]);
        let page = fx.read(json!({ "limit": 5000 })).await;
        assert_eq!(page["events"].as_array().unwrap().len(), 1000);
        assert_eq!(page["has_more"], true);
        assert_eq!(texts(&page).last().map(String::as_str), Some("m1004"));
    }

    #[tokio::test]
    async fn missing_channel_and_non_member_are_errors() {
        let fx = Fixture::new().await;
        let got = fx
            .tool
            .execute_with_context(json!({ "channel": "chan_zzzzzzzz" }), &fx.ctx(None))
            .await
            .unwrap_err();
        assert_eq!(
            got.to_string(),
            "ChannelRead: channel chan_zzzzzzzz not found"
        );

        let outsider = ToolContext::for_hook_run("run", "tc", CHANNEL_READ_TOOL_NAME)
            .with_acting_for(peko_tools_core::ActingFor::runtime())
            .with_principal_id(PrincipalId::generate().0);
        let got = fx
            .tool
            .execute_with_context(json!({ "channel": fx.channel.as_str() }), &outsider)
            .await
            .unwrap_err();
        assert!(
            got.to_string().contains("you are not a member of channel"),
            "{got}"
        );
    }

    #[tokio::test]
    async fn malformed_calls_are_rejected() {
        let fx = Fixture::new().await;
        for params in [json!({}), json!({ "channel": "not-a-chan-id" })] {
            assert!(
                fx.tool
                    .execute_with_context(params.clone(), &fx.ctx(None))
                    .await
                    .is_err(),
                "{params}"
            );
        }
        let no_principal = ToolContext::for_hook_run("run", "tc", CHANNEL_READ_TOOL_NAME)
            .with_acting_for(peko_tools_core::ActingFor::runtime());
        let error = fx
            .tool
            .execute_with_context(json!({ "channel": fx.channel.as_str() }), &no_principal)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("peko context"), "{error}");
        assert!(fx
            .tool
            .execute(json!({ "channel": fx.channel.as_str() }))
            .await
            .is_err());
    }

    /// Search mode matches text case-insensitively and narrows by author.
    #[tokio::test]
    async fn search_filters_by_text_and_author() {
        let fx = Fixture::new().await;
        let bob = ActorRef::User("bob".into());
        let bobs = fx.post(&bob, "deploy the release").await;
        fx.post(&ActorRef::from(&fx.alice), "release notes drafted")
            .await;
        fx.post(&bob, "unrelated").await;

        let got = fx.read(json!({ "query": "RELEASE" })).await;
        let mut found = texts(&got);
        found.sort();
        assert_eq!(found, ["deploy the release", "release notes drafted"]);

        let got = fx
            .read(json!({ "query": "release", "author": "user:local:bob" }))
            .await;
        assert_eq!(texts(&got), ["deploy the release"]);
        assert_eq!(
            got["events"][0]["id"],
            bobs.as_str(),
            "the match carries its id"
        );
    }

    /// Reading advances the session's digest read mark to the newest
    /// returned line; paging backward never rewinds it, and a read without
    /// a session leaves marks alone.
    #[tokio::test]
    async fn reads_advance_the_session_read_mark_monotonically() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        let first = fx.post(&alice, "one").await;
        let newest = fx.post(&alice, "two").await;

        fx.tool
            .execute_with_context(json!({ "channel": fx.channel.as_str() }), &fx.ctx(None))
            .await
            .unwrap();
        assert_eq!(
            fx.store.read_mark(&fx.channel, "sess-xyz").await.unwrap(),
            None
        );

        fx.tool
            .execute_with_context(
                json!({ "channel": fx.channel.as_str() }),
                &fx.ctx(Some("sess-xyz")),
            )
            .await
            .unwrap();
        assert_eq!(
            fx.store.read_mark(&fx.channel, "sess-xyz").await.unwrap(),
            Some(newest.clone())
        );

        fx.tool
            .execute_with_context(
                json!({ "channel": fx.channel.as_str(), "before": newest, "limit": 1 }),
                &fx.ctx(Some("sess-xyz")),
            )
            .await
            .unwrap();
        assert_eq!(
            fx.store.read_mark(&fx.channel, "sess-xyz").await.unwrap(),
            Some(newest),
            "a backward page (ending at {first}) must not rewind the mark"
        );
    }

    /// A read clears the waiting posts it returned, and only those, for
    /// the reading session only.
    #[tokio::test]
    async fn a_read_clears_the_waiting_posts_it_returned() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        let older = fx.post(&alice, "older").await;
        let newer = fx.post(&alice, "newer").await;
        let item = |id: &str| peko_channel::AttentionItem {
            id: id.to_string(),
            author: "prin_other".into(),
            at: "t".into(),
            preview: "p".into(),
        };
        for session in ["sess-a", "sess-b"] {
            fx.store
                .set_attention(&fx.channel, session, vec![item(&older), item(&newer)])
                .await
                .unwrap();
        }

        fx.tool
            .execute_with_context(
                json!({ "channel": fx.channel.as_str(), "limit": 1 }),
                &fx.ctx(Some("sess-a")),
            )
            .await
            .unwrap();
        assert_eq!(
            fx.store.attention(&fx.channel, "sess-a").await.unwrap(),
            vec![item(&older)],
            "only the returned post is cleared"
        );
        assert_eq!(
            fx.store
                .attention(&fx.channel, "sess-b")
                .await
                .unwrap()
                .len(),
            2,
            "another session's list is untouched"
        );
    }

    /// Every principal's trunk has the same session id. One principal's
    /// trunk reading a group clears its own read mark and waiting list,
    /// never another principal's; a trunk still on the raw-id entry
    /// adopts it, less its own posts.
    #[tokio::test]
    async fn trunk_reads_are_per_principal() {
        let fx = Fixture::new().await;
        let carol = PrincipalId::generate();
        fx.store
            .invite(&fx.channel, &fx.alice, &ActorRef::from(&carol))
            .await
            .unwrap();
        let post = fx.post(&ActorRef::User("bob".into()), "deploy done").await;
        let item = |author: &str| peko_channel::AttentionItem {
            id: post.clone(),
            author: author.into(),
            at: "t".into(),
            preview: "p".into(),
        };
        let trunk = peko_session::SessionId::from(peko_session::TRUNK_SESSION_LITERAL).to_string();
        let alice_key = peko_session::principal_session_key(&fx.alice.0, &trunk);
        let carol_key = peko_session::principal_session_key(&carol.0, &trunk);
        fx.store
            .set_attention(&fx.channel, &carol_key, vec![item("prin_other")])
            .await
            .unwrap();
        // Alice's trunk predates the keying: its state is the raw entry.
        fx.store
            .set_attention(
                &fx.channel,
                &trunk,
                vec![item("prin_other"), item(&fx.alice.0)],
            )
            .await
            .unwrap();
        fx.store
            .advance_read_mark(&fx.channel, &trunk, "0".into())
            .await
            .unwrap();
        fx.post(&ActorRef::from(&fx.alice), "later").await;

        let carol_ctx = ToolContext::for_hook_run("run", "tc", CHANNEL_READ_TOOL_NAME)
            .with_acting_for(peko_tools_core::ActingFor::runtime())
            .with_principal_id(carol.0.clone())
            .with_principal_name("carol")
            .with_session_id(trunk.clone());
        fx.tool
            .execute_with_context(json!({ "channel": fx.channel.as_str() }), &carol_ctx)
            .await
            .unwrap();
        assert!(fx
            .store
            .attention(&fx.channel, &carol_key)
            .await
            .unwrap()
            .is_empty());
        assert!(fx
            .store
            .read_mark(&fx.channel, &carol_key)
            .await
            .unwrap()
            .is_some());
        assert_eq!(
            fx.store.read_mark(&fx.channel, &alice_key).await.unwrap(),
            None,
            "carol's read must not move alice's trunk"
        );
        assert_eq!(
            fx.store.attention(&fx.channel, &trunk).await.unwrap().len(),
            2
        );

        // Alice reads only the newest post: her trunk adopts the raw
        // entry; the older post still waits, her own is dropped.
        fx.tool
            .execute_with_context(
                json!({ "channel": fx.channel.as_str(), "limit": 1 }),
                &fx.ctx(Some(&trunk)),
            )
            .await
            .unwrap();
        assert_eq!(
            fx.store.attention(&fx.channel, &alice_key).await.unwrap(),
            vec![item("prin_other")]
        );
    }

    // -- watch -------------------------------------------------------------

    /// Run `call` while `posts` happen 50 ms later, failing after 10 s.
    async fn while_posting<F, P>(call: F, posts: P) -> anyhow::Result<serde_json::Value>
    where
        F: std::future::Future<Output = anyhow::Result<serde_json::Value>>,
        P: std::future::Future<Output = ()>,
    {
        let posts = async {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            posts.await;
        };
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(call, posts)
        })
        .await
        .expect("watch never returned");
        result
    }

    /// A watch waits past the caller's own posts and a user's @mention of
    /// it (that wakes the group's session instead), and returns the next
    /// post that is for it to see.
    #[tokio::test]
    async fn watch_returns_the_next_post_by_someone_else() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        let bob = ActorRef::User("bob".into());
        fx.post(&alice, "before the watch").await;

        let page = while_posting(
            fx.tool.execute_with_context(
                json!({ "channel": fx.channel.as_str(), "watch": true }),
                &fx.ctx(Some("sess-w")),
            ),
            async {
                fx.post(&alice, "my own note").await;
                fx.post(&bob, "@alice are you there?").await;
                fx.post(&bob, "never mind, found it").await;
            },
        )
        .await
        .unwrap();
        assert_eq!(texts(&page), ["never mind, found it"]);
        assert_eq!(page["has_more"], false);
        let cursor = page["next_cursor"].as_str().unwrap().to_string();
        assert_eq!(page["events"][0]["id"], cursor.as_str());
        assert_eq!(
            fx.store.read_mark(&fx.channel, "sess-w").await.unwrap(),
            Some(cursor.clone()),
            "a watch result counts as read"
        );

        // Posts already past `since` return at once.
        fx.post(&bob, "one more").await;
        let page = fx.read(json!({ "watch": true, "since": cursor })).await;
        assert_eq!(texts(&page), ["one more"]);
    }

    /// `reply_to` waits for an answer to one post, ignoring other traffic.
    #[tokio::test]
    async fn watch_reply_to_waits_for_the_answer() {
        let fx = Fixture::new().await;
        let bob = ActorRef::User("bob".into());
        // Someone else's question: a reply to the watcher's own post would
        // start its turn by itself (ADR-126 D7).
        let question = fx.post(&bob, "what is the status?").await;

        let page = while_posting(
            fx.tool.execute_with_context(
                json!({ "channel": fx.channel.as_str(), "watch": true, "reply_to": question }),
                &fx.ctx(None),
            ),
            async {
                fx.post(&bob, "unrelated chatter").await;
                fx.store
                    .post(
                        &fx.channel,
                        &bob,
                        PostMsg::reply(question.clone(), "all green"),
                    )
                    .await
                    .unwrap();
            },
        )
        .await
        .unwrap();
        assert_eq!(texts(&page), ["all green"]);
    }

    /// On a DM a user's posts drive the bound session, replies too
    /// (ADR-126 D7), so a watch there skips them, and reactions too (D2);
    /// another principal's post ends the watch.
    #[tokio::test]
    async fn watch_on_a_dm_skips_user_messages() {
        let fx = Fixture::new().await;
        let bob = ActorRef::User("bob".into());
        let dm = fx
            .store
            .ensure_dm(&fx.alice, &bob, "/user-bob")
            .await
            .unwrap();

        let page = while_posting(
            fx.tool.execute_with_context(
                json!({ "channel": dm.as_str(), "watch": true }),
                &fx.ctx(None),
            ),
            async {
                let root = fx.store.post(&dm, &bob, PostMsg::root("hi")).await.unwrap();
                fx.store
                    .post(&dm, &bob, PostMsg::reply(root.clone(), "a follow-up"))
                    .await
                    .unwrap();
                let root_id = fx
                    .store
                    .peek_with_ids(&dm, &Checkpoint::zero())
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|(id, _)| *id == root)
                    .and_then(|(_, ev)| match ev {
                        ChannelEvent::Posted { msg_id, .. } => msg_id,
                        _ => None,
                    })
                    .unwrap();
                fx.store
                    .post(&dm, &bob, PostMsg::reaction(root_id, "👍", false))
                    .await
                    .unwrap();
                fx.store
                    .post_attributed(
                        &dm,
                        &ActorRef::from(&fx.alice),
                        "principal:local:prin_other",
                        PostMsg::root("a note from another peko"),
                    )
                    .await
                    .unwrap();
            },
        )
        .await
        .unwrap();
        assert_eq!(texts(&page), ["a note from another peko"]);
    }

    /// Aborting the call ends the watch with an error.
    #[tokio::test]
    async fn watch_ends_when_aborted() {
        let fx = Fixture::new().await;
        let signal = peko_tools_core::AbortSignal::new();
        let ctx = signal
            .create_context("run", "tc", CHANNEL_READ_TOOL_NAME)
            .with_acting_for(peko_tools_core::ActingFor::runtime())
            .with_principal_id(fx.alice.0.clone());
        let err = while_posting(
            fx.tool.execute_with_context(
                json!({ "channel": fx.channel.as_str(), "watch": true }),
                &ctx,
            ),
            async { signal.abort() },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("cancelled"), "{err}");
    }

    #[tokio::test]
    async fn reply_to_needs_watch() {
        let fx = Fixture::new().await;
        let err = fx
            .tool
            .execute_with_context(
                json!({ "channel": fx.channel.as_str(), "reply_to": "m1" }),
                &fx.ctx(None),
            )
            .await
            .unwrap_err();
        assert!(err.to_string().contains("needs 'watch'"), "{err}");
    }

    /// ADR-126 D2, D3: reaction posts are not events in a read; each post
    /// carries the reactions on it, with who put them there.
    #[tokio::test]
    async fn reads_show_reactions_on_posts_not_as_events() {
        let fx = Fixture::new().await;
        let bob = ActorRef::User("bob".into());
        let line = fx.post(&ActorRef::from(&fx.alice), "deploy done").await;
        let page = fx.read(json!({})).await;
        let msg_id = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == line)
            .and_then(|e| e["msg_id"].as_str())
            .unwrap()
            .to_string();
        fx.store
            .post(&fx.channel, &bob, PostMsg::reaction(&msg_id, "🎉", false))
            .await
            .unwrap();
        let page = fx.read(json!({})).await;
        let events = page["events"].as_array().unwrap();
        assert!(
            events.iter().all(|e| e.get("react").is_none()),
            "reaction posts are not events: {page}"
        );
        let post = events
            .iter()
            .find(|e| e["msg_id"] == msg_id.as_str())
            .unwrap();
        assert_eq!(
            post["reactions"],
            json!([{ "emoji": "🎉", "by": ["user:local:bob"] }])
        );
    }

    /// `limit` counts messages: reactions among them take no place, in any
    /// way of reading.
    #[tokio::test]
    async fn reactions_do_not_count_toward_the_limit() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        let bob = ActorRef::User("bob".into());
        let start = fx.post(&bob, "start").await;
        let first = fx.post(&alice, "first").await;
        let page = fx.read(json!({ "since": start })).await;
        let msg_id = page["events"][0]["msg_id"].as_str().unwrap().to_string();
        let react = |emoji: &'static str| {
            fx.store.post(
                &fx.channel,
                &alice,
                PostMsg::reaction(&msg_id, emoji, false),
            )
        };
        for emoji in ["🎉", "👍"] {
            react(emoji).await.unwrap();
        }
        fx.post(&alice, "second").await;
        let third = fx.post(&alice, "third").await;
        for emoji in ["👀", "🚀", "❤️"] {
            react(emoji).await.unwrap();
        }

        let page = fx.read(json!({ "limit": 3 })).await;
        assert_eq!(texts(&page), ["first", "second", "third"]);
        assert_eq!(page["has_more"], true, "`start` is older: {page}");
        assert_eq!(page["next_cursor"], first.as_str());
        let older = fx.read(json!({ "limit": 1, "before": first })).await;
        assert_eq!(texts(&older), ["start"]);

        let me = fx.store.actor_info(&alice).await.address;
        let page = fx.read(json!({ "limit": 3, "author": me })).await;
        assert_eq!(texts(&page), ["first", "second", "third"]);

        let page = fx.read(json!({ "limit": 2, "since": start })).await;
        assert_eq!(texts(&page), ["first", "second"]);
        assert_eq!(page["has_more"], true);
        let page = fx
            .read(json!({ "limit": 1, "since": page["next_cursor"] }))
            .await;
        assert_eq!(texts(&page), ["third"]);
        assert_eq!(page["has_more"], false, "only reactions follow: {page}");
        assert_eq!(page["next_cursor"], third.as_str());
    }

    /// `since`, `before` and `reply_to` take a post's `msg_id` as well as
    /// its line `id`, and refuse one that names no message.
    #[tokio::test]
    async fn cursors_take_a_posts_msg_id() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        fx.post(&alice, "first").await;
        let second = fx.post(&alice, "second").await;
        fx.post(&alice, "third").await;
        let page = fx.read(json!({})).await;
        let msg_id = page["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["id"] == second)
            .unwrap()["msg_id"]
            .clone();

        let page = fx.read(json!({ "since": msg_id })).await;
        assert_eq!(texts(&page), ["third"]);
        let page = fx.read(json!({ "before": msg_id, "limit": 1 })).await;
        assert_eq!(texts(&page), ["first"]);

        for params in [
            json!({ "since": "msg_nope" }),
            json!({ "before": "msg_nope" }),
            json!({ "reply_to": "msg_nope", "watch": true }),
        ] {
            let field = params.as_object().unwrap().keys().next().unwrap().clone();
            let mut call = params;
            call["channel"] = json!(fx.channel.as_str());
            let err = fx
                .tool
                .execute_with_context(call, &fx.ctx(None))
                .await
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("msg_nope is not a message in"),
                "{field}: {err}"
            );
        }
    }

    /// A watch for replies takes the `msg_id` of the message replied to.
    #[tokio::test]
    async fn watch_reply_to_takes_a_msg_id() {
        let fx = Fixture::new().await;
        let bob = ActorRef::User("bob".into());
        let question = fx.post(&bob, "what is the status?").await;
        let page = fx.read(json!({})).await;
        let msg_id = page["events"].as_array().unwrap().last().unwrap()["msg_id"].clone();
        fx.post(&bob, "unrelated").await;
        fx.store
            .post(
                &fx.channel,
                &bob,
                PostMsg::reply(question.clone(), "all green"),
            )
            .await
            .unwrap();
        let page = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            fx.read(json!({ "watch": true, "since": question, "reply_to": msg_id })),
        )
        .await
        .expect("the reply ends the watch");
        assert_eq!(texts(&page), ["all green"]);
    }

    /// A search stops at `since`: nothing older is returned, and there is
    /// no older page to ask for.
    #[tokio::test]
    async fn a_search_stops_at_since() {
        let fx = Fixture::new().await;
        let alice = ActorRef::from(&fx.alice);
        fx.post(&alice, "release one").await;
        let mark = fx.post(&alice, "release two").await;
        fx.post(&alice, "release three").await;

        let page = fx.read(json!({ "query": "release", "since": mark })).await;
        assert_eq!(texts(&page), ["release three"]);
        assert_eq!(page["has_more"], false, "{page}");
        assert!(page["next_cursor"].is_null(), "{page}");

        // Without it, the older ones are there.
        let page = fx.read(json!({ "query": "release" })).await;
        assert_eq!(page["events"].as_array().unwrap().len(), 3);
    }

    /// The result names each thing once and leaves out what only the
    /// runtime uses.
    #[tokio::test]
    async fn a_read_leaves_out_what_only_the_runtime_uses() {
        let fx = Fixture::new().await;
        fx.post(&ActorRef::from(&fx.alice), "hello").await;
        let page = fx.read(json!({})).await;
        for event in page["events"].as_array().unwrap() {
            for field in ["channel", "from", "proof"] {
                assert!(event.get(field).is_none(), "{field}: {event}");
            }
        }
        for field in ["binding", "hidden"] {
            assert!(page.get(field).is_none(), "{field}: {page}");
        }
        for person in page["participants"].as_array().unwrap() {
            assert!(person["address"].is_string(), "{person}");
            for field in person.as_object().unwrap().keys() {
                assert!(
                    ["address", "name", "display_name", "handle"].contains(&field.as_str()),
                    "{person}"
                );
            }
        }
    }
}
