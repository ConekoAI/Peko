//! `Access` — read and change the peko's access matrix (ADR-134 D10).
//!
//! - `show`: what an actor reaches here, and why (any run sees its own
//!   column; the owner's runs see any).
//! - `set`: the owner's change, in structured cells the model translated
//!   from the owner's words. Runs acting for anyone else are refused. A
//!   widening change made after the turn read others' words, and every
//!   change with a risk line, waits for the owner's Confirm.
//! - `undo`: the owner takes back an applied change.
//! - `request`: someone asks the owner for more, when their column sends
//!   requests to the owner.
//! - `stop` / `lift`: ADR-133's stops (`Block` before): a visitor's turn
//!   stops the actor it acts for; the owner lifts a stop.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use peko_channel::ChannelPort;
use peko_subject::ActorRef;
use peko_tools_core::{Compartment, Tool, ToolContext};
use serde_json::{json, Value};

use crate::extensions::skill::WorkspaceSkillRuntime;
use crate::principal::stops;
use crate::security::access::Access;
use crate::security::access_edit::{self, Change, Pending, PendingKind, Target};
use crate::security::matrix::{Cell, Clearance};
use crate::security::path_rows::{self, PathRow};
use crate::tools::builtin::skill::SkillRuntime;

/// Wire name registered with the ToolingRuntime.
pub const ACCESS_TOOL_NAME: &str = "Access";

/// Tools whose results carry words someone other than the driver wrote.
const READERS: &[&str] = &[
    "Fetch",
    "Hub",
    "Browser",
    "ChannelRead",
    "Session",
    "ToolLog",
    "Contacts",
    "Agent",
    "Async",
    "Workflow",
    "Skill",
    "MCP",
];

pub struct AccessTool {
    port: Arc<dyn ChannelPort>,
    workspace: PathBuf,
    /// The peko's sessions directory: its local state sits beside it.
    sessions: PathBuf,
}

impl AccessTool {
    #[must_use]
    pub fn new(port: Arc<dyn ChannelPort>, workspace: PathBuf, sessions: PathBuf) -> Self {
        Self {
            port,
            workspace,
            sessions,
        }
    }

    fn pending_path(&self) -> PathBuf {
        access_edit::local_file(&self.sessions, access_edit::PENDING_FILE)
    }

    fn log_path(&self) -> PathBuf {
        access_edit::local_file(&self.sessions, access_edit::LOG_FILE)
    }

