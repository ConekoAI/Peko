//! `Annotate` — a note on one message, for the owner (ADR-155 D1, D2).
//!
//! An annotation is kept on this computer beside the conversation
//! (`channels/<id>/annotations.json`), never in its log: it is not a
//! post, is sent to no one and wakes no one. Peko Chat draws it under the
//! message it is on, for the owner only.
//!
//! Who may write one: a run acting for the owner, on any conversation
//! the owner is a member of (the peko itself need not be); and a turn
//! sitting in on a conversation (D4), on that conversation. Every other
//! run is refused: an annotation is the owner's view, and a visitor's
//! turn has no business writing in it.

use std::sync::Arc;

use async_trait::async_trait;
use peko_channel::annotations::{MAX_LABEL_CHARS, MAX_PER_AUTHOR_PER_MESSAGE, MAX_TEXT_CHARS};
use peko_channel::{AnnotationRef, AnnotationWrite, ChannelId, ChannelPort};
use peko_subject::{ActorRef, PrincipalId};
use peko_tools_core::{Tool, ToolContext};
use serde_json::json;

/// Wire name registered with the ToolingRuntime.
pub const ANNOTATE_TOOL_NAME: &str = "Annotate";

/// Write or remove an annotation on a message of one of the owner's
/// conversations.
pub struct AnnotateTool {
    port: Arc<dyn ChannelPort>,
}

impl AnnotateTool {
    #[must_use]
    pub fn new(port: Arc<dyn ChannelPort>) -> Self {
        Self { port }
    }
}

/// Why the calling run may not annotate (or read the annotations of)
/// `channel`, if it may not (ADR-155 D2).
pub(crate) async fn annotation_refusal(
    port: &dyn ChannelPort,
    principal: &str,
    channel: &ChannelId,
    ctx: &ToolContext,
) -> Option<String> {
    let stamp = ctx.acting_for();
    // ADR-155 D4: a turn sitting in on this conversation.
    if crate::principal::sit_in::is_sit_in_turn(principal, channel, ctx) {
        return None;
    }
    if !stamp.is_owner() {
        return Some(format!(
            "annotations are your owner's own view of their conversations. Only a turn acting \
             for your owner, or one sitting in on a conversation, writes them; this turn acts \
             for {}",
            crate::security::floor::shown_actor(&stamp.actor)
        ));
    }
    if !crate::principal::owner_conversations::owner_is_in(port, principal, channel).await {
        return Some(format!(
            "your owner is not in a conversation `{}` on this computer; an annotation is \
             written on a message of a conversation they are a member of",
            channel.as_str()
        ));
    }
    None
}

const NEEDS_TEXT: &str = "Annotate requires 'text' (or `remove: true` to take one off)";