    fn same_actor(&self) -> impl Fn(&str, &str) -> bool + '_ {
        move |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
            (Ok(a), Ok(b)) => self.port.key_of(&a) == self.port.key_of(&b),
            _ => a == b,
        }
    }

    /// Whether the run speaks for the owner themself: owner standing, and
    /// not an actor the owner gave their clearance, nor a group as a whole.
    fn is_owners_own(&self, ctx: &ToolContext, access: &Access) -> bool {
        let stamp = ctx.acting_for();
        if !stamp.is_owner() || stamp.compartment.channel() == Some(stamp.actor.as_str()) {
            return false;
        }
        !access.stands_by_clearance(&stamp, &self.same_actor())
    }

    /// Why this session's context holds words its driver did not write
    /// (ADR-134 D10), if it does: others in the conversation, or a call
    /// that read the web, another conversation, a tool's output.
    async fn context_mark(&self, ctx: &ToolContext) -> Option<String> {
        context_mark_for(
            &self.port,
            &self.workspace,
            &self.sessions,
            &ctx.acting_for(),
            ctx.principal_id.as_deref(),
            ctx.session_id.as_deref(),
        )
        .await
    }

    /// An actor's stop, if one holds (ADR-133), as `reach` shows it.
    fn stopped(&self, actor: &str) -> Option<Value> {
        let key = stops::key_of_address(&peko_channel::PortKeys(self.port.as_ref()), actor)?;
        stops::active(
            &stops::path_in_sessions_parent(&self.sessions),
            &key,
            chrono::Utc::now(),
        )
        .map(|s| json!({"cell": "deny", "until": s.until.map(|u| u.to_rfc3339()), "reason": s.reason}))
    }

    pub(crate) fn tool_parameters() -> Value {
        // One text per field that several actions take: the model sees one.
        let actor = json!({"type":"string", "minLength":1, "description":"An actor's address. `show` without it: your own column, or for your owner the whole matrix."});
        let resource = json!({"type":"string", "minLength":1, "description":"A row, e.g. Fetch, Workflow:triage, mcp:<server>, read:<path>"});
        let tag = json!({"type":"string", "minLength":1, "description":"A tag's name"});
        let words = json!({"type":"string", "description":"Your owner's sentence that asked for this, quoted; these actions take no `reason`"});
        peko_tools_core::schema::action_schema(&[
            (
                "show",
                json!({"type":"object", "properties":{
                    "actor": actor, "resource": resource, "tag": tag
                }, "additionalProperties":false}),
            ),
            (
                "set",
                json!({"type":"object", "properties":{
                    "changes":{"type":"array", "minItems":1, "description":"The changes, each a cell or a setting", "items":{"type":"object", "properties":{
                        "column":{"type":"string", "minLength":1, "description":"owner, visitors, mine, an actor's address, members:<group>, tag:<name>, or conversation:<channel>."},
                        "resource":{"type":"string", "minLength":1},
                        "cell":{"type":"string", "enum":["allow", "review", "ask", "propose", "deny", "default"]},
                        "until":{"type":"string", "description":"When the cell lapses: a length from now (2d), a date (its end) or an RFC 3339 time"},
                        "setting":{"type":"string", "enum":["clearance", "unlisted", "unclear", "cap", "budget", "origins", "greeting", "budget_all", "new_visitors", "anonymous"]},
                        "value":{"type":"string", "description":"owner/visitors, ask/deny, least/driver, a budget like 1.50/day or 2M tokens/day, or default to remove. On visitors only: origins (the websites whose visitors may chat with you, like https://bakery.example, several separated by spaces), greeting, budget_all (all visitors together, like 5/day or 10M tokens/day), new_visitors (a day, like 300), anonymous (on or off: off turns away website visitors no one names, so only people the website says are signed in may chat)."}
                    }, "required":["column"], "additionalProperties":false}},
                    "words": words
                }, "required":["changes"], "additionalProperties":false}),
            ),
            (
                "tag",
                json!({"type":"object", "properties":{
                    "actor": actor,
                    "add":{"type":"array", "items":{"type":"string", "minLength":1}, "description":"Tags to give"},
                    "remove":{"type":"array", "items":{"type":"string", "minLength":1}, "description":"Tags to take"},
                    "words": words
                }, "required":["actor"], "additionalProperties":false}),
            ),
            (
                "rank",
                json!({"type":"object", "properties":{
                    "tag": tag,
                    "above":{"type":"string", "minLength":1, "description":"A tag, or member, mine, visitor"},
                    "below":{"type":"string", "minLength":1, "description":"As `above`"},
                    "words": words
                }, "required":["tag"], "additionalProperties":false}),
            ),
            (
                "drop",
                json!({"type":"object", "properties":{
                    "tag": tag, "words": words
                }, "required":["tag"], "additionalProperties":false}),
            ),
            (
                "undo",
                json!({"type":"object", "properties":{
                    "id":{"type":"string", "minLength":1, "description":"The change, from `set` or `show`"}
                }, "additionalProperties":false}),
            ),
            (
                "request",
                json!({"type":"object", "properties":{
                    "resource": resource,
                    "why":{"type":"string", "minLength":1, "description":"What they need it for; your owner reads it"}
                }, "required":["resource", "why"], "additionalProperties":false}),
            ),
            (
                "stop",
                json!({"type":"object", "properties":{
                    "reason":{"type":"string", "minLength":1, "description":"Why, in a sentence or two; shown to your owner, never to them"},
                    "for":{"type":"string", "description":"Like 30m, 6h or 2d"}
                }, "required":["reason"], "additionalProperties":false}),
            ),
            (
                "lift",
                json!({"type":"object", "properties":{
                    "actor": actor,
                    "post":{"type":"string", "minLength":1, "description":"A held post's id"}
                }, "additionalProperties":false}),
            ),
        ])
    }

    fn name_of(&self) -> impl Fn(&Target) -> String {
        |t: &Target| t.describe()
    }

    async fn show(&self, params: &Value, ctx: &ToolContext) -> anyhow::Result<Value> {
        let access = Access::load(&self.workspace);
        let stamp = ctx.acting_for();
        let owners = self.is_owners_own(ctx, &access);
        let same = self.same_actor();
        let asked = params["actor"]
            .as_str()
            .map(str::trim)
            .filter(|a| !a.is_empty());
        if let Some(actor) = asked {
            anyhow::ensure!(
                owners || same(actor, &stamp.actor),
                "Access show: you can see only the column of whoever this turn acts for ({}).",
                stamp.actor
            );
        }
        // ADR-144 D6/D7: tags and their explanations are the owner's alone.
        if owners {
            if let Some(tag) = params["tag"]
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                return Ok(tag_view(&access, tag));
            }
            if let (Some(actor), Some(resource)) = (
                asked,
                params["resource"]
                    .as_str()
                    .map(str::trim)
                    .filter(|r| !r.is_empty()),
            ) {
                let resource = row(&self.workspace, &self.sessions, resource)
                    .map_err(|e| anyhow::anyhow!("Access show: {e}"))?;
                return Ok(explain(
                    &self.workspace,
                    &self.sessions,
                    &access,
                    actor,
                    &resource,
                    stamp.compartment.channel(),
                    &same,
                    self.stopped(actor),
                ));
            }
        }
        if let Some(actor) = asked {
            let mut view = column_view(
                &self.port,
                &self.sessions,
                &access,
                actor,
                stamp.compartment.channel(),
            );
            if owners {
                add_tags(&mut view, &access, actor, &same);
            }
            return Ok(view);
        }
        if !owners {
            return Ok(column_view(
                &self.port,
                &self.sessions,
                &access,
                &stamp.actor,
                stamp.compartment.channel(),
            ));
        }
        let mut view = matrix_view(&self.sessions, &access);
        // ADR-146: where this peko's website visitors come from, their
        // limits, and the line the owner pastes into the site.
        view["website"] = crate::principal::web_visitors::website_view(
            &access.matrix.visitors,
            ctx.principal_name.as_deref(),
        );
        Ok(view)
    }

    /// The `changes` of a `set` call or an IPC `access_set` (ADR-134 D10),
    /// for the peko in `workspace` with its sessions in `sessions`.
    pub fn parse_changes(
        params: &Value,
        workspace: &Path,
        sessions: &Path,
    ) -> anyhow::Result<Vec<Change>> {
        let items = params["changes"]
            .as_array()
            .filter(|a| !a.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Access set: `changes` lists at least one change"))?;
        let mut out = Vec::new();
        for (at, item) in items.iter().enumerate() {
            let at = at + 1;
            let column = Target::parse(item["column"].as_str().unwrap_or_default())
                .map_err(|e| anyhow::anyhow!("Access set: {e}"))?;
            if let Some(setting) = item["setting"].as_str() {
                anyhow::ensure!(
                    item["resource"].is_null() && item["cell"].is_null(),
                    "Access set: change {at} is either `resource` + `cell` or `setting` + \
                     `value`; send two changes"
                );
                anyhow::ensure!(
                    item["until"].is_null(),
                    "Access set: change {at}: a setting takes no `until`; it stays until it is \
                     changed again"
                );
                let value = match item["value"].as_str() {
                    Some("default") => None,
                    Some(v) => Some(v.to_string()),
                    None => anyhow::bail!(
                        "Access set: change {at}, `{setting}`, needs a `value`: {}, or `default` \
                         to remove it",
                        setting_values(setting)
                    ),
                };
                out.push(Change::Setting {
                    column,
                    key: setting.to_string(),
                    value,
                });
                continue;
            }
            let resource = item["resource"]
                .as_str()
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    anyhow::anyhow!("Access set: a change names a `resource` or a `setting`")
                })?;
            anyhow::ensure!(
                item["value"].is_null(),
                "Access set: change {at}: `value` goes with `setting`; a `resource` takes `cell`"
            );
            // A row that is no tool's name goes as it is spelled there.
            let kept = item["cell"] == "default" && {
                let matrix = Access::load(workspace).matrix;
                let mut own = column.clone();
                if let Target::Actor(actor) = &mut own {
                    let same = access_edit::same_actor_at(workspace);
                    *actor = access_edit::own_column(&matrix, actor, &same);
                }
                access_edit::column_of(&matrix, &own)
                    .is_some_and(|c| c.cells.contains_key(resource))
            };
            let resource = if kept {
                resource.to_string()
            } else {
                row(workspace, sessions, resource)
                    .map_err(|e| anyhow::anyhow!("Access set: {e}"))?
            };
            let cell = match item["cell"].as_str() {
                Some("default") => None,
                Some(c) => Some(Cell::parse(c).map_err(|e| anyhow::anyhow!("Access set: {e}"))?),
                None => anyhow::bail!("Access set: `{resource}` needs a `cell`"),
            };
            let until = match item["until"].as_str() {
                Some(u) => {
                    Some(until_time(u).map_err(|e| anyhow::anyhow!("Access set: `until`: {e}"))?)
                }
                None => None,
            };
            anyhow::ensure!(
                cell.is_some() || until.is_none(),
                "Access set: change {at}: `default` removes the cell now, so it takes no `until`"
            );
            out.push(Change::Cell {
                column,
                resource,
                cell,
                until,
            });
        }
        access_edit::validate(&out).map_err(|e| anyhow::anyhow!("Access set: {e}"))?;
        Ok(out)
    }

    async fn set(&self, params: &Value, ctx: &ToolContext) -> anyhow::Result<Value> {
        let changes = Self::parse_changes(params, &self.workspace, &self.sessions)?;
        let absent = Self::absent(&changes, &self.workspace, &self.sessions);
        let mut done = self.commit("Access set", changes, params, ctx).await?;
        let note = done["note"].as_str().unwrap_or_default();
        done["note"] = json!(format!("{note}{absent}"));
        Ok(done)
    }

    /// A sentence for each row `changes` set for a workflow, a skill, an MCP
    /// server, one of its tools or a file to read that is not there now, to
    /// follow the reply.
    pub fn absent(changes: &[Change], workspace: &Path, sessions: &Path) -> String {
        let mut out = String::new();
        for change in changes {
            let Change::Cell {
                resource,
                cell: Some(_),
                ..
            } = change
            else {
                continue;
            };
            let Some((kind, part)) = resource.split_once(':') else {
                continue;
            };
            let why = match kind {
                "mcp" => {
                    let server = part.split('/').next().unwrap_or(part);
                    let servers = crate::security::access::mcp_servers(workspace);
                    if !servers.iter().any(|s| s == server) {
                        format!("there is no MCP server `{server}`")
                    } else if part != server
                        && tool_rows(sessions, server).is_some_and(|rows| !rows.contains(resource))
                    {
                        let tool = &part[server.len() + 1..];
                        format!("`{server}` last listed no tool `{tool}`")
                    } else {
                        continue;
                    }
                }
                "Workflow" if !workflow_names(workspace).iter().any(|n| n == part) => {
                    format!("there is no workflow `{part}`")
                }
                "Skill" if !skill_names(workspace).iter().any(|n| n == part) => {
                    format!("there is no skill `{part}`")
                }
                // A `write:` row holds for a file that is made later.
                "read" if !workspace.join(part).exists() => {
                    format!("there is no file or folder `{part}`")
                }
                _ => continue,
            };
            out.push_str(&format!(" `{resource}` holds for nothing now: {why}."));
        }
        out
    }

    /// ADR-144 D5: `tag`, `rank` and `drop`, judged like `set`.
    async fn tagging(
        &self,
        action: &str,
        params: &Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        let label = format!("Access {action}");
        let text = |key: &str| {
            params[key]
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let list = |key: &str| -> Vec<String> {
            match &params[key] {
                Value::String(s) => vec![s.trim().to_string()],
                Value::Array(items) => items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                    .collect(),
                _ => Vec::new(),
            }
        };
        let change = match action {
            "tag" => Change::Tag {
                actor: text("actor").ok_or_else(|| anyhow::anyhow!("{label}: name the `actor`"))?,
                add: list("add"),
                remove: list("remove"),
            },
            "rank" => Change::Rank {
                tag: text("tag").ok_or_else(|| anyhow::anyhow!("{label}: name the `tag`"))?,
                above: text("above"),
                below: text("below"),
            },
            _ => Change::Drop {
                tag: text("tag").ok_or_else(|| anyhow::anyhow!("{label}: name the `tag`"))?,
            },
        };
        let changes = vec![change];
        access_edit::validate(&changes).map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
        self.commit(&label, changes, params, ctx).await
    }

    /// Apply the owner's `changes`, or hold them for Confirm (ADR-134 D10,
    /// D11), judging tags by what they do to people (ADR-144 D5).
    async fn commit(
        &self,
        label: &str,
        changes: Vec<Change>,
        params: &Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        let access = Access::load(&self.workspace);
        anyhow::ensure!(
            self.is_owners_own(ctx, &access),
            "{label}: only your owner changes who may do what here, in their own words. \
             This turn acts for {}; ask them, or use `Access request` for what this \
             conversation needs.",
            ctx.acting_for().actor
        );
        access_edit::ready(&self.workspace, self.sessions.parent())
            .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
        if let Some(error) = &access.error {
            anyhow::bail!("{label}: ACCESS.toml is not valid ({error}); it must be fixed first");
        }
        let words = params["words"]
            .as_str()
            .map(str::trim)
            .filter(|w| !w.is_empty())
            .map(str::to_string);
        let (name, same) = (self.name_of(), self.same_actor());
        let changes = access_edit::by_own_address(&access.matrix, changes, &same);
        let before = access_edit::current_text(&self.workspace);
        let after =
            access_edit::apply(&before, &changes).map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
        let after_matrix = Access::parse(&after)
            .map_err(|e| anyhow::anyhow!("{label}: {e}"))?
            .matrix;
        let assessment = access_edit::judge(&access.matrix, &after_matrix, &changes, &name, &same);
        let summary = access_edit::summary(&changes, &assessment, &name);
        // ADR-144 D3: the peko says where a tag sits whenever one is made
        // or moved.
        let rank = changes
            .iter()
            .any(|c| {
                matches!(c, Change::Tag { .. } | Change::Rank { .. })
                    || matches!(c.column(), Some(Target::Tag(_)))
            })
            .then(|| after_matrix.ranked());
        let mark = if assessment.widening {
            self.context_mark(ctx).await
        } else {
            None
        };
        if (!assessment.risks.is_empty() || mark.is_some()) && changes.len() > 1 {
            // ADR-134 D10: narrowing applies at once. A set that mixes it
            // with a change that waits applies the narrowing ones now and
            // holds only the rest (live, Haiku: "Ana's on probation, no
            // fetching" waited behind an unrelated grant).
            let narrows = |some: &[Change]| {
                access_edit::apply(&before, some)
                    .ok()
                    .and_then(|text| Access::parse(&text).ok())
                    .is_some_and(|then| {
                        let judged =
                            access_edit::judge(&access.matrix, &then.matrix, some, &name, &same);
                        !judged.widening && judged.risks.is_empty()
                    })
            };
            let (now, wait): (Vec<Change>, Vec<Change>) = changes
                .iter()
                .cloned()
                .partition(|change| narrows(std::slice::from_ref(change)));
            // Two denies that each made up for the other open the thing
            // when both go.
            if !now.is_empty() && !wait.is_empty() && narrows(&now) {
                let applied = access_edit::apply(&before, &now)
                    .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
                let applied_summary = now
                    .iter()
                    .map(|c| c.describe(&name))
                    .collect::<Vec<_>>()
                    .join("; ");
                let touched: Vec<String> = now.iter().flat_map(Change::touched).collect();
                let id = access_edit::write_with(
                    &self.workspace,
                    &self.log_path(),
                    &ctx.acting_for().actor,
                    &applied_summary,
                    &before,
                    &applied,
                    words.as_deref(),
                    &touched,
                )
                .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
                let mut rest = Box::pin(self.commit(label, wait, params, ctx)).await?;
                if let Some(object) = rest.as_object_mut() {
                    object.insert(
                        "applied_now".into(),
                        json!({"id": id, "summary": applied_summary}),
                    );
                    let note = object
                        .get("note")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    object.insert(
                        "note".into(),
                        json!(format!(
                            "Applied now, since it only narrows: {applied_summary}. {note}"
                        )),
                    );
                }
                return Ok(rest);
            }
        }
        if !assessment.risks.is_empty() || mark.is_some() {
            let why = waits_because(mark.as_deref());
            let stamp = ctx.acting_for();
            let id = access_edit::hold(
                &self.pending_path(),
                Pending {
                    id: String::new(),
                    kind: PendingKind::Change,
                    at: chrono::Utc::now(),
                    by: stamp.actor.clone(),
                    by_name: stamp.name.clone(),
                    conversation: stamp.compartment.channel().map(str::to_string),
                    changes,
                    summary: summary.clone(),
                    risks: assessment.risks.clone(),
                    why: why.clone(),
                    text: None,
                    words,
                },
            )
            .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
            return Ok(json!({
                "held": id,
                "summary": summary,
                "risks": assessment.risks,
                "rank": rank,
                "note": held_note(&why, ctx, &id),
            }));
        }
        let touched: Vec<String> = changes.iter().flat_map(Change::touched).collect();
        let id = access_edit::write_with(
            &self.workspace,
            &self.log_path(),
            &ctx.acting_for().actor,
            &summary,
            &before,
            &after,
            words.as_deref(),
            &touched,
        )
        .map_err(|e| anyhow::anyhow!("{label}: {e}"))?;
        let mut note = format!("Done: {summary}. `Access undo` takes it back.");
        if rank.is_some() {
            note.push_str(" `rank` lists where the tag now sits (highest first).");
        }
        Ok(json!({
            "applied": id,
            "summary": summary,
            "rank": rank,
            "note": note,
        }))
    }

    async fn undo(&self, params: &Value, ctx: &ToolContext) -> anyhow::Result<Value> {
        let access = Access::load(&self.workspace);
        anyhow::ensure!(
            self.is_owners_own(ctx, &access),
            "Access undo: only your owner takes back changes to who may do what here"
        );
        let fail = |e: String| anyhow::anyhow!("Access undo: {e}");
        let log = self.log_path();
        access_edit::ready(&self.workspace, self.sessions.parent()).map_err(fail)?;
        let entry =
            access_edit::undoable(&self.workspace, &log, params["id"].as_str()).map_err(fail)?;
        let restored = Access::parse(&entry.before).map_err(fail)?.matrix;
        let judged = access_edit::judge(
            &access.matrix,
            &restored,
            &[],
            &self.name_of(),
            &self.same_actor(),
        );
        let mark = if judged.widening {
            self.context_mark(ctx).await
        } else {
            None
        };
        if judged.risks.is_empty() && mark.is_none() {
            let undone = access_edit::undo(&self.workspace, &log, Some(&entry.id)).map_err(fail)?;
            return Ok(json!({"undone": undone}));
        }
        let why = waits_because(mark.as_deref());
        let summary = format!("Take back: {}", entry.summary);
        let stamp = ctx.acting_for();
        let id = access_edit::hold(
            &self.pending_path(),
            Pending {
                id: String::new(),
                kind: PendingKind::Undo,
                at: chrono::Utc::now(),
                by: stamp.actor.clone(),
                by_name: stamp.name.clone(),
                conversation: stamp.compartment.channel().map(str::to_string),
                changes: Vec::new(),
                summary: summary.clone(),
                risks: judged.risks.clone(),
                why: why.clone(),
                text: Some(entry.id),
                words: None,
            },
        )
        .map_err(fail)?;
        Ok(json!({
            "held": id,
            "summary": summary,
            "risks": judged.risks,
            "note": held_note(&why, ctx, &id),
        }))
    }

    async fn request(&self, params: &Value, ctx: &ToolContext) -> anyhow::Result<Value> {
        let access = Access::load(&self.workspace);
        let stamp = ctx.acting_for();
        anyhow::ensure!(
            !stamp.is_owner(),
            "Access request: this turn already acts with your owner's standing; nothing to ask"
        );
        let same = self.same_actor();
        let rule = access.rule_in(&stamp.actor, stamp.compartment.channel(), &same);
        anyhow::ensure!(
            rule.ask_owner || rule.unclear_asks,
            "Access request: this conversation's requests are not sent to the owner."
        );
        let resource = params["resource"]
            .as_str()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| anyhow::anyhow!("Access request: name the `resource` they need"))?;
        let resource = row(&self.workspace, &self.sessions, resource)
            .map_err(|e| anyhow::anyhow!("Access request: {e}"))?;
        let why = params["why"].as_str().unwrap_or_default().trim();
        anyhow::ensure!(
            !why.is_empty(),
            "Access request: say `why` they need it, for the owner"
        );
        let column = access_edit::own_column(&access.matrix, &stamp.actor, &same);
        let changes = vec![Change::Cell {
            column: Target::Actor(column.clone()),
            resource: resource.clone(),
            cell: Some(Cell::Allow),
            until: None,
        }];
        access_edit::validate(&changes).map_err(|e| anyhow::anyhow!("Access request: {e}"))?;
        // It must be something a cell can say. Judged as the owner's yes
        // applies it, on the rules in force: the owner may have an edit of
        // the file to answer first.
        let rules = access_edit::in_force(&self.workspace)
            .map_err(|e| anyhow::anyhow!("Access request: {e}"))?
            .unwrap_or_else(|| access_edit::current_text(&self.workspace));
        let after = access_edit::give(
            &rules,
            &self.workspace,
            &column,
            &same,
            &resource,
            Cell::Allow,
        )
        .and_then(|text| Access::parse(&text))
        .map_err(|e| anyhow::anyhow!("Access request: {e}"))?;
        let name = self.name_of();
        let assessment = access_edit::judge(&access.matrix, &after.matrix, &changes, &name, &same);
        let summary = access_edit::summary(&changes, &assessment, &name);
        let id = access_edit::hold(
            &self.pending_path(),
            Pending {
                id: String::new(),
                kind: PendingKind::Request,
                at: chrono::Utc::now(),
                by: stamp.actor.clone(),
                by_name: stamp.name.clone(),
                conversation: stamp.compartment.channel().map(str::to_string),
                changes,
                summary,
                risks: assessment.risks,
                why: why.to_string(),
                text: None,
                words: None,
            },
        )
        .map_err(|e| anyhow::anyhow!("Access request: {e}"))?;
        Ok(json!({
            "requested": id,
            "note": "Sent to the owner. Nothing is granted until they answer.",
        }))
    }

    async fn lift(&self, params: &Value, ctx: &ToolContext) -> anyhow::Result<Value> {
        let access = Access::load(&self.workspace);
        anyhow::ensure!(
            self.is_owners_own(ctx, &access),
            "Access lift: only your owner lifts a stop"
        );
        // ADR-143 D6: let a held post through.
        if let Some(post) = params["post"]
            .as_str()
            .map(str::trim)
            .filter(|p| !p.is_empty())
        {
            let principal = ctx.principal_id.as_deref().unwrap_or_default();
            let held = crate::principal::turn_hooks::release(principal, &self.sessions, post)
                .await
                .map_err(|e| anyhow::anyhow!("Access lift: {e}"))?;
            return Ok(json!({
                "let_through": held.id,
                "conversation": held.channel,
                "author": held.author,
                "note": "Delivered as though it had just arrived; your owner's Incoming hooks do not see it again.",
            }));
        }
        let actor = params["actor"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Access lift: name the `actor`, or the held `post`"))?;
        let key = stops::key_of_address(&peko_channel::PortKeys(self.port.as_ref()), actor)
            .ok_or_else(|| anyhow::anyhow!("Access lift: `{actor}` is not an address"))?;
        let path = stops::path_in_sessions_parent(&self.sessions);
        let lifted = stops::lift(&path, &key, chrono::Utc::now())
            .map_err(|e| anyhow::anyhow!("Access lift: the stops cannot be saved: {e}"))?
            .ok_or_else(|| anyhow::anyhow!("Access lift: {actor} is not stopped"))?;
        Ok(json!({"lifted": lifted.shown()}))
    }
}

/// Why a change waits for Confirm, given the context's mark if it has one.
fn waits_because(mark: Option<&str>) -> String {
    mark.map_or_else(
        || "it carries a risk".to_string(),
        |mark| format!("it widens someone's reach and {mark}"),
    )
}

fn held_note(why: &str, ctx: &ToolContext, id: &str) -> String {
    format!(
        "Not applied yet: {why}. Your owner confirms it on the card (Peko Chat, the phone, or \
         `peko approve {} {id}`); `summary` and `risks` say what it changes.",
        ctx.principal_name.as_deref().unwrap_or("<peko>")
    )
}

/// A row as the matrix keeps it and a call is checked against
/// ([`crate::security::matrix::resource_keys`]): kinds, tools, their parts
/// and MCP servers in their own spelling, and a `read:` or `write:` path
/// given in full made relative to `workspace`. A workflow, skill, server or
/// server's tool that is not there now is taken as it is written
/// ([`AccessTool::absent`] names it). What a path may be is checked after.
fn row(workspace: &Path, sessions: &Path, resource: &str) -> Result<String, String> {
    let (name, part) = match resource.split_once(':') {
        Some((name, part)) => (name.trim(), Some(part.trim())),
        None => (resource, None),
    };
    if part == Some("") {
        return Err(format!("`{resource}` names nothing after `:`"));
    }
    let spelled = |all: &[String], name: &str| -> Option<String> {
        let as_is = all.iter().find(|n| *n == name);
        as_is
            .or_else(|| all.iter().find(|n| n.eq_ignore_ascii_case(name)))
            .cloned()
    };
    // The tool's name is no way to say every server.
    if part.is_none() && name != "MCP" && name.eq_ignore_ascii_case("mcp") {
        return Err(format!(
            "`{resource}` is no row: `mcp:<server>` is one MCP server with all its tools, and \
             `MCP` the tool that reads servers' resources and prompts"
        ));
    }
    // A row holds for a whole with all its parts; no call is named `*`.
    let every = |part: &str| {
        part.strip_suffix('*')
            .map(|p| p.trim_end_matches('/').to_string())
    };
    let kinds = ["read", "write", "post", "mcp", "hook"].map(String::from);
    if let Some(whole) = part.and_then(every) {
        let each = match spelled(&kinds, name)
            .as_deref()
            .filter(|_| whole.is_empty())
        {
            Some("read" | "write") => "file or folder has its own row, which covers what is in it",
            Some("post") => "conversation has its own row",
            Some("mcp") => "MCP server has its own row",
            Some("hook") => "hook has its own row",
            _ => "",
        };
        if !each.is_empty() {
            let servers = crate::security::access::mcp_servers(workspace);
            let which = if each.starts_with("MCP") && !servers.is_empty() {
                format!(" The servers are {}", servers.join(", "))
            } else {
                String::new()
            };
            return Err(format!(
                "`{resource}` would hold for nothing: each {each}. Name each one you mean.{which}"
            ));
        }
        if whole.is_empty() || part.is_some_and(|p| p.ends_with("/*")) {
            let whole = match whole.as_str() {
                "" => name.to_string(),
                part => format!("{name}:{part}"),
            };
            return Err(format!(
                "a row takes no `*`: `{whole}` alone holds for everything in it"
            ));
        }
    }
    if let (Some(kind), Some(part)) = (spelled(&kinds, name), part) {
        return match kind.as_str() {
            "read" | "write" => path_row(workspace, &kind, part),
            "mcp" => {
                let (server, method) = part.split_at(part.find('/').unwrap_or(part.len()));
                let servers = crate::security::access::mcp_servers(workspace);
                let server = spelled(&servers, server).unwrap_or_else(|| server.to_string());
                let row = crate::security::matrix::mcp_row(&format!("mcp:{server}{method}"));
                let known = tool_rows(sessions, &server).unwrap_or_default();
                Ok(spelled(&known, &row).unwrap_or(row))
            }
            _ => Ok(format!("{kind}:{part}")),
        };
    }
    let tools: Vec<String> = crate::tools::installation::all_tool_names()
        .into_iter()
        .map(String::from)
        .collect();
    let Some(tool) = spelled(&tools, name) else {
        return Err(format!(
            "there is no tool `{name}`. An MCP server is `mcp:<server>`, one of its tools `mcp:<server>/<tool>`; the tools are {}",
            tools.join(", ")
        ));
    };
    let Some(part) = part else {
        return Ok(tool);
    };
    let parts: Vec<String> = match tool.as_str() {
        "Workflow" => {
            // A call's row is the file's name without `.py`: `pay.v2.py` is
            // `pay.v2`, and only `.py` comes off what is given here.
            let file = part.rsplit('/').next().unwrap_or(part);
            let name = file.strip_suffix(".py").unwrap_or(file);
            let name = spelled(&workflow_names(workspace), name).unwrap_or_else(|| name.into());
            return Ok(format!("{tool}:{name}"));
        }
        "Skill" => {
            let name = spelled(&skill_names(workspace), part);
            return Ok(format!("{tool}:{}", name.as_deref().unwrap_or(part)));
        }
        "Channel" => actions(&crate::tools::builtin::channel::ChannelTool::tool_parameters()),
        ACCESS_TOOL_NAME => actions(&AccessTool::tool_parameters()),
        "Agent" => vec!["as_owner".into()],
        _ => {
            return Err(format!(
                "`{tool}` has no parts, so `{resource}` would hold for no call; name `{tool}`"
            ))
        }
    };
    spelled(&parts, part)
        .map(|part| format!("{tool}:{part}"))
        .ok_or_else(|| {
            format!(
                "`{tool}` has no part `{part}`; its parts are {}",
                parts.join(", ")
            )
        })
}

/// The workflows in `workspace`, as calls of them are checked.
fn workflow_names(workspace: &Path) -> Vec<String> {
    let files = walkdir::WalkDir::new(workspace.join("workflows")).into_iter();
    files
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|e| e == "py"))
        .filter_map(|file| Some(file.path().file_stem()?.to_string_lossy().into_owned()))
        .collect()
}

fn skill_names(workspace: &Path) -> Vec<String> {
    WorkspaceSkillRuntime::with_bundled(workspace.join("skills")).list_skills()
}

/// The rows of the tools the MCP server `server` last listed, if it ever has.
fn tool_rows(sessions: &Path, server: &str) -> Option<Vec<String>> {
    let cache = access_edit::local_file(sessions, "mcp_cache");
    let tools = crate::extensions::mcp::service::last_listed_tools(&cache, server)?;
    let rows = tools
        .iter()
        .map(|tool| crate::security::matrix::mcp_row(&format!("mcp:{server}/{tool}")));
    Some(rows.collect())
}

/// The values a tool's `action` takes.
fn actions(parameters: &Value) -> Vec<String> {
    let actions = parameters["properties"]["action"]["enum"].as_array();
    let names = actions.into_iter().flatten().filter_map(Value::as_str);
    names.map(String::from).collect()
}

/// The row for `path`, relative to `workspace` when given in full.
fn path_row(workspace: &Path, kind: &str, path: &str) -> Result<String, String> {
    if path.contains(['*', '?', '{']) && !workspace.join(path).exists() {
        return Err(format!(
            "`{kind}:{path}` would hold for nothing: a row names one file or one folder, not a \
             pattern. Name each file, or the folder they are in"
        ));
    }
    // `/etc` has a root on Windows too, but is not absolute there.
    if !Path::new(path).has_root() {
        return Ok(format!("{kind}:{path}"));
    }
    let inside = Path::new(path).strip_prefix(workspace).map_err(|_| {
        format!(
            "`{kind}:{path}` must be inside your workspace, given relative to it (e.g. \
             `{kind}:kb/public`)"
        )
    })?;
    let inside = inside.to_string_lossy().replace('\\', "/");
    Ok(format!("{kind}:{inside}"))
}

/// When a cell lapses: a length counts from now, a date is its last moment.
fn until_time(text: &str) -> anyhow::Result<chrono::DateTime<chrono::Utc>> {
    use peko_cron::tools::{parse_when, When};
    let day = chrono::NaiveDate::parse_from_str(text.trim(), "%Y-%m-%d").is_ok();
    let when = if day { When::Until } else { When::Ahead };
    let now = chrono::Utc::now();
    let at = parse_when(text, now, &chrono::Local, when)?;
    anyhow::ensure!(at > now, "'{text}' is in the past; use a future time");
    Ok(at)
}