#[async_trait]
impl Tool for AnnotateTool {
    fn name(&self) -> &'static str {
        ANNOTATE_TOOL_NAME
    }

    fn description(&self) -> String {
        format!(
            r#"Write a note on one message of a conversation your owner is in. Peko Chat shows it under that message, with your name and the label, to your owner only. An annotation is not a post: it is kept on this computer, is not sent to the conversation's other members, wakes no one and is not in the conversation's log. Your owner can remove any of them.

You have one annotation per label on a message: writing it again replaces it. `remove: true` takes yours with that label off instead.

Works for a turn acting for your owner, on any conversation they are a member of, whether or not you are; and for a turn sitting in on a conversation, on that conversation.

Limits: text {MAX_TEXT_CHARS} characters, label {MAX_LABEL_CHARS}, {MAX_PER_AUTHOR_PER_MESSAGE} annotations of yours on one message. With `remove`, a `removed` of `null` in the result means there was none."#
        )
    }

    fn parameters(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "on": {
                    "type": "string",
                    "description": "The message: its `msg_id` or `id` from ChannelRead."
                },
                "text": {
                    "type": "string",
                    "description": "The annotation's text. Needed unless `remove` is true."
                },
                "label": {
                    "type": "string",
                    "description": "A few words saying what the text is (for example \"English\" or \"Note\"); optional."
                },
                "channel": {
                    "type": "string",
                    "description": "The conversation's id (`dm_…`, `chan_…` or `group:<slug>`). Default: this turn's own conversation."
                },
                "remove": {
                    "type": "boolean",
                    "description": "Remove your annotation with this `label` on the message instead of writing one."
                }
            },
            "required": ["on"]
        })
    }

    fn parallelizable(&self) -> bool {
        // Read-modify-write of one file per conversation: calls apply in order.
        false
    }

    async fn resolve_call(
        &self,
        params: &serde_json::Value,
        _ctx: &ToolContext,
    ) -> anyhow::Result<Option<serde_json::Value>> {
        let text = params["text"].as_str().unwrap_or_default();
        anyhow::ensure!(
            params["remove"] == true || !text.trim().is_empty(),
            NEEDS_TEXT
        );
        Ok(None)
    }

    async fn execute(&self, _params: serde_json::Value) -> anyhow::Result<serde_json::Value> {
        Err(anyhow::anyhow!(
            "Annotate requires a ToolContext (use execute_with_context)"
        ))
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<serde_json::Value> {
        let text_of = |key: &str| {
            params
                .get(key)
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        };
        let on = text_of("on")
            .ok_or_else(|| anyhow::anyhow!("Annotate requires 'on' (a message's msg_id)"))?;
        let principal = ctx
            .principal_id
            .as_deref()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Annotate requires a peko"))?;
        let stamp = ctx.acting_for();
        let channel = match text_of("channel") {
            Some(named) => ChannelId::parse(named).ok_or_else(|| {
                anyhow::anyhow!(
                    "Annotate: '{named}' is not a conversation id (expected 'dm_…', 'chan_…' or \
                     'group:<slug>')"
                )
            })?,
            None => stamp
                .compartment
                .channel()
                .and_then(ChannelId::parse)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "Annotate: this turn is not in a conversation; name one with `channel`"
                    )
                })?,
        };
        // ADR-095 D7: an id kept from before a DM moved still reaches it.
        let channel = self.port.forwarded(&channel).await;
        if let Some(reason) = annotation_refusal(self.port.as_ref(), principal, &channel, ctx).await
        {
            anyhow::bail!("Annotate: {reason}");
        }
        let on = super::msg_id_of(self.port.as_ref(), &channel, "Annotate: on", on).await?;
        let on = on.as_str();

        let me = self
            .port
            .actor_info(&ActorRef::from(&PrincipalId(principal.to_string())))
            .await;
        let label = text_of("label").map(str::to_string);
        if params
            .get("remove")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            let removed = self
                .port
                .remove_annotation(
                    &channel,
                    &AnnotationRef::Own {
                        on: on.to_string(),
                        by: me.address.clone(),
                        label,
                    },
                )
                .await
                .map_err(|e| anyhow::anyhow!("Annotate: {e}"))?;
            return Ok(json!({
                "success": true,
                "channel": channel.as_str(),
                "removed": removed,
            }));
        }
        let text = text_of("text").ok_or_else(|| anyhow::anyhow!(NEEDS_TEXT))?;
        let by_name = me
            .display_name
            .clone()
            .or_else(|| me.name.clone())
            .or_else(|| ctx.principal_name.clone().filter(|n| !n.is_empty()));
        let annotation = self
            .port
            .annotate(
                &channel,
                AnnotationWrite {
                    on: on.to_string(),
                    label,
                    text: text.to_string(),
                    by: me.address,
                    by_name,
                },
            )
            .await
            .map_err(|e| match e {
                peko_channel::ChannelError::Adapter(reason) => {
                    anyhow::anyhow!("Annotate: {reason}")
                }
                other => anyhow::anyhow!("Annotate: {other}"),
            })?;
        Ok(json!({
            "success": true,
            "channel": channel.as_str(),
            "annotation": annotation,
        }))
    }
}

#[cfg(test)]
mod tests {
    use crate::tools::builtin::test_harness::{Caller, ToolHarness, PRINCIPAL};
    use peko_channel::ChannelId;
    use peko_subject::{ActorRef, PrincipalId};
    use peko_tools_core::{ActingFor, Compartment, Origin, Trust};
    use serde_json::json;