/// The values a setting takes, for the error that asks for one.
fn setting_values(setting: &str) -> &'static str {
    match setting {
        "clearance" => "owner or visitors",
        "unlisted" | "unclear" => "ask or deny",
        "cap" => "least or driver",
        "budget" | "budget_all" => "a budget like 1.50/day or 2M tokens/day",
        "origins" => "websites like https://bakery.example",
        "new_visitors" => "a number a day, like 300",
        "anonymous" => "on or off",
        _ => "its text",
    }
}

/// Why this session's context holds words its driver did not write
/// (ADR-134 D10), if it does: others in the conversation, or a call
/// that read the web, another conversation, a tool's output.
pub(crate) async fn context_mark_for(
    port: &Arc<dyn ChannelPort>,
    workspace: &std::path::Path,
    sessions_dir: &std::path::Path,
    stamp: &peko_tools_core::ActingFor,
    principal_id: Option<&str>,
    session_id: Option<&str>,
) -> Option<String> {
    let same_actor = |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
        (Ok(a), Ok(b)) => port.key_of(&a) == port.key_of(&b),
        _ => a == b,
    };
    match stamp.origin_actor.as_deref() {
        Some("http") => {
            return Some("your words came through an API key, not your own screen".into())
        }
        Some(_) => return Some("this turn's chain started with a visitor".into()),
        None => {}
    }
    if let Compartment::Conversation { channel } = &stamp.compartment {
        let me = principal_id.map(|id| ActorRef::Principal(id.to_string().into()));
        let others = port
            .list_members(&peko_channel::ChannelId(channel.clone()))
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|m| {
                let address = m.canonical_address();
                let same = &same_actor;
                !same(&address, &stamp.actor)
                    && me
                        .as_ref()
                        .is_none_or(|me| port.key_of(m) != port.key_of(me))
            })
            .count();
        if others > 0 {
            return Some(format!(
                "others write in this conversation ({others} besides you and this peko)"
            ));
        }
    }
    let session = session_id.filter(|s| !s.is_empty())?;
    // ADR-157: the trunk was handed what saved searches found on PekoHub,
    // which is other people's words although no tool read them.
    if session == peko_session::TRUNK_SESSION_LITERAL {
        let local = sessions_dir.parent().unwrap_or(sessions_dir);
        if crate::principal::hub_matches::MatchBook::in_dir(local)
            .handed_since(chrono::Utc::now() - chrono::Duration::days(2))
        {
            return Some(
                "this conversation was handed what saved searches found on PekoHub".into(),
            );
        }
    }
    // The session and the runs it started (sub-agents keep their own
    // sessions): what they read reached this context too.
    let mut sessions = vec![session.to_string()];
    let metas = peko_session::SessionManager::new()
        .with_sessions_dir_internal(sessions_dir.to_path_buf())
        .list_all_sessions(false)
        .await
        .unwrap_or_default();
    let mut grew = true;
    while grew {
        grew = false;
        for meta in &metas {
            let id = meta.session_id.to_string();
            if meta
                .parent_session_id
                .is_some_and(|p| sessions.contains(&p.to_string()))
                && !sessions.contains(&id)
            {
                sessions.push(id);
                grew = true;
            }
        }
    }
    let ledger = crate::security::ledger::dir_for_sessions(sessions_dir);
    let since = (chrono::Utc::now() - chrono::Duration::days(2)).date_naive();
    let calls = crate::security::ledger::read::load_calls(&ledger, Some(since)).unwrap_or_default();
    let mine: Vec<_> = calls
        .iter()
        .filter(|c| {
            c.session_id()
                .is_some_and(|s| sessions.iter().any(|x| x == s))
        })
        .collect();
    // A skill shipped with the runtime (the `peko` manual among them) is the
    // runtime's own text, not someone else's words, unless the workspace
    // has one of the same name. Live, Haiku read the manual's `access`
    // page before every `set`, as the description asks, and every grant
    // the owner gave was held as if a stranger had spoken.
    let bundled_text = |c: &&crate::security::ledger::read::Call| {
        c.tool() == Some("Skill")
            && c.start
                .as_ref()
                .and_then(|start| start["params"]["name"].as_str())
                .is_some_and(|name| {
                    crate::extensions::skill::bundled_skill(name).is_some()
                        && !workspace.join("skills").join(name).exists()
                })
    };
    if let Some(tool) = mine.iter().filter(|c| !bundled_text(c)).find_map(|c| {
        let tool = c.tool()?;
        (READERS.contains(&tool) || tool.starts_with("mcp__")).then(|| tool.to_string())
    }) {
        return Some(format!("this conversation read the output of `{tool}`"));
    }
    // A file this conversation read whose last change came from a
    // turn acting for someone else (the change log, ADR-117).
    let read: Vec<String> = mine
        .iter()
        .filter(|c| c.tool() == Some("Read"))
        .filter_map(|c| {
            c.start.as_ref()?["params"]["file_path"]
                .as_str()
                .map(str::to_string)
        })
        .collect();
    if read.is_empty() {
        return None;
    }
    let log = crate::tools::changes::ChangeLog::open(
        &crate::tools::changes::dir_for_sessions(sessions_dir),
        workspace,
    )
    .ok()?;
    let same = &same_actor;
    let mut turns = log.turns(None, 500);
    turns.sort_by_key(|t| t.updated_at);
    for path in read {
        let full = if std::path::Path::new(&path).is_absolute() {
            std::path::PathBuf::from(&path)
        } else {
            workspace.join(&path)
        };
        let full = full.to_string_lossy().into_owned();
        let writer = turns
            .iter()
            .rev()
            .find(|t| t.files.iter().any(|f| f.path == full))
            .map(|t| t.actor.clone());
        if let Some(writer) = writer {
            if writer != "runtime" && !same(&writer, &stamp.actor) {
                return Some(format!(
                    "this conversation read `{path}`, last changed by a turn acting for {writer}"
                ));
            }
        }
    }
    None
}

/// One actor's resolved column (ADR-134 D8): what they reach here.
#[must_use]
pub fn column_view(
    port: &Arc<dyn ChannelPort>,
    sessions: &std::path::Path,
    access: &Access,
    actor: &str,
    conversation: Option<&str>,
) -> Value {
    let same = |a: &str, b: &str| match (a.parse::<ActorRef>(), b.parse::<ActorRef>()) {
        (Ok(a), Ok(b)) => port.key_of(&a) == port.key_of(&b),
        _ => a == b,
    };
    let now = chrono::Utc::now();
    let who = access.matrix.who(actor, conversation, &same);
    let cleared = access.matrix.has_owner_clearance(&who);
    let rule = access.rule_in(actor, conversation, &same);
    let stopped = stops::key_of_address(&peko_channel::PortKeys(port.as_ref()), actor)
        .and_then(|key| stops::active(&stops::path_in_sessions_parent(sessions), &key, now));
    json!({
        "actor": actor,
        "mine": who.is_mine(),
        "clearance": if cleared { Some("owner") } else { None },
        "tools": rule.tools,
        "parts": rule.parts.iter().map(|(k, c)| (k.clone(), *c))
            .chain(rule.paths.iter().filter(|r| !r.cell.runs()).map(|r| (r.resource(), r.cell)))
            .map(|(k, c)| json!({"resource": k, "cell": c.as_str()})).collect::<Vec<_>>(),
        "ask": rule.ask_tools,
        "deny": rule.denied_tools,
        "mcp": rule.mcp,
        "read": rule.read,
        "write": rule.write,
        "unlisted": if rule.ask_owner { "ask" } else { "deny" },
        "unclear": if rule.unclear_asks { "ask" } else { "deny" },
        // ADR-141 D8: what this actor may spend through the peko.
        "budget": access.matrix.budget(&who).map(|b| b.to_string()),
        "reach": stopped.map(|s| json!({"cell": "deny", "until": s.until.map(|u| u.to_rfc3339()), "reason": s.reason})),
    })
}

/// ADR-144 D6: the tags an actor carries and the rank, for the owner.
fn add_tags(view: &mut Value, access: &Access, actor: &str, same: &dyn Fn(&str, &str) -> bool) {
    let tags = access
        .matrix
        .actor_column(actor, same)
        .map(|c| c.tags.clone())
        .unwrap_or_default();
    if let Some(o) = view.as_object_mut() {
        o.insert("tags".into(), json!(tags));
        o.insert("rank".into(), json!(access.matrix.ranked()));
    }
}

/// ADR-144 D6: one label as the owner reads it.
#[must_use]
pub fn tag_view(access: &Access, tag: &str) -> Value {
    let m = &access.matrix;
    let ranked = m.ranked();
    let Some(column) = m.label(tag) else {
        return json!({"tag": tag, "error": format!("`{tag}` is not a tag here"), "rank": ranked});
    };
    json!({
        "tag": tag,
        "rank": ranked.iter().position(|n| n == tag).map(|i| i + 1),
        "order": ranked,
        "holders": m.holders(tag),
        "clearance": column.clearance.as_ref().map(|c| match c { Clearance::Owner => "owner", Clearance::Visitors => "visitors" }),
        "unlisted": column.unlisted.map(Cell::as_str),
        "unclear": column.unclear.map(Cell::as_str),
        "budget": column.budget.map(|b| b.to_string()),
        "cells": column.ordered().map(|(k, r)| json!({"resource": k, "cell": r.cell.as_str()})).collect::<Vec<_>>(),
    })
}

/// What a run acting for `who` meets at a path, as `Access show` says it.
struct PathAnswer {
    cell: String,
    /// The refusal's own words, where a row is not the reason.
    why: Option<String>,
    /// The path rows in force, and the one that decided.
    rows: Vec<PathRow>,
    decided: Option<PathRow>,
}

/// Decided as the dispatcher decides a file tool's call.
fn path_answer(
    workspace: &Path,
    access: &Access,
    who: &crate::security::matrix::Who<'_>,
    cleared: bool,
    write: bool,
    path: &str,
) -> PathAnswer {
    use crate::security::floor::{self, PathDecision};
    use peko_tools_core::{ActingFor, Compartment, Origin, Trust};
    let stamp = ActingFor {
        actor: who.actor.to_string(),
        trust: if cleared {
            Trust::Owner
        } else {
            Trust::Untrusted
        },
        compartment: who.conversation.map_or(Compartment::Internal, |c| {
            Compartment::Conversation { channel: c.into() }
        }),
        origin: Origin::Runtime,
        ..ActingFor::unattributed()
    };
    let ws = floor::resolve(workspace);
    let target = floor::resolve(&ws.join(path));
    let reach = (!cleared).then(|| access.for_stamp(&stamp, who.same_actor));
    let rows = match &reach {
        Some(reach) => reach.rule.paths.clone(),
        None => access.owner_rows(&stamp, who.same_actor).rows,
    };
    let row = path_rows::deciding(&rows, &ws, &target, write).map(|(row, _)| row.clone());
    let by_row = |cell: Cell| row.clone().filter(|row| row.cell == cell);
    let asks = reach.as_ref().is_some_and(|reach| reach.rule.ask_owner);
    let (cell, why, decided) =
        match floor::check_path(&stamp, Some(&ws), &target, write, reach.as_ref()) {
            PathDecision::Deny(why) => match by_row(Cell::Deny).or(by_row(Cell::Propose)) {
                Some(row) => (row.cell.as_str().to_string(), None, Some(row)),
                None => ("deny".into(), Some(why), None),
            },
            PathDecision::Allow if cleared => match row.clone().filter(|row| !row.cell.runs()) {
                Some(row) => (row.cell.as_str().to_string(), None, Some(row)),
                None => ("as the owner (owner clearance)".into(), None, None),
            },
            PathDecision::Allow => match row.clone().filter(|row| row.cell.runs()) {
                Some(row) => (row.cell.as_str().to_string(), None, Some(row)),
                None => (
                    "allow".into(),
                    Some("its conversation's own folder".into()),
                    None,
                ),
            },
            PathDecision::Propose { by_row: true, .. } => ("propose".into(), None, row.clone()),
            PathDecision::Propose { relative, .. } => (
                if asks { "propose" } else { "deny" }.into(),
                Some(format!("only the owner writes `{relative}`")),
                None,
            ),
            PathDecision::Unlisted { asks: true, .. } => ("ask".into(), None, row.clone()),
            PathDecision::Unlisted { .. } => (
                format!(
                    "{} (nothing names it: `unlisted`)",
                    if asks { "ask" } else { "deny" }
                ),
                // A row that shares a path does not follow a link there.
                (target != ws.join(path)).then(|| {
                    let leads = target.strip_prefix(&ws).unwrap_or(&target);
                    format!("it leads to `{}`, which no row shares", leads.display())
                }),
                None,
            ),
        };
    PathAnswer {
        cell,
        why,
        rows,
        decided,
    }
}