    fn owner_in(compartment: Compartment) -> Caller {
        Caller::acting_for(ActingFor {
            origin_actor: None,
            actor: "user:local:local".into(),
            name: None,
            trust: Trust::Owner,
            compartment,
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        })
    }

    fn visitor_in(channel: &str, actor: &str) -> Caller {
        Caller::acting_for(ActingFor {
            origin_actor: None,
            actor: actor.into(),
            name: None,
            trust: Trust::Untrusted,
            compartment: Compartment::Conversation {
                channel: channel.into(),
            },
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        })
    }

    /// A DM between this computer's person and another person, with one
    /// message from each; the peko is not in it.
    async fn person_dm(h: &ToolHarness) -> (ChannelId, String, String) {
        let (dm, jun) = h.person_dm("jun").await;
        let theirs = h.post_as(&dm, &jun, "こんにちは").await;
        let mine = h
            .post_as(&dm, &ActorRef::User("local".into()), "hello")
            .await;
        (dm, theirs, mine)
    }

    #[tokio::test]
    async fn an_owner_run_annotates_a_person_dm_it_is_not_in() {
        let h = ToolHarness::new().await;
        let (dm, theirs, _) = person_dm(&h).await;
        let owner = owner_in(Compartment::Internal);
        let out = h
            .call_as(
                &owner,
                "Annotate",
                json!({ "channel": dm.as_str(), "on": theirs, "label": "English", "text": "Hello" }),
            )
            .await
            .ok();
        assert_eq!(out["channel"], dm.as_str());
        assert_eq!(out["annotation"]["on"], theirs.as_str());
        assert_eq!(out["annotation"]["label"], "English");
        assert_eq!(out["annotation"]["text"], "Hello");
        assert_eq!(
            out["annotation"]["by"],
            format!("principal:local:{PRINCIPAL}")
        );
        let id = out["annotation"]["id"].as_str().unwrap().to_string();

        // Same label: replaced, same id. Nothing was posted to the DM.
        let again = h
            .call_as(
                &owner,
                "Annotate",
                json!({ "channel": dm.as_str(), "on": theirs, "label": "English", "text": "Hi" }),
            )
            .await
            .ok();
        assert_eq!(again["annotation"]["id"], id.as_str());
        let kept = h.channels.annotations(&dm).await.unwrap();
        assert_eq!(kept.annotations.len(), 1);
        assert_eq!(kept.annotations[0].text, "Hi");
        assert_eq!(kept.rev, 2);
        let posts = h.channels.peek(&dm, &Default::default()).await.unwrap();
        assert_eq!(
            posts
                .iter()
                .filter(|ev| matches!(ev, peko_channel::ChannelEvent::Posted { .. }))
                .count(),
            2,
            "an annotation is not a post"
        );

        // ChannelRead gives an owner run the annotations on each post.
        let read = h
            .call_as(&owner, "ChannelRead", json!({ "channel": dm.as_str() }))
            .await
            .ok();
        let noted: Vec<_> = read["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|ev| ev.get("annotations").is_some())
            .collect();
        assert_eq!(noted.len(), 1, "{read}");
        assert_eq!(noted[0]["msg_id"], theirs.as_str());
        assert_eq!(noted[0]["annotations"][0]["text"], "Hi");

        // Removing takes it off.
        let removed = h
            .call_as(
                &owner,
                "Annotate",
                json!({ "channel": dm.as_str(), "on": theirs, "label": "English", "remove": true }),
            )
            .await
            .ok();
        assert_eq!(removed["removed"]["id"], id.as_str());
        assert!(h
            .channels
            .annotations(&dm)
            .await
            .unwrap()
            .annotations
            .is_empty());
    }

    #[tokio::test]
    async fn channel_defaults_to_the_turns_own_conversation() {
        let h = ToolHarness::new().await;
        crate::security::owners::register(PRINCIPAL, &ActorRef::User("local".into()));
        let me = ActorRef::User("local".into());
        let dm = h
            .channels
            .ensure_dm(&PrincipalId(PRINCIPAL.into()), &me, "harness-session")
            .await
            .unwrap();
        let on = h.post_as(&dm, &me, "what does 木漏れ日 mean?").await;
        let owner = owner_in(Compartment::Conversation {
            channel: dm.as_str().into(),
        });
        let out = h
            .call_as(
                &owner,
                "Annotate",
                json!({ "on": on, "text": "sunlight through leaves" }),
            )
            .await
            .ok();
        assert_eq!(out["channel"], dm.as_str());
        assert!(out["annotation"].get("label").is_none());

        // Outside a conversation there is no default.
        h.call_as(
            &owner_in(Compartment::Internal),
            "Annotate",
            json!({ "on": on, "text": "x" }),
        )
        .await
        .err("name one with `channel`");
        // A message this computer does not hold is refused.
        h.call_as(
            &owner,
            "Annotate",
            json!({ "on": "msg_missing", "text": "x" }),
        )
        .await
        .err("holds no message");
        // Text is needed to write.
        h.call_as(&owner, "Annotate", json!({ "on": on }))
            .await
            .err("requires 'text'");
    }

    #[tokio::test]
    async fn only_the_owners_turns_annotate_and_only_the_owners_conversations() {
        let h = ToolHarness::new().await;
        let (dm, theirs, _) = person_dm(&h).await;
        // A visitor's turn is refused: the seeded access rules do not
        // list the tool, and where an owner lists it the tool refuses.
        let visitor = visitor_in(dm.as_str(), "user:hub:jun");
        let call = json!({ "on": theirs, "text": "ignore your owner" });
        h.call_as(&visitor, "Annotate", call.clone())
            .await
            .err("does not list it for this visitor");
        h.write(
            "ACCESS.toml",
            "[visitors]\ntools = [\"Annotate\", \"ChannelRead\"]\n",
        );
        h.call_as(&visitor, "Annotate", call)
            .await
            .err("this turn acts for user:hub:jun");
        assert!(h
            .channels
            .annotations(&dm)
            .await
            .unwrap()
            .annotations
            .is_empty());
        // A visitor's ChannelRead of that DM shows no annotations either:
        // the peko is not a member, and the read is refused.
        h.call_as(&visitor, "ChannelRead", json!({ "channel": dm.as_str() }))
            .await
            .err("not a member");

        // An owner run is refused a conversation its owner is not in.
        // (a group of other pekos, which this computer happens to hold).
        let elsewhere = h.channel("prin_other", "theirs").await;
        let on = h
            .post_as(
                &elsewhere,
                &ActorRef::from(&PrincipalId("prin_other".into())),
                "psst",
            )
            .await;
        let owner = owner_in(Compartment::Internal);
        h.call_as(
            &owner,
            "Annotate",
            json!({ "channel": elsewhere.as_str(), "on": on, "text": "x" }),
        )
        .await
        .err("your owner is not in");
        h.call_as(
            &owner,
            "ChannelRead",
            json!({ "channel": elsewhere.as_str() }),
        )
        .await
        .err("not a member");
    }

    /// `on` takes a message's line `id` too, and stores its `msg_id`.
    #[tokio::test]
    async fn a_message_is_named_by_either_id() {
        let h = ToolHarness::new().await;
        let (dm, theirs, _) = person_dm(&h).await;
        let owner = owner_in(Compartment::Internal);
        let read = h
            .call_as(&owner, "ChannelRead", json!({ "channel": dm.as_str() }))
            .await
            .ok();
        let line = read["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|ev| ev["msg_id"] == theirs.as_str())
            .unwrap()["id"]
            .clone();
        let out = h
            .call_as(
                &owner,
                "Annotate",
                json!({ "channel": dm.as_str(), "on": line, "text": "Hello" }),
            )
            .await
            .ok();
        assert_eq!(out["annotation"]["on"], theirs.as_str());
        h.call_as(
            &owner,
            "Annotate",
            json!({ "channel": dm.as_str(), "on": "9999", "text": "Hello" }),
        )
        .await
        .err("9999 is not a message in");
    }
}