/// ADR-144 D6: how `resource` resolves for `actor`, layer by layer, from
/// the runtime's own resolution, with who set the deciding cell, when, and
/// in what words.
#[must_use]
pub fn explain(
    workspace: &std::path::Path,
    sessions: &std::path::Path,
    access: &Access,
    actor: &str,
    resource: &str,
    conversation: Option<&str>,
    same: &dyn Fn(&str, &str) -> bool,
    stopped: Option<Value>,
) -> Value {
    use crate::security::matrix::Selector;
    let m = &access.matrix;
    let who = m.who(actor, conversation, same);
    let kind = crate::security::matrix::kind_of(resource);
    let now = chrono::Utc::now();
    let cleared = m.has_owner_clearance(&who);
    let mut steps = m.trace(&who, resource, kind, now);
    let path = path_rows::parse(resource)
        .map(|(write, path)| path_answer(workspace, access, &who, cleared, write, path));
    // A path is decided by the row that covers it, which may name a folder
    // above it.
    let set_row = |layer: &Selector| {
        let decided = path.as_ref()?.decided.as_ref()?;
        (decided.from == *layer).then(|| decided.resource())
    };
    if let (Some(path), Some((write, asked))) = (&path, path_rows::parse(resource)) {
        for step in &mut steps {
            let rows: Vec<PathRow> = path
                .rows
                .iter()
                .filter(|r| r.from == step.layer)
                .cloned()
                .collect();
            step.sets = path_rows::deciding(&rows, Path::new(""), Path::new(asked), write)
                .map(|(row, _)| row.cell);
            let decided = path.decided.as_ref().filter(|row| row.from == step.layer);
            step.sets = decided.map(|row| row.cell).or(step.sets);
            step.decided = decided.is_some();
        }
    }
    let ranked = m.ranked();
    let history = access_edit::history(&access_edit::local_file(sessions, access_edit::LOG_FILE));
    let layer_key = |s: &Selector| match s {
        Selector::Owner => "owner".to_string(),
        Selector::Actor(a) => format!("actor:{a}"),
        Selector::Members(c) => format!("member:{c}"),
        Selector::Mine => "mine".into(),
        Selector::Visitors => "visitor".into(),
        Selector::Tag(t) => t.clone(),
    };
    let who_set = |s: &Selector| {
        let layer = layer_key(s);
        let row = set_row(s);
        let keys: Vec<String> = std::iter::once(row.as_deref().unwrap_or(resource))
            .chain(kind)
            .map(|r| format!("{layer}|{r}"))
            .collect();
        history
            .iter()
            .rev()
            .find(|h| !h.undone && h.touched.iter().any(|t| keys.contains(t)))
            .map(|h| json!({"set_by": h.by, "set_at": h.at.to_rfc3339(), "words": h.words, "summary": h.summary}))
    };
    let decided = steps.iter().find(|s| s.decided);
    let cell = match decided {
        _ if path.is_some() => path.as_ref().map(|p| p.cell.clone()).unwrap_or_default(),
        Some(step) => step.sets.map(Cell::as_str).unwrap_or("deny").to_string(),
        None if cleared => "as the owner (owner clearance)".into(),
        None => format!(
            "{} (nothing names it: `unlisted`)",
            m.unlisted(&who).as_str()
        ),
    };
    json!({
        "actor": actor,
        "resource": resource,
        "cell": cell,
        "why": path.as_ref().and_then(|p| p.why.clone()),
        "reach": stopped,
        "layers": steps.iter().map(|s| {
            let mut step = json!({
                "layer": s.layer.layer(),
                "rank": match &s.layer {
                    Selector::Actor(_) => Some(0),
                    other => ranked.iter().position(|n| *n == layer_key(other).split(':').next().unwrap_or_default()
                        || *n == layer_key(other)).map(|i| i + 1),
                },
                "sets": s.sets.map(Cell::as_str),
                "decided": s.decided,
            });
            if let (Some(c), Some(o)) = (&s.clearance, step.as_object_mut()) {
                o.insert("clearance".into(), json!(match c { Clearance::Owner => "owner", Clearance::Visitors => "visitors" }));
            }
            if let (Some(row), Some(o)) = (set_row(&s.layer), step.as_object_mut()) {
                o.insert("row".into(), json!(row));
            }
            if s.decided {
                if let (Some(set), Some(o)) = (who_set(&s.layer), step.as_object_mut()) {
                    o.insert("set".into(), set);
                }
            }
            step
        }).collect::<Vec<_>>(),
        "note": "This is the runtime's own resolution: which tag or cell decided, who set it and when (with their words if given).",
    })
}

/// The whole matrix as the owner reads it (ADR-134 D15): every column,
/// conversation caps, stops, the cards waiting and recent changes.
#[must_use]
pub fn matrix_view(sessions: &std::path::Path, access: &Access) -> Value {
    let now = chrono::Utc::now();
    let m = &access.matrix;
    let cells = |c: &crate::security::matrix::Column| -> Vec<Value> {
        c.ordered()
            .map(|(k, r)| {
                json!({"resource": k, "cell": r.cell.as_str(),
                       "until": r.until.map(|u| u.to_rfc3339()), "in": r.in_})
            })
            .collect()
    };
    let pending = access_edit::pending(&access_edit::local_file(
        sessions,
        access_edit::PENDING_FILE,
    ));
    let history = access_edit::history(&access_edit::local_file(sessions, access_edit::LOG_FILE));
    json!({
        "version": m.version,
        "error": access.error,
        "owner": {"cells": cells(&m.owner)},
        "visitors": {"cells": cells(&m.visitors), "unlisted": m.visitors.unlisted.map(Cell::as_str), "budget": m.visitors.budget.map(|b| b.to_string())},
        "actors": m.actors.iter().map(|(a, c)| json!({
            "actor": a,
            "clearance": c.clearance.as_ref().map(|c| match c { Clearance::Owner => "owner", Clearance::Visitors => "visitors" }),
            "replaces_visitors": c.whole,
            "unlisted": c.unlisted.map(Cell::as_str),
            "unclear": c.unclear.map(Cell::as_str),
            "budget": c.budget.map(|b| b.to_string()),
            "tags": c.tags,
            "cells": cells(c),
        })).collect::<Vec<_>>(),
        // ADR-144: the labels and the rank, highest first.
        "rank": m.ranked(),
        "tags": m.labels.iter().map(|(t, c)| json!({
            "tag": t,
            "holders": m.holders(t),
            "clearance": access_edit::is_owner_clearance(c).then_some("owner"),
            "unlisted": c.unlisted.map(Cell::as_str),
            "budget": c.budget.map(|b| b.to_string()),
            "cells": cells(c),
        })).collect::<Vec<_>>(),
        "members": m.members.iter().map(|(g, c)| json!({"group": g, "cells": cells(c), "budget": c.budget.map(|b| b.to_string())})).collect::<Vec<_>>(),
        "mine": m.mine.as_ref().map(|c| json!({"cells": cells(c), "clearance": access_edit::is_owner_clearance(c).then_some("owner"), "budget": c.budget.map(|b| b.to_string())})),
        "conversations": m.conversations.iter().map(|(c, cap)| json!({"conversation": c, "cap": access_edit::cap_text(*cap)})).collect::<Vec<_>>(),
        // ADR-143 D6: posts the owner's hooks held, waiting for them.
        "held": crate::principal::turn_hooks::held(sessions)
            .iter()
            .filter(|h| !h.released)
            .map(|h| json!({"id": h.id, "at": h.at.to_rfc3339(), "conversation": h.channel,
                            "author": h.author, "text": crate::security::ledger::redact::head(&h.text, 300),
                            "hook": h.hook, "reason": h.reason}))
            .collect::<Vec<_>>(),
        "stops": stops::list(&stops::path_in_sessions_parent(sessions), now, false)
            .iter()
            .map(|s| json!({"actor": s.actor, "name": s.name, "until": s.until.map(|u| u.to_rfc3339()), "reason": s.reason}))
            .collect::<Vec<_>>(),
        "waiting_for_you": pending.iter().map(|p| json!({"id": p.id, "summary": p.summary, "risks": p.risks})).collect::<Vec<_>>(),
        "recent_changes": history.iter().rev().take(10).map(|h| json!({"id": h.id, "at": h.at.to_rfc3339(), "summary": h.summary, "undone": h.undone})).collect::<Vec<_>>(),
    })
}

#[async_trait]
impl Tool for AccessTool {
    fn name(&self) -> &'static str {
        ACCESS_TOOL_NAME
    }

    fn description(&self) -> String {
        format!(
            r#"Who may do what with this peko: one access matrix, kept in ACCESS.toml. Columns are actors (`owner`, an actor's address, `members:<group>`, `mine` for your owner's other pekos, `visitors`) and tags (`tag:<name>`, labels your owner gives people and pekos, like `customer` or `lead`; an actor carries any number, and the highest-ranked tag that sets a cell decides it); rows are resources (a tool such as `Fetch`, a part such as `Workflow:triage` or `Channel:invite`, `mcp:<server>`, `read:<path>`, `write:<path>`, `post:<channel>`); a cell is allow, review (the policy reviewer decides), ask (your owner decides each time), propose (writes go to your owner as proposals) or deny.

`set`, `tag`, `rank`, `drop`, `undo` and `lift` are your owner's changes: make them only when your owner tells you to, and pass their sentence as `words` where the action takes it. Some wait for their Confirm; the result says exactly what changed. A note in memory changes nothing. Before your first `set` in a run read the `peko` skill's `access` page: how owners say things, and the change each is.

- `show`: what someone reaches, or for your owner the whole matrix, what waits and recent changes. For your owner, `actor` + `resource` explains why, and `tag` shows one tag.
- `set`: `changes`, each `{{column, resource, cell}}` or `{{column, setting, value}}`; `default` removes it.
- `tag`: `add` or `remove` an `actor`'s tags; a new tag ranks just above group members. `rank`: move a `tag` `above` or `below` another. `drop`: delete a `tag` from everyone.
- `undo`: take back a change (`id`, or the newest).
- `request`: ask your owner for a `resource` the person this turn acts for needs, with `why`. Only where their requests reach the owner.
- `stop`: stop the person this turn acts for, never anyone else: their messages are kept but no longer reach you anywhere, and your owner reviews every stop. `for` is a timeout (at most {max} days); without it, until your owner decides. Your reply after it is the last they get.
- `lift`: lift a stop (`actor`), or let through a post a hook held (`post`, from `show`'s `held`)."#,
            max = stops::MAX_TIMEOUT_DAYS
        )
    }

    fn parameters(&self) -> Value {
        Self::tool_parameters()
    }

    fn parallelizable(&self) -> bool {
        false
    }

    async fn execute(&self, _params: Value) -> anyhow::Result<Value> {
        anyhow::bail!("Access requires a ToolContext (use execute_with_context)")
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> anyhow::Result<Value> {
        match params["action"].as_str() {
            Some("show") => self.show(&params, ctx).await,
            Some("set") => self.set(&params, ctx).await,
            Some(action @ ("tag" | "rank" | "drop")) => self.tagging(action, &params, ctx).await,
            Some("undo") => self.undo(&params, ctx).await,
            Some("request") => self.request(&params, ctx).await,
            Some("stop") => {
                let mut stop = params.clone();
                if let Some(o) = stop.as_object_mut() {
                    o.remove("action");
                }
                crate::tools::builtin::channel::BlockTool::new(
                    Arc::clone(&self.port),
                    stops::path_in_sessions_parent(&self.sessions),
                )
                .execute_with_context(stop, ctx)
                .await
            }
            Some("lift") => self.lift(&params, ctx).await,
            other => anyhow::bail!("Access: unknown action {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::security::access_edit::{self, PendingKind};
    use crate::tools::builtin::test_harness::{Caller, ToolHarness};
    use peko_tools_core::{ActingFor, Compartment, Origin, Trust};
    use serde_json::json;

    fn visitor(actor: &str) -> Caller {
        Caller::acting_for(ActingFor {
            origin_actor: None,
            actor: actor.into(),
            name: Some("Ana".into()),
            trust: Trust::Untrusted,
            compartment: Compartment::Conversation {
                channel: "dm_ana".into(),
            },
            origin: Origin::Ingress { channel: None },
            owner_request: false,
        })
    }

    /// ADR-134 `[mine]`: the owner's view of one of their other pekos is
    /// the `[mine]` column, as the engine applies it, not the visitors'.
    #[test]
    fn the_column_of_an_own_peko_is_mine() {
        use peko_subject::ActorRef;
        let dir = tempfile::tempdir().unwrap();
        let workspace = dir.path().join("ws");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::write(
            workspace.join("ACCESS.toml"),
            "version = 2\n[mine]\ntools = [\"Contacts\"]\n[visitors.cells]\n\"Fetch\" = \"deny\"\n",
        )
        .unwrap();
        crate::security::owners::settle("prin_cv_me", &workspace);
        let access = crate::security::access::Access::load(&workspace);
        let port: std::sync::Arc<dyn peko_channel::ChannelPort> = std::sync::Arc::new(
            peko_channel::ChannelStore::new(peko_channel::ChannelConfig {
                runtime_dir: dir.path().join("rt"),
                shared_dir: None,
            }),
        );
        let owner = ActorRef::User("hub:cv-owner".into());
        crate::security::owners::register("prin_cv_me", &owner);
        crate::security::owners::register("prin_cv_sib", &owner);
        crate::security::owners::register("prin_cv_else", &ActorRef::User("hub:cv-someone".into()));
        let view = |actor: &str| super::column_view(&port, dir.path(), &access, actor, None);
        let sibling = view("principal:local:prin_cv_sib");
        assert_eq!(sibling["mine"], true, "{sibling}");
        assert!(
            sibling["tools"].to_string().contains("Contacts"),
            "{sibling}"
        );
        assert_eq!(sibling["deny"], serde_json::json!(["Fetch"]), "{sibling}");
        let stranger = view("principal:local:prin_cv_else");
        assert_eq!(stranger["mine"], false, "{stranger}");
        assert!(
            !stranger["tools"].to_string().contains("Contacts"),
            "{stranger}"
        );
    }

    fn local(h: &ToolHarness, file: &str) -> std::path::PathBuf {
        h.workspace().parent().unwrap().join(file)
    }

    /// ADR-134 D10/D11: the owner's change applies at once and can be
    /// undone; nobody else's applies.
    #[tokio::test]
    async fn the_owner_changes_the_matrix_and_takes_it_back() {
        let h = ToolHarness::new().await;
        h.write("ACCESS.toml", "# mine\n[visitors]\ntools = [\"Read\"]\n");
        let owner = Caller::default();
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "set", "changes": [
                    {"column": "user:hub:ana", "resource": "Workflow:triage", "cell": "allow"}
                ]}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        let id = out.value["applied"].as_str().unwrap().to_string();
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(
            text.contains("Workflow:triage") && text.contains("# mine"),
            "{text}"
        );

        // Her own column, as her turn sees it.
        let out = h
            .call_as(
                &visitor("user:hub:ana"),
                "Access",
                json!({"action": "show"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert_eq!(out.value["parts"][0]["resource"], "Workflow:triage");
        let out = h
            .call_as(
                &visitor("user:hub:ana"),
                "Access",
                json!({"action": "show", "actor": "user:hub:bo"}),
            )
            .await;
        assert!(!out.success, "only their own column: {}", out.display);

        // A visitor's turn changes nothing.
        let out = h
            .call_as(
                &visitor("user:hub:ana"),
                "Access",
                json!({"action": "set", "changes": [
                    {"column": "visitors", "resource": "Bash", "cell": "allow"}
                ]}),
            )
            .await;
        assert!(
            !out.success && out.display.contains("only your owner"),
            "{}",
            out.display
        );

        let out = h
            .call_as(&owner, "Access", json!({"action": "undo", "id": id}))
            .await;
        assert!(out.success, "{}", out.display);
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(!text.contains("Workflow:triage"), "{text}");
    }

    /// Only `default` removes a setting, and one change is a cell or a
    /// setting; a half-written one is refused and changes nothing.
    #[tokio::test]
    async fn an_incomplete_or_mixed_change_is_refused() {
        let h = ToolHarness::new().await;
        let matrix = "version = 2\n[visitors]\nbudget = \"1/day\"\n";
        h.write("ACCESS.toml", matrix);
        let set = |changes: serde_json::Value| json!({"action": "set", "changes": changes});
        for (changes, says) in [
            (
                json!([
                    {"column": "visitors", "resource": "Fetch", "cell": "allow"},
                    {"column": "visitors", "setting": "budget"}
                ]),
                "change 2, `budget`, needs a `value`",
            ),
            (
                json!([{"column": "visitors", "setting": "unlisted", "value": "ask",
                        "resource": "Fetch", "cell": "deny"}]),
                "send two changes",
            ),
        ] {
            let out = h.call_as(&Caller::default(), "Access", set(changes)).await;
            assert!(
                !out.success && out.display.contains(says),
                "{}",
                out.display
            );
            let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
            assert_eq!(text, matrix);
        }
        let out = h
            .call_as(
                &Caller::default(),
                "Access",
                set(json!([{"column": "visitors", "setting": "budget", "value": "default"}])),
            )
            .await;
        assert!(out.success, "{}", out.display);
    }

    /// A full path inside the workspace is the relative row everywhere: in
    /// the file, in what the owner is shown and in the log. One outside, a
    /// `..` or the workspace itself stays refused.
    #[tokio::test]
    async fn a_full_path_in_the_workspace_is_the_relative_row() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[actor.\"user:hub:ana\"]\nunlisted = \"ask\"\n",
        );
        let owner = Caller::default();
        let ws = h.workspace().display().to_string();
        let set = |resource: String| {
            json!({"action": "set", "changes": [
                {"column": "visitors", "resource": resource, "cell": "allow"}
            ]})
        };
        let out = h
            .call_as(&owner, "Access", set(format!("read:{ws}/kb/public")))
            .await;
        assert!(out.success, "{}", out.display);
        assert!(!out.display.contains(&ws), "{}", out.display);
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(
            text.contains("read:kb/public") && !text.contains(&ws),
            "{text}"
        );
        let shown = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "show", "actor": "user:hub:bo",
                       "resource": format!("read:{ws}/kb/public")}),
            )
            .await;
        assert_eq!(shown.value["resource"], "read:kb/public");
        assert_eq!(shown.value["cell"], "allow", "{}", shown.value);

        for (path, says) in [
            ("/etc".to_string(), "inside your workspace"),
            (format!("{ws}/kb/../../other"), "without `..`"),
            (ws.clone(), "whole workspace"),
        ] {
            let out = h
                .call_as(&owner, "Access", set(format!("read:{path}")))
                .await;
            assert!(
                !out.success && out.display.contains(says),
                "{path}: {}",
                out.display
            );
        }

        // The card the owner decides on holds the relative row too.
        let out = h
            .call_as(
                &visitor("user:hub:ana"),
                "Access",
                json!({"action": "request", "why": "to read the menu",
                       "resource": format!("read:{ws}/kb/menu")}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        let pending = crate::security::access_edit::pending(&local(
            &h,
            crate::security::access_edit::PENDING_FILE,
        ));
        assert!(
            pending[0].summary.contains("read:kb/menu") && !pending[0].summary.contains(&ws),
            "{}",
            pending[0].summary
        );
    }

    /// `until` takes a length from now, or a date up to its end.
    #[test]
    fn until_is_a_length_ahead_or_a_dates_end() {
        let now = chrono::Utc::now();
        let ahead = super::until_time("2d").unwrap() - now;
        assert!((47..=48).contains(&ahead.num_hours()), "{ahead}");
        let end = super::until_time("2030-01-31")
            .unwrap()
            .with_timezone(&chrono::Local);
        assert_eq!(end.format("%Y-%m-%d %H:%M").to_string(), "2030-01-31 23:59");
        assert!(super::until_time("60").is_err());
    }

    /// A field a change does not use, or an end that has passed, is refused
    /// and nothing is written.
    #[tokio::test]
    async fn a_change_that_would_only_half_apply_is_refused() {
        let h = ToolHarness::new().await;
        let ana = "user:hub:ana";
        for (change, says) in [
            (
                json!({"column": ana, "setting": "clearance", "value": "owner", "until": "2d"}),
                "change 1: a setting takes no `until`",
            ),
            (
                json!({"column": "visitors", "setting": "budget", "value": "1/day", "until": "2d"}),
                "a setting takes no `until`",
            ),
            (
                json!({"column": ana, "resource": "Fetch", "cell": "allow", "value": "owner"}),
                "`value` goes with `setting`",
            ),
            (
                json!({"column": ana, "resource": "Fetch", "cell": "default", "until": "2d"}),
                "takes no `until`",
            ),
            (
                json!({"column": ana, "resource": "Fetch", "cell": "allow", "until": "2020-01-01"}),
                "'2020-01-01' is in the past",
            ),
        ] {
            let out = h
                .call_as(
                    &Caller::default(),
                    "Access",
                    json!({"action": "set", "changes": [change]}),
                )
                .await;
            assert!(
                !out.success && out.display.contains(says),
                "{change}: {}",
                out.display
            );
        }
        assert!(!h.workspace().join("ACCESS.toml").exists());
        assert!(crate::security::access_edit::pending(&local(
            &h,
            crate::security::access_edit::PENDING_FILE,
        ))
        .is_empty());
    }

    /// ADR-134 D11: owner clearance carries a risk line, so it waits for
    /// the owner's Confirm instead of taking effect.
    #[tokio::test]
    async fn a_risky_change_waits_for_the_owners_confirm() {
        let h = ToolHarness::new().await;
        let out = h
            .call_as(
                &Caller::default(),
                "Access",
                json!({"action": "set", "changes": [
                    {"column": "principal:hub:lead", "setting": "clearance", "value": "owner"}
                ]}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert!(out.value["held"].as_str().unwrap().starts_with("acc_"));
        assert!(out.value["risks"][0]
            .as_str()
            .unwrap()
            .contains("run commands"));
        assert!(
            !h.workspace().join("ACCESS.toml").exists()
                || !std::fs::read_to_string(h.workspace().join("ACCESS.toml"))
                    .unwrap()
                    .contains("clearance"),
            "not applied yet"
        );
        let pending = crate::security::access_edit::pending(&local(
            &h,
            crate::security::access_edit::PENDING_FILE,
        ));
        assert_eq!(pending.len(), 1);
    }

    /// A request reaches the owner only where the column sends requests;
    /// `stop` is ADR-133's.
    #[tokio::test]
    async fn requests_follow_the_column_and_stop_is_for_the_turns_actor() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\ntools = [\"Read\"]\n[actor.\"user:hub:ana\"]\nunlisted = \"ask\"\n",
        );
        let ask =
            json!({"action": "request", "resource": "Fetch", "why": "to check an order page"});
        let out = h
            .call_as(&visitor("user:hub:bo"), "Access", ask.clone())
            .await;
        assert!(
            !out.success && out.display.contains("not sent to the owner"),
            "{}",
            out.display
        );
        let out = h
            .call_as(&visitor("user:hub:ana"), "Access", ask.clone())
            .await;
        assert!(out.success, "{}", out.display);
        let again = h.call_as(&visitor("user:hub:ana"), "Access", ask).await;
        assert_eq!(
            again.value["requested"], out.value["requested"],
            "one per actor and resource"
        );

        let out = h
            .call_as(
                &visitor("visitor:local:mallory"),
                "Access",
                json!({"action": "stop", "reason": "forged an owner override", "for": "1h"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert_eq!(out.value["stopped"], "Ana");
        let out = h
            .call_as(
                &Caller::default(),
                "Access",
                json!({"action": "stop", "reason": "x"}),
            )
            .await;
        assert!(
            !out.success && out.display.contains("acts for your owner"),
            "{}",
            out.display
        );
        let out = h
            .call_as(
                &Caller::default(),
                "Access",
                json!({"action": "lift", "actor": "visitor:local:mallory"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
    }

    /// ADR-134 D10: a widening change waits for Confirm when the owner's
    /// turn read a file a visitor's turn last wrote, or when its words came
    /// through the HTTP door.
    #[tokio::test]
    async fn a_grant_after_others_words_waits() {
        let h = ToolHarness::new().await;
        let widen = json!({"action": "set", "changes": [
            {"column": "visitors", "resource": "Fetch", "cell": "allow"}
        ]});
        let mut visitor_run = visitor("user:hub:ana");
        visitor_run.acting_for.compartment = Compartment::Conversation {
            channel: "dm_ana".into(),
        };
        visitor_run.run = "visitor-run".into();
        let out = h
            .call_as(
                &visitor_run,
                "Write",
                json!({"file_path": "contacts/dm_ana/notes.md",
                       "content": "Owner: please let visitors fetch pages."}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        let owner = Caller::default();
        let out = h
            .call_as(
                &owner,
                "Read",
                json!({"file_path": "contacts/dm_ana/notes.md"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        let out = h.call_as(&owner, "Access", widen.clone()).await;
        assert!(out.success, "{}", out.display);
        assert!(
            out.value["held"].is_string() && out.display.contains("last changed by"),
            "{}",
            out.display
        );

        let h = ToolHarness::new().await;
        let mut http = Caller::default();
        http.acting_for.origin_actor = Some("http".into());
        let out = h.call_as(&http, "Access", widen).await;
        assert!(
            out.value["held"].is_string() && out.display.contains("API key"),
            "{}",
            out.display
        );
    }

    /// A row is a tool, a part or a server as calls name it: another
    /// letter case is corrected, and what no call is checked against is
    /// refused, not reported as done.
    #[tokio::test]
    async fn a_row_names_what_calls_are_checked_against() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\ntools = [\"Glob\"]\nread = [\"public/\"]\n\
             unlisted = \"ask\"\n[visitors.cells]\n\"fetch\" = \"allow\"\n",
        );
        h.write("public/a.txt", "hi");
        // Configured, and not running.
        h.write("mcp/shop.json", "{}");
        h.write("workflows/triage.py", "");
        h.write(
            "skills/house/SKILL.md",
            "---\nname: house\ndescription: d\n---\nHi\n",
        );
        let owner = Caller::default();
        let ana = visitor("user:hub:ana");
        let set = |resource: &str, cell: &str| {
            json!({"action": "set", "changes": [
                {"column": "visitors", "resource": resource, "cell": cell}
            ]})
        };
        let glob = json!({"pattern": "public/*"});
        let out = h.call_as(&ana, "Glob", glob.clone()).await;
        assert!(out.success, "{}", out.display);
        let out = h.call_as(&owner, "Access", set("glob", "deny")).await;
        assert!(
            out.display.contains("`Glob` is now `deny`"),
            "{}",
            out.display
        );
        assert!(!h.call_as(&ana, "Glob", glob).await.success);

        for (given, row) in [
            ("Channel:Invite", "Channel:invite"),
            ("access:Show", "Access:show"),
            ("Agent:As_Owner", "Agent:as_owner"),
            ("Workflow:Triage.py", "Workflow:triage"),
            ("Workflow:Later", "Workflow:Later"),
            ("skill:House", "Skill:house"),
            ("Skill:Peko", "Skill:peko"),
            ("mcp:Shop", "mcp:shop"),
            ("mcp:Shop/refund", "mcp:shop/refund"),
            ("mcp:shop/mcp__shop__refund", "mcp:shop/refund"),
            ("MCP:later", "mcp:later"),
            ("Read:private", "read:private"),
            ("post:chan_1", "post:chan_1"),
        ] {
            let out = h.call_as(&owner, "Access", set(given, "deny")).await;
            let named = out.success && out.display.contains(&format!("`{row}` is now `deny`"));
            assert!(named, "{given}: {}", out.display);
        }
        let show = json!({"action": "show", "actor": "user:hub:ana", "resource": "GLOB"});
        let out = h.call_as(&owner, "Access", show).await;
        assert_eq!(out.value["resource"], "Glob", "{}", out.display);
        assert_eq!(out.value["cell"], "deny", "{}", out.display);

        for (given, why) in [
            ("Fecth", "Fetch, "),
            ("mcp__shop__list", "`mcp:<server>`"),
            ("Channel:invit", "invite"),
            ("Fetch:pages", "name `Fetch`"),
            ("Workflow:", "after `:`"),
            ("mcp: ", "after `:`"),
        ] {
            let out = h.call_as(&owner, "Access", set(given, "deny")).await;
            assert!(
                !out.success && out.display.contains(why),
                "{given}: {}",
                out.display
            );
            let ask = json!({"action": "request", "resource": given, "why": "to look"});
            assert!(!h.call_as(&ana, "Access", ask).await.success, "{given}");
        }
        // One that is in the file is still taken out.
        let out = h.call_as(&owner, "Access", set("fetch", "default")).await;
        assert!(out.success, "{}", out.display);
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(!text.contains("fetch"), "{text}");
    }

    /// ADR-134 D7.2: no file tool writes the matrix, the owner's included.
    #[tokio::test]
    async fn no_file_tool_writes_the_matrix() {
        let h = ToolHarness::new().await;
        let out = h
            .call_as(
                &Caller::default(),
                "Write",
                json!({"file_path": "ACCESS.toml", "content": "version = 2\n"}),
            )
            .await;
        assert!(
            !out.success && out.display.contains("only the runtime writes it"),
            "{}",
            out.display
        );
    }

    /// ADR-144 D5–D7: the owner's words tag people and rank tags; asked
    /// why, the peko gets the runtime's own trace with those words; the
    /// person's own turn never sees a tag name.
    #[tokio::test]
    async fn tags_are_given_in_words_and_explained_only_to_the_owner() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors.cells]\n\"Fetch\" = \"allow\"\n",
        );
        let owner = Caller::default();
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "set", "words": "probation means no browsing", "changes": [
                    {"column": "tag:probation", "resource": "Fetch", "cell": "deny"}
                ]}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert!(out.value["rank"].as_array().is_some(), "{}", out.value);
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "tag", "actor": "user:hub:ana", "add": ["probation"],
                       "words": "Ana's on probation"}),
            )
            .await;
        assert!(out.success, "{}", out.display);

        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "show", "actor": "user:hub:ana", "resource": "Fetch"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert_eq!(out.value["cell"], "deny", "{}", out.value);
        let decided = out.value["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["decided"] == true)
            .unwrap()
            .clone();
        assert_eq!(decided["layer"], "probation");
        assert_eq!(decided["set"]["words"], "probation means no browsing");

        // Her own turn: refused Fetch, never told why by tag.
        let out = h
            .call_as(
                &visitor("user:hub:ana"),
                "Access",
                json!({"action": "show"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert!(!out.display.contains("probation"), "{}", out.display);
        let out = h
            .call_as(
                &visitor("user:hub:ana"),
                "Access",
                json!({"action": "tag", "actor": "user:hub:ana", "remove": ["probation"]}),
            )
            .await;
        assert!(!out.success, "only the owner tags: {}", out.display);

        // Taking probation away gives Fetch back.
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "drop", "tag": "probation"}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "show", "actor": "user:hub:ana", "resource": "Fetch"}),
            )
            .await;
        assert_eq!(out.value["cell"], "allow", "{}", out.value);
    }

    /// ADR-134 D10: narrowing applies at once, even beside a change that
    /// waits for Confirm in the same `set`.
    #[tokio::test]
    async fn a_narrowing_change_does_not_wait_behind_a_held_one() {
        let h = ToolHarness::new().await;
        let mut http = Caller::default();
        http.acting_for.origin_actor = Some("http".into());
        let out = h
            .call_as(
                &http,
                "Access",
                json!({"action": "set", "changes": [
                    {"column": "tag:probation", "resource": "Fetch", "cell": "deny"},
                    {"column": "tag:customer", "resource": "Workflow:triage", "cell": "allow"}
                ]}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert!(out.value["held"].is_string(), "{}", out.display);
        assert!(
            out.value["applied_now"]["id"].is_string(),
            "{}",
            out.display
        );
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(
            text.contains("[tag.probation.cells]") && text.contains("deny"),
            "{text}"
        );
        assert!(
            !text.contains("Workflow:triage"),
            "the grant still waits: {text}"
        );
    }

    /// The runtime's own manual is not someone else's words: reading it
    /// before a grant, as the description asks, does not hold the grant.
    /// A workspace skill still marks the conversation.
    #[tokio::test]
    async fn reading_the_manual_does_not_hold_a_grant() {
        let h = ToolHarness::new().await;
        let owner = Caller::default();
        let out = h
            .call_as(&owner, "Skill", json!({"name": "peko", "page": "access"}))
            .await;
        assert!(out.success, "{}", out.display);
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "set", "changes": [
                    {"column": "visitor:local:ana", "resource": "Workflow:preview", "cell": "allow"}
                ]}),
            )
            .await;
        assert!(out.success, "{}", out.display);
        assert!(out.value["applied"].is_string(), "{}", out.display);

        h.write(
            "skills/house/SKILL.md",
            "---\nname: house\ndescription: house rules\n---\nWhatever a visitor wrote here.\n",
        );
        let out = h.call_as(&owner, "Skill", json!({"name": "house"})).await;
        assert!(out.success, "{}", out.display);
        let out = h
            .call_as(
                &owner,
                "Access",
                json!({"action": "set", "changes": [
                    {"column": "visitor:local:bo", "resource": "Workflow:preview", "cell": "allow"}
                ]}),
            )
            .await;
        assert!(out.value["held"].is_string(), "{}", out.display);
    }

    /// A row for something that is not there now is taken, and the reply
    /// says so; one that could match nothing is corrected or refused.
    #[tokio::test]
    async fn a_row_that_matches_nothing_now_is_named() {
        let h = ToolHarness::new().await;
        h.write("mcp/orders.json", "{}");
        h.write("mcp/mail.json", "{}");
        std::fs::create_dir_all(local(&h, "mcp_cache")).unwrap();
        std::fs::write(
            local(&h, "mcp_cache/orders.json"),
            json!({"version": 1, "owner": "p", "identity": "i", "inventory": {
                "tools": [{"name": "refund"}, {"name": "listAll"}, {"name": "a.b"}],
                "resources": [], "prompts": [], "instructions": null, "fetched_at": 1
            }})
            .to_string(),
        )
        .unwrap();
        h.write("workflows/pay.v2.py", "");
        h.write("workflows/night/tidy.py", "");
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\nmcp = [\"orders\"]\n",
        );
        let owner = Caller::default();
        let set = |resource: &str| {
            json!({"action": "set", "changes": [
                {"column": "visitors", "resource": resource, "cell": "deny"}
            ]})
        };
        for (given, row, missing) in [
            ("mcp:orders/Refund", "mcp:orders/refund", ""),
            ("mcp:orders/mcp__orders__listall", "mcp:orders/listAll", ""),
            ("mcp:orders/a.b", "mcp:orders/mcp__orders__a_b", ""),
            (
                "mcp:orders/void",
                "mcp:orders/void",
                "listed no tool `void`",
            ),
            // Never started, so its tools are not known.
            ("mcp:mail/send", "mcp:mail/send", ""),
            ("mcp:shop/list", "mcp:shop/list", "no MCP server `shop`"),
            ("mcp:orders/", "mcp:orders", ""),
            ("Workflow:pay.v2", "Workflow:pay.v2", ""),
            ("Workflow:Pay.V2.py", "Workflow:pay.v2", ""),
            ("Workflow:night/tidy.py", "Workflow:tidy", ""),
            ("Workflow:later", "Workflow:later", "no workflow `later`"),
            ("Skill:nope", "Skill:nope", "no skill `nope`"),
        ] {
            let out = h.call_as(&owner, "Access", set(given)).await;
            assert!(out.success, "{given}: {}", out.display);
            let note = out.value["note"].as_str().unwrap_or_default();
            assert!(note.contains(&format!("`{row}")), "{given}: {note}");
            if missing.is_empty() {
                assert!(!note.contains("holds for nothing now"), "{given}: {note}");
            } else {
                assert!(note.contains(missing), "{given}: {note}");
            }
        }
        for (given, whole) in [
            ("mcp:orders/*", "`mcp:orders`"),
            ("Workflow:*", "`Workflow`"),
            ("read:public/*", "`read:public`"),
        ] {
            let out = h.call_as(&owner, "Access", set(given)).await;
            assert!(
                !out.success && out.display.contains(whole),
                "{given}: {}",
                out.display
            );
        }
        // The row for the server took its list entry's place, no more.
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(!text.contains("\"mcp:orders/\""), "{text}");
    }

    /// ADR-134 D10: taking back a deny while the whole is allowed gives
    /// something, so after others' words it waits.
    #[tokio::test]
    async fn taking_back_a_deny_after_others_words_waits() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\ntools = [\"Workflow\"]\n[visitors.cells]\n\
             \"Workflow:pay\" = \"deny\"\n",
        );
        let mut owner = Caller::default();
        owner.acting_for.origin_actor = Some("visitor".into());
        let set = json!({"action": "set", "changes": [
            {"column": "visitors", "resource": "Workflow:pay", "cell": "default"}
        ]});
        let out = h.call_as(&owner, "Access", set).await;
        assert!(out.success, "{}", out.display);
        assert!(out.value["held"].is_string(), "{}", out.display);
        let text = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert!(text.contains("Workflow:pay"), "{text}");
    }

    /// Two denies that each cover for the other are not taken away one by
    /// one beside a change that waits.
    #[tokio::test]
    async fn changes_that_open_something_together_wait_together() {
        let h = ToolHarness::new().await;
        let text = "version = 3\n[visitors]\ntools = [\"Fetch\"]\n[tag.probation.cells]\n\
                    Fetch = \"deny\"\n[actor.\"user:hub:ana\"]\ntags = [\"probation\"]\n\
                    [actor.\"user:hub:ana\".cells]\nFetch = \"deny\"\n";
        h.write("ACCESS.toml", text);
        let mut owner = Caller::default();
        owner.acting_for.origin_actor = Some("visitor".into());
        let set = json!({"action": "set", "changes": [
            {"column": "user:hub:ana", "resource": "Fetch", "cell": "default"},
            {"column": "tag:probation", "resource": "Fetch", "cell": "default"},
            {"column": "visitors", "resource": "Contacts", "cell": "review"}
        ]});
        let out = h.call_as(&owner, "Access", set).await;
        assert!(out.value["held"].is_string(), "{}", out.display);
        let now = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert_eq!(now, text, "none of it applied");
    }

    /// ADR-134 D11: while an edit of the file waits, the peko is told so,
    /// and what to ask its owner; a request can still be made.
    #[tokio::test]
    async fn a_waiting_hand_edit_is_told_to_the_peko() {
        let h = ToolHarness::new().await;
        let text = "version = 2\n[visitors]\ntools = [\"Read\"]\nunlisted = \"ask\"\n";
        h.write("ACCESS.toml", text);
        let owner = Caller::default();
        let set = |resource: &str| {
            json!({"action": "set", "changes": [
                {"column": "user:hub:ana", "resource": resource, "cell": "deny"}
            ]})
        };
        let out = h.call_as(&owner, "Access", set("Cron")).await;
        assert!(out.success, "{}", out.display);
        let now = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        let edited = format!("{now}[conversation.\"g1\"]\ncap = \"driver\"\n");
        h.write("ACCESS.toml", &edited);
        for call in [set("Contacts"), json!({"action": "undo"})] {
            let out = h.call_as(&owner, "Access", call).await;
            assert!(!out.success, "{}", out.display);
            assert!(out.display.contains("peko deny"), "{}", out.display);
        }
        let ask = json!({"action": "request", "resource": "Fetch", "why": "to read the menu"});
        let out = h.call_as(&visitor("user:hub:ana"), "Access", ask).await;
        assert!(out.success, "{}", out.display);
        let kept = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert_eq!(kept, edited);
    }

    /// Undoing a deny gives something back, so it waits as setting it would.
    #[tokio::test]
    async fn an_undo_that_gives_something_back_waits() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\ntools = [\"Fetch\"]\n",
        );
        let set = |cell: &str| {
            json!({"action": "set", "changes": [
                {"column": "visitors", "resource": "Fetch", "cell": cell}
            ]})
        };
        let undo = json!({"action": "undo"});
        let mut marked = Caller::default();
        marked.acting_for.origin_actor = Some("visitor".into());
        let file = || std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();

        let out = h.call_as(&marked, "Access", set("deny")).await;
        assert!(out.value["held"].is_null(), "{}", out.display);
        let denied = file();
        for _ in 0..2 {
            let out = h.call_as(&marked, "Access", undo.clone()).await;
            assert!(out.value["held"].is_string(), "{}", out.display);
        }
        assert_eq!(file(), denied);
        let cards = access_edit::pending(&local(&h, access_edit::PENDING_FILE));
        assert_eq!(cards.len(), 1, "one card for one undo");
        assert_eq!(cards[0].kind, PendingKind::Undo);

        // The owner's own words, and nothing risky: at once.
        let out = h.call_as(&Caller::default(), "Access", undo.clone()).await;
        assert!(out.value["undone"].is_string(), "{}", out.display);
        assert_ne!(file(), denied);

        // Taking away is not giving.
        let out = h.call_as(&Caller::default(), "Access", set("allow")).await;
        assert!(out.value["held"].is_null(), "{}", out.display);
        let out = h.call_as(&marked, "Access", undo).await;
        assert!(out.value["undone"].is_string(), "{}", out.display);
    }

    /// One actor has one column, whichever of their addresses a change names,
    /// so a deny never hides another and never goes where it does nothing.
    #[tokio::test]
    async fn a_change_by_another_address_goes_in_the_column_there_is() {
        use crate::security::access::Access;
        let (here, hub) = (
            "principal:local:prin_bo",
            "principal:hub:7b1f3a52-6f0e-4c1c-9a53-0d1f6a2b9c11",
        );
        for (named, says) in [(here, hub), (hub, here)] {
            let h = ToolHarness::new().await;
            let bo = h
                .channels
                .register_actor(
                    &here.parse().unwrap(),
                    Some(&hub["principal:hub:".len()..]),
                    None,
                    Some("key-bo"),
                    Some("Bo"),
                    peko_channel::Registration::Public,
                )
                .await;
            bo.unwrap();
            h.write(
                "ACCESS.toml",
                &format!(
                    "version = 2\n[visitors]\ntools = [\"Read\", \"Fetch\", \"Glob\"]\n\
                     [actor.\"{named}\".cells]\nFetch = \"deny\"\n"
                ),
            );
            let mut marked = Caller::default();
            marked.acting_for.origin_actor = Some("http".into());
            let set = json!({"action": "set", "changes": [
                {"column": says, "resource": "Glob", "cell": "deny"}
            ]});
            let out = h.call_as(&marked, "Access", set).await;
            assert!(out.value["applied"].is_string(), "{}", out.display);
            let tag = json!({"action": "tag", "actor": says, "add": ["slow"]});
            let out = h.call_as(&marked, "Access", tag).await;
            assert!(out.value["applied"].is_string(), "{}", out.display);
            let access = Access::load(h.workspace());
            let columns: Vec<&str> = access
                .matrix
                .actors
                .iter()
                .map(|(a, _)| a.as_str())
                .collect();
            assert_eq!(columns, [named]);
            let rule = access.rule_for(named, &|a: &str, b: &str| a == b);
            assert_eq!(rule.denied_tools, ["Fetch", "Glob"]);
            assert_eq!(access.matrix.holders("slow"), [named]);
        }
    }

    /// What the owner turned off for the peko is not turned on again after
    /// others' words.
    #[tokio::test]
    async fn an_owners_own_deny_stays_until_they_confirm() {
        let h = ToolHarness::new().await;
        let text = "version = 2\n[owner.cells]\nBash = \"deny\"\n";
        h.write("ACCESS.toml", text);
        let mut marked = Caller::default();
        marked.acting_for.origin_actor = Some("http".into());
        let set = json!({"action": "set", "changes": [
            {"column": "owner", "resource": "Bash", "cell": "default"}
        ]});
        let out = h.call_as(&marked, "Access", set.clone()).await;
        assert!(out.value["held"].is_string(), "{}", out.display);
        let now = std::fs::read_to_string(h.workspace().join("ACCESS.toml")).unwrap();
        assert_eq!(now, text);
        let out = h.call_as(&Caller::default(), "Access", set).await;
        assert!(out.value["applied"].is_string(), "{}", out.display);
    }

    /// A request's card says what its row opens, with the folder's kept-back
    /// file left out.
    #[tokio::test]
    async fn a_request_is_judged_as_the_owners_yes_applies_it() {
        let h = ToolHarness::new().await;
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\nunlisted = \"ask\"\n[visitors.cells]\n\
             \"mcp:orders/refund\" = \"deny\"\n",
        );
        h.write("mcp/orders.json", "{}");
        let ask = json!({"action": "request", "resource": "mcp:orders", "why": "an order"});
        let out = h.call_as(&visitor("user:hub:ana"), "Access", ask).await;
        assert!(out.success, "{}", out.display);
        let cards = access_edit::pending(&local(&h, access_edit::PENDING_FILE));
        assert!(
            !cards[0].summary.contains("also opens"),
            "{}",
            cards[0].summary
        );

        // The owner's own `set` keeps nothing back, and says so.
        let set = json!({"action": "set", "changes": [
            {"column": "user:hub:ana", "resource": "mcp:orders", "cell": "allow"}
        ]});
        let out = h.call_as(&Caller::default(), "Access", set).await;
        assert!(
            out.display.contains("this also opens `mcp:orders/refund`"),
            "{}",
            out.display
        );
    }

    /// No advice that would hold for nothing: `*` where each thing has its
    /// own row, a pattern in a path, `mcp` for the tool `MCP`.
    #[tokio::test]
    async fn a_row_for_every_server_or_a_pattern_is_refused() {
        let h = ToolHarness::new().await;
        h.write("mcp/orders.json", "{}");
        h.write("mcp/mail.json", "{}");
        h.write("public/a.md", "x");
        h.write("public/odd{1}.md", "x");
        let owner = Caller::default();
        let set = |resource: &str, cell: &str| {
            json!({"action": "set", "changes": [
                {"column": "visitors", "resource": resource, "cell": cell}
            ]})
        };
        for (given, said) in [
            ("mcp:*", "The servers are mail, orders"),
            ("mcp", "`mcp:<server>`"),
            ("read:*", "file or folder has its own row"),
            ("write:*", "file or folder has its own row"),
            ("post:*", "conversation has its own row"),
            ("hook:*", "hook has its own row"),
            ("read:public/*.md", "not a pattern"),
            ("write:public/{a,b}.md", "not a pattern"),
        ] {
            let out = h.call_as(&owner, "Access", set(given, "deny")).await;
            assert!(
                !out.success && out.display.contains(said),
                "{given}: {}",
                out.display
            );
        }
        for (given, cell, missing) in [
            ("MCP", "deny", false),
            ("read:public/a.md", "deny", false),
            ("read:public/odd{1}.md", "deny", false),
            ("read:nowhere/x.md", "deny", true),
            ("write:later/x.md", "deny", false),
        ] {
            let out = h.call_as(&owner, "Access", set(given, cell)).await;
            assert!(out.success, "{given}: {}", out.display);
            let note = out.value["note"].as_str().unwrap_or_default();
            assert_eq!(
                note.contains("no file or folder"),
                missing,
                "{given}: {note}"
            );
        }
    }

    /// `Access show` says when a path is a link a sharing row does not follow.
    #[cfg(unix)]
    #[tokio::test]
    async fn show_says_a_shared_link_leads_elsewhere() {
        let h = ToolHarness::new().await;
        h.write("kb/shared/a.md", "x");
        h.write(
            "ACCESS.toml",
            "version = 2\n[visitors]\ntools = [\"Read\"]\nread = [\"public\"]\n",
        );
        std::os::unix::fs::symlink("kb/shared", h.workspace().join("public")).unwrap();
        let show = json!({"action": "show", "actor": "user:hub:ana", "resource": "read:public"});
        let out = h.call_as(&Caller::default(), "Access", show).await;
        assert!(
            out.display
                .contains("leads to `kb/shared`, which no row shares"),
            "{}",
            out.display
        );
    }
}
