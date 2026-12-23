//! Changing the access matrix (ADR-134 D10, D11).
//!
//! A change names a column and either a cell or a setting. The runtime
//! applies it to `ACCESS.toml` (keeping the file's comments), records the
//! text before and after so the owner can undo it, and judges it first:
//! a change that widens someone else's column after the turn read others'
//! words, or one that carries a risk line, is held as a card for the
//! owner instead of applied. Pending changes and requests sit in the
//! peko's local state, never in the workspace.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::access::{Access, ACCESS_FILE};
use super::matrix::{Cap, Cell, Clearance, Column, Matrix};

/// Where pending changes and requests are kept, beside the sessions.
pub const PENDING_FILE: &str = "access_pending.json";
/// The log of applied changes, for Undo.
pub const LOG_FILE: &str = "access_log.jsonl";
/// Every pending item's id starts so (approval ids are routed by prefix).
pub const REQUEST_ID_PREFIX: &str = "acc_";

/// Which column a change is in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum Target {
    Owner,
    Visitors,
    Mine,
    Actor(String),
    Members(String),
    /// A conversation's settings (`cap`).
    Conversation(String),
    /// ADR-144: a label (`tag:<name>`).
    Tag(String),
}

impl Target {
    /// Parse `owner`, `visitors`, `mine`, `actor:<address>`,
    /// `members:<channel>`, `conversation:<channel>`, or a bare actor
    /// address (`user:hub:…`, `principal:hub:…`).
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        Ok(match text {
            "owner" => Self::Owner,
            "visitors" => Self::Visitors,
            "mine" => Self::Mine,
            _ => {
                if let Some(rest) = text.strip_prefix("actor:") {
                    Self::Actor(rest.to_string())
                } else if let Some(rest) = text.strip_prefix("members:") {
                    Self::Members(rest.to_string())
                } else if let Some(rest) = text.strip_prefix("conversation:") {
                    Self::Conversation(rest.to_string())
                } else if let Some(rest) = text.strip_prefix("tag:") {
                    Self::Tag(rest.trim().to_string())
                } else if text.contains(':') {
                    Self::Actor(text.to_string())
                } else {
                    return Err(format!(
                        "`{text}` names no column: use owner, visitors, mine, an actor's \
                         address, members:<group>, tag:<name>, or conversation:<channel>"
                    ));
                }
            }
        })
    }

    /// The table path in `ACCESS.toml`.
    fn table(&self) -> (String, Option<String>) {
        match self {
            Self::Owner => ("owner".into(), None),
            Self::Visitors => ("visitors".into(), None),
            Self::Mine => ("mine".into(), None),
            Self::Actor(a) => ("actor".into(), Some(a.clone())),
            Self::Members(c) => ("members".into(), Some(c.clone())),
            Self::Conversation(c) => ("conversation".into(), Some(c.clone())),
            Self::Tag(t) => ("tag".into(), Some(t.clone())),
        }
    }

    /// As people read it.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Owner => "you".into(),
            Self::Visitors => "every visitor".into(),
            Self::Mine => "your other pekos".into(),
            Self::Actor(a) => a.clone(),
            Self::Members(c) => format!("the members of {c}"),
            Self::Conversation(c) => c.clone(),
            Self::Tag(t) => format!("everyone tagged `{t}`"),
        }
    }

    /// The layer a change to this column touches, as `Access show` names
    /// layers (ADR-144 D6).
    #[must_use]
    pub fn layer(&self) -> String {
        match self {
            Self::Owner => "owner".into(),
            Self::Visitors => crate::security::matrix::FACT_VISITOR.into(),
            Self::Mine => crate::security::matrix::FACT_MINE.into(),
            Self::Actor(a) => format!("actor:{a}"),
            Self::Members(c) => format!("member:{c}"),
            Self::Conversation(c) => format!("conversation:{c}"),
            Self::Tag(t) => t.clone(),
        }
    }
}

/// One change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "change", rename_all = "snake_case")]
pub enum Change {
    /// `resource = cell`, or back to the default when `cell` is `None`.
    Cell {
        column: Target,
        resource: String,
        cell: Option<Cell>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        until: Option<DateTime<Utc>>,
    },
    /// `clearance`, `unlisted`, `unclear` or `cap`; `None` removes it.
    Setting {
        column: Target,
        key: String,
        value: Option<String>,
    },
    /// ADR-144 D5: give an actor labels, or take them. A label not made
    /// yet is made, just above `member`.
    Tag {
        actor: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        add: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        remove: Vec<String>,
    },
    /// ADR-144 D3: move one tag just above or just below another.
    Rank {
        tag: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        above: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        below: Option<String>,
    },
    /// ADR-144 D5: delete a label, taking it from everyone who has it.
    Drop { tag: String },
}

impl Change {
    /// The column a cell or setting is in; tag changes touch no column.
    #[must_use]
    pub fn column(&self) -> Option<&Target> {
        match self {
            Self::Cell { column, .. } | Self::Setting { column, .. } => Some(column),
            Self::Tag { .. } | Self::Rank { .. } | Self::Drop { .. } => None,
        }
    }

    /// Whether it changes tags or their rank (ADR-144), which is judged by
    /// what it does to people.
    #[must_use]
    pub fn is_tagging(&self) -> bool {
        matches!(
            self,
            Self::Tag { .. } | Self::Rank { .. } | Self::Drop { .. }
        )
    }

    /// `layer|resource` keys this change sets, so `Access show` can say
    /// who set a cell and when (ADR-144 D6).
    #[must_use]
    pub fn touched(&self) -> Vec<String> {
        match self {
            Self::Cell {
                column, resource, ..
            } => vec![format!("{}|{resource}", column.layer())],
            Self::Setting { column, key, .. } => vec![format!("{}|{key}", column.layer())],
            Self::Tag { actor, add, remove } => add
                .iter()
                .chain(remove)
                .map(|t| format!("actor:{actor}|tag:{t}"))
                .collect(),
            Self::Rank { tag, .. } | Self::Drop { tag } => vec![format!("{tag}|rank")],
        }
    }

    /// The change in a sentence.
    #[must_use]
    pub fn describe(&self, name: &dyn Fn(&Target) -> String) -> String {
        match self {
            Self::Cell {
                column,
                resource,
                cell,
                until,
            } => {
                let until = until
                    .map(|u| format!(" until {}", u.format("%Y-%m-%d %H:%M UTC")))
                    .unwrap_or_default();
                match cell {
                    Some(cell) => format!(
                        "{}: `{resource}` is now `{}`{until}",
                        name(column),
                        cell.as_str()
                    ),
                    None => format!("{}: `{resource}` back to the default", name(column)),
                }
            }
            Self::Setting { column, key, value } => match (key.as_str(), value.as_deref()) {
                ("clearance", Some("owner")) => {
                    format!("{}: everything you can do (owner clearance)", name(column))
                }
                ("cap", Some("driver")) => format!(
                    "{}: each turn gets the standing of whoever started it (uncapped)",
                    name(column)
                ),
                ("budget", Some(value)) => match crate::security::matrix::Budget::parse(value) {
                    Ok(b) => format!(
                        "{}: each may spend {} on models through this peko",
                        name(column),
                        b.words()
                    ),
                    Err(_) => format!("{}: `budget` = `{value}`", name(column)),
                },
                ("budget", None) => format!("{}: no budget", name(column)),
                ("origins", Some(value)) => format!(
                    "Anyone who opens {} can talk to this peko, without an account",
                    origins_of(value).join(" or ")
                ),
                ("origins", None) => "This peko is no longer on any website".to_string(),
                ("budget_all", Some(value)) => {
                    match crate::security::matrix::Budget::parse(value) {
                        Ok(b) => format!(
                            "All visitors together may spend {} on models through this peko",
                            b.words()
                        ),
                        Err(_) => format!("`budget_all` = `{value}`"),
                    }
                }
                ("budget_all", None) => {
                    "All visitors together: back to the default budget".to_string()
                }
                ("new_visitors", Some(value)) => {
                    format!("At most {value} new website visitors a day")
                }
                ("anonymous", Some("off")) => {
                    "Only visitors a website names (signed in) may chat at the visitor door; \
                     anyone else is turned away"
                        .to_string()
                }
                ("anonymous", _) => {
                    "Anyone who opens a listed website may chat at the visitor door, signed in \
                     or not"
                        .to_string()
                }
                (key, Some(value)) => format!("{}: `{key}` = `{value}`", name(column)),
                (key, None) => format!("{}: `{key}` removed", name(column)),
            },
            Self::Tag { actor, add, remove } => {
                let who = name(&Target::Actor(actor.clone()));
                let list = |tags: &[String]| {
                    tags.iter()
                        .map(|t| format!("`{t}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                };
                match (add.is_empty(), remove.is_empty()) {
                    (false, true) => format!("{who} is now tagged {}", list(add)),
                    (true, false) => format!("{who} is no longer tagged {}", list(remove)),
                    _ => format!(
                        "{who} is now tagged {} and no longer {}",
                        list(add),
                        list(remove)
                    ),
                }
            }
            Self::Rank { tag, above, below } => match (above, below) {
                (Some(other), _) => format!("`{tag}` now ranks just above `{other}`"),
                (_, Some(other)) => format!("`{tag}` now ranks just below `{other}`"),
                _ => format!("`{tag}` moved"),
            },
            Self::Drop { tag } => format!("the tag `{tag}` is gone, from everyone who had it"),
        }
    }
}

/// Apply `changes` to `text` (an `ACCESS.toml`), returning the new text,
/// which is checked to parse. A version-1 file becomes version 2.
pub fn apply(text: &str, changes: &[Change]) -> Result<String, String> {
    use toml_edit::{DocumentMut, Item, Table};
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    if doc.get("version").and_then(Item::as_integer).unwrap_or(1) < 2 {
        let mut fresh = DocumentMut::new();
        fresh.insert("version", toml_edit::value(2));
        for (key, item) in doc.iter() {
            fresh.insert(key, item.clone());
        }
        doc = fresh;
    }
    // ADR-144: tags need version 3.
    if changes
        .iter()
        .any(|c| c.is_tagging() || matches!(c.column(), Some(Target::Tag(_))))
        && doc.get("version").and_then(Item::as_integer).unwrap_or(1) < 3
    {
        doc.insert("version", toml_edit::value(3));
    }
    for change in changes {
        let column = match change {
            Change::Tag { actor, add, remove } => {
                tag_actor(&mut doc, actor, add, remove)?;
                continue;
            }
            Change::Rank { tag, above, below } => {
                rank_tag(&mut doc, tag, above.as_deref(), below.as_deref())?;
                continue;
            }
            Change::Drop { tag } => {
                drop_label(&mut doc, tag)?;
                continue;
            }
            Change::Cell { column, .. } | Change::Setting { column, .. } => column,
        };
        if let Target::Tag(tag) = column {
            ensure_label(&mut doc, tag)?;
        }
        let (kind, key) = column.table();
        // An actor that has a v1 `[contact]` section keeps it there.
        let kind = match (&kind[..], &key) {
            ("actor", Some(k))
                if doc
                    .get("contact")
                    .and_then(Item::as_table)
                    .is_some_and(|t| t.contains_key(k)) =>
            {
                "contact".to_string()
            }
            _ => kind,
        };
        if !doc.contains_key(&kind) {
            let mut t = Table::new();
            t.set_implicit(key.is_some());
            doc.insert(&kind, Item::Table(t));
        }
        let mut table = doc[kind.as_str()]
            .as_table_mut()
            .ok_or_else(|| format!("`{kind}` in ACCESS.toml is not a table"))?;
        if let Some(key) = &key {
            if !table.contains_key(key) {
                table.insert(key, Item::Table(Table::new()));
            }
            table = table[key.as_str()]
                .as_table_mut()
                .ok_or_else(|| format!("`{kind}.{key}` in ACCESS.toml is not a table"))?;
        }
        match change {
            Change::Cell {
                resource,
                cell,
                until,
                ..
            } => {
                // A plain list entry for the same resource would shadow
                // the cell; it moves into the cells table.
                for (list, prefix) in [
                    ("tools", ""),
                    ("mcp", "mcp:"),
                    ("read", "read:"),
                    ("write", "write:"),
                ] {
                    if let Some(name) = resource
                        .strip_prefix(prefix)
                        .filter(|_| prefix.is_empty() != resource.contains(':'))
                    {
                        if let Some(array) = table.get_mut(list).and_then(Item::as_array_mut) {
                            array.retain(|v| {
                                v.as_str().is_none_or(|s| {
                                    s.trim_end_matches('/') != name.trim_end_matches('/')
                                })
                            });
                        }
                    }
                }
                if !table.contains_key("cells") {
                    table.insert("cells", Item::Table(Table::new()));
                }
                let cells = table["cells"]
                    .as_table_mut()
                    .ok_or("`cells` in ACCESS.toml is not a table")?;
                match (cell, until) {
                    (None, _) => {
                        cells.remove(resource);
                    }
                    (Some(cell), None) => {
                        cells.insert(resource, toml_edit::value(cell.as_str()));
                    }
                    (Some(cell), Some(until)) => {
                        let mut inline = toml_edit::InlineTable::new();
                        inline.insert("cell", cell.as_str().into());
                        inline.insert("until", until.to_rfc3339().into());
                        cells.insert(resource, Item::Value(toml_edit::Value::InlineTable(inline)));
                    }
                }
            }
            Change::Setting { key, value, .. } => match value {
                // ADR-146 D2: the file holds origins as a list.
                Some(value) if key == "origins" => {
                    let mut list = toml_edit::Array::new();
                    for origin in origins_of(value) {
                        list.push(origin);
                    }
                    if list.is_empty() {
                        table.remove(key);
                    } else {
                        table.insert(key, toml_edit::value(list));
                    }
                }
                Some(value) if key == "new_visitors" => {
                    let count = crate::security::matrix::parse_new_visitors_text(value)?;
                    table.insert(key, toml_edit::value(i64::from(count)));
                }
                Some(value) if key == "anonymous" => {
                    table.insert(key, toml_edit::value(value == "on"));
                }
                Some(value) => {
                    table.insert(key, toml_edit::value(value.as_str()));
                }
                None => {
                    table.remove(key);
                }
            },
            Change::Tag { .. } | Change::Rank { .. } | Change::Drop { .. } => {}
        }
    }
    let updated = doc.to_string();
    Access::parse(&updated).map_err(|e| format!("the change would not be valid: {e}"))?;
    Ok(updated)
}

/// The `[tag.<name>]` table, made when missing (ADR-144 D5).
fn ensure_label(doc: &mut toml_edit::DocumentMut, name: &str) -> Result<(), String> {
    use toml_edit::{Item, Table};
    crate::security::matrix::check_label(name)?;
    let exists = doc
        .get("tag")
        .and_then(Item::as_table)
        .is_some_and(|t| t.contains_key(name));
    if exists {
        return Ok(());
    }
    // The file's tables carry no order of their own, so a new label's
    // place is written into `rank`: just above group members, under the
    // labels already there (ADR-144 D3).
    let mut order = Access::parse(&doc.to_string())
        .map(|a| a.matrix.ranked())
        .unwrap_or_else(|_| {
            vec![
                crate::security::matrix::FACT_MEMBER.into(),
                crate::security::matrix::FACT_MINE.into(),
                crate::security::matrix::FACT_VISITOR.into(),
            ]
        });
    let at = order
        .iter()
        .position(|n| n == crate::security::matrix::FACT_MEMBER)
        .unwrap_or(order.len());
    order.insert(at, name.to_string());
    let mut rank = toml_edit::Array::new();
    for n in &order {
        rank.push(n.as_str());
    }
    doc.insert("rank", toml_edit::value(rank));
    if !doc.contains_key("tag") {
        let mut t = Table::new();
        t.set_implicit(true);
        doc.insert("tag", Item::Table(t));
    }
    let tags = doc["tag"]
        .as_table_mut()
        .ok_or("`tag` in ACCESS.toml is not a table")?;
    if !tags.contains_key(name) {
        tags.insert(name, Item::Table(Table::new()));
    }
    Ok(())
}

/// The table an actor's own column is in: a v1 `[contact]` section keeps
/// it there, otherwise `[actor."…"]`, made when missing.
fn actor_table<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    actor: &str,
) -> Result<&'a mut toml_edit::Table, String> {
    use toml_edit::{Item, Table};
    let kind = if doc
        .get("contact")
        .and_then(Item::as_table)
        .is_some_and(|t| t.contains_key(actor))
    {
        "contact"
    } else {
        "actor"
    };
    if !doc.contains_key(kind) {
        let mut t = Table::new();
        t.set_implicit(true);
        doc.insert(kind, Item::Table(t));
    }
    let table = doc[kind]
        .as_table_mut()
        .ok_or_else(|| format!("`{kind}` in ACCESS.toml is not a table"))?;
    if !table.contains_key(actor) {
        table.insert(actor, Item::Table(Table::new()));
    }
    table[actor]
        .as_table_mut()
        .ok_or_else(|| format!("`{kind}.{actor}` in ACCESS.toml is not a table"))
}

fn tag_actor(
    doc: &mut toml_edit::DocumentMut,
    actor: &str,
    add: &[String],
    remove: &[String],
) -> Result<(), String> {
    use toml_edit::Array;
    for tag in add {
        ensure_label(doc, tag)?;
    }
    let table = actor_table(doc, actor)?;
    if !table.contains_key("tags") {
        table.insert("tags", toml_edit::value(Array::new()));
    }
    let tags = table["tags"]
        .as_array_mut()
        .ok_or("`tags` in ACCESS.toml is not a list")?;
    for tag in add {
        if !tags.iter().any(|v| v.as_str() == Some(tag.as_str())) {
            tags.push(tag.as_str());
        }
    }
    tags.retain(|v| v.as_str().is_none_or(|t| !remove.iter().any(|r| r == t)));
    if tags.is_empty() {
        table.remove("tags");
    }
    Ok(())
}

fn rank_tag(
    doc: &mut toml_edit::DocumentMut,
    tag: &str,
    above: Option<&str>,
    below: Option<&str>,
) -> Result<(), String> {
    let matrix = Access::parse(&doc.to_string())?.matrix;
    let mut order = matrix.ranked();
    let other = above
        .or(below)
        .ok_or("say which tag it goes `above` or `below`")?;
    for name in [tag, other] {
        if name == "owner" {
            return Err("the owner is above every tag and is not ranked".into());
        }
        if !order.iter().any(|n| n == name) {
            return Err(format!("`{name}` is not a tag here"));
        }
    }
    if tag == other {
        return Err("a tag cannot move relative to itself".into());
    }
    order.retain(|n| n != tag);
    let at = order
        .iter()
        .position(|n| n == other)
        .expect("checked above");
    order.insert(if above.is_some() { at } else { at + 1 }, tag.to_string());
    let mut array = toml_edit::Array::new();
    for name in &order {
        array.push(name.as_str());
    }
    doc.insert("rank", toml_edit::value(array));
    Ok(())
}

fn drop_label(doc: &mut toml_edit::DocumentMut, tag: &str) -> Result<(), String> {
    use toml_edit::Item;
    let removed = doc
        .get_mut("tag")
        .and_then(Item::as_table_mut)
        .and_then(|t| t.remove(tag))
        .is_some();
    if !removed {
        return Err(format!("`{tag}` is not a tag here"));
    }
    for kind in ["actor", "contact"] {
        let Some(table) = doc.get_mut(kind).and_then(Item::as_table_mut) else {
            continue;
        };
        for (_, item) in table.iter_mut() {
            let Some(actor) = item.as_table_mut() else {
                continue;
            };
            if let Some(tags) = actor.get_mut("tags").and_then(Item::as_array_mut) {
                tags.retain(|v| v.as_str() != Some(tag));
                if tags.is_empty() {
                    actor.remove("tags");
                }
            }
        }
    }
    if let Some(rank) = doc.get_mut("rank").and_then(Item::as_array_mut) {
        rank.retain(|v| v.as_str() != Some(tag));
    }
    Ok(())
}

/// What a change does to someone's reach (D10, D11).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assessment {
    /// It gives someone other than the owner more than they had.
    pub widening: bool,
    /// Risk lines, written by the runtime: a change with any waits for
    /// the owner's Confirm.
    pub risks: Vec<String>,
}

/// Resources a non-owner reaching would make a risk line (the old floor,
/// and what runs code as the computer's user).
fn risk_of(resource: &str) -> Option<&'static str> {
    Some(match resource {
        "Bash" => "run commands on this computer, as you",
        "Computer" => "use your screen, mouse and keyboard",
        "Browser" => "use this peko's signed-in browser",
        "Secret" => "ask you for secrets",
        "Plan" | "Changes" => "change your plans and undo your work",
        "Agent:as_owner" => "hand you tasks that run as you",
        r if r.starts_with("Channel:") => "change who is in your groups and who can reach this peko",
        r if r.starts_with("post:") => "post into a conversation they are not part of",
        r if r.starts_with("write:hooks")
            || r.starts_with("write:mcp")
            || r.starts_with("write:skills")
            || r.starts_with("write:workflows") =>
        {
            "write code this peko runs as you, and with it change these rules and the record of what it did"
        }
        r if r.starts_with("write:") => "change files in this peko's workspace",
        _ => return None,
    })
}

/// Judge `changes` against the matrix before them.
#[must_use]
pub fn assess(before: &Matrix, changes: &[Change], name: &dyn Fn(&Target) -> String) -> Assessment {
    let mut out = Assessment::default();
    let mut risk = |line: String| {
        if !out.risks.contains(&line) {
            out.risks.push(line);
        }
    };
    let mut widening = false;
    for change in changes {
        let Some(column) = change.column() else {
            continue;
        };
        let who = name(column);
        match change {
            Change::Cell { column, .. } if *column == Target::Owner => {}
            Change::Cell {
                column,
                resource,
                cell,
                ..
            } => {
                let was = column_of(before, column)
                    .and_then(|c| c.cells.get(resource))
                    .map(|r| r.cell);
                let now = *cell;
                let wider = match (was, now) {
                    (_, None) => false,
                    (None, Some(c)) => c != Cell::Deny,
                    (Some(w), Some(c)) => c > w,
                };
                if wider {
                    widening = true;
                    if let Some(what) = risk_of(resource).filter(|_| now.is_some_and(Cell::runs)) {
                        risk(format!("Anyone who can talk to {who} can now {what}."));
                    }
                }
            }
            Change::Setting { column, key, value } => match (key.as_str(), value.as_deref()) {
                ("clearance", Some("owner")) => {
                    widening = true;
                    risk(format!(
                        "{who} can now do everything you can on this peko: run commands on this \
                         computer, read its conversations with you, and change these rules and \
                         the record of what it did. Anyone who can talk to {who} can steer that."
                    ));
                }
                ("clearance", Some(_)) => widening = true,
                ("cap", Some("driver")) => {
                    widening = true;
                    risk(format!(
                        "In {who}, each turn gets the standing of whoever started it, so \
                         whatever any member writes there can reach a turn with that standing."
                    ));
                }
                ("unlisted" | "unclear", Some("ask")) => {
                    widening = true;
                    if !matches!(column, Target::Owner) {
                        risk(format!("{who}'s requests for more now reach you as cards."));
                    }
                }
                // ADR-141 D8: no budget lets them spend without a stop.
                ("budget", None) => widening = true,
                // ADR-146 D2: a website not listed before opens this peko
                // to whoever opens that site.
                ("origins", Some(value)) => {
                    let had = &before.visitors.origins;
                    let new: Vec<String> = origins_of(value)
                        .into_iter()
                        .filter(|o| !had.contains(o))
                        .collect();
                    if !new.is_empty() {
                        widening = true;
                        risk(format!(
                            "Anyone on the internet who opens {} can talk to this peko, with what \
                             visitors reach here, and every reply is your money up to the budgets.",
                            new.join(" or ")
                        ));
                    }
                }
                _ => {}
            },
            Change::Tag { .. } | Change::Rank { .. } | Change::Drop { .. } => {}
        }
    }
    out.widening = widening;
    // A request that only reaches you is not a risk to anyone else.
    out.risks
        .retain(|r| !r.ends_with("now reach you as cards."));
    out
}

fn column_of<'a>(m: &'a Matrix, target: &Target) -> Option<&'a Column> {
    match target {
        Target::Owner => Some(&m.owner),
        Target::Visitors => Some(&m.visitors),
        Target::Mine => m.mine.as_ref(),
        Target::Actor(a) => m.actors.iter().find(|(x, _)| x == a).map(|(_, c)| c),
        Target::Members(g) => m.members.iter().find(|(x, _)| x == g).map(|(_, c)| c),
        Target::Conversation(_) => None,
        Target::Tag(t) => m.label(t),
    }
}

/// Judge `changes` by what they do (ADR-134 D11, ADR-144 D5): each cell and
/// setting as [`assess`] does, and, when tags or their rank change, every
/// tagged actor resolved before and after.
#[must_use]
pub fn judge(
    before: &Matrix,
    after: &Matrix,
    changes: &[Change],
    name: &dyn Fn(&Target) -> String,
) -> Assessment {
    let named = |t: &Target| match t {
        Target::Tag(tag) => {
            let n = after.holders(tag).len().max(before.holders(tag).len());
            format!("everyone tagged `{tag}` ({n} now)")
        }
        other => name(other),
    };
    let mut out = assess(before, changes, &named);
    let tagging = changes
        .iter()
        .any(|c| c.is_tagging() || matches!(c.column(), Some(Target::Tag(_))));
    if !tagging {
        return out;
    }
    let mut actors: Vec<String> = Vec::new();
    for m in [before, after] {
        for (actor, column) in &m.actors {
            if !column.tags.is_empty() && !actors.contains(actor) {
                actors.push(actor.clone());
            }
        }
    }
    let people = people_diff(before, after, &actors, name);
    out.widening |= people.widening;
    for risk in people.risks {
        if !out.risks.contains(&risk) {
            out.risks.push(risk);
        }
    }
    out
}

/// What `after` gives each of `actors` that `before` did not.
fn people_diff(
    before: &Matrix,
    after: &Matrix,
    actors: &[String],
    name: &dyn Fn(&Target) -> String,
) -> Assessment {
    let same = |a: &str, b: &str| a == b;
    let mut keys: Vec<String> = Vec::new();
    for m in [before, after] {
        let columns = std::iter::once(&m.visitors)
            .chain(m.actors.iter().map(|(_, c)| c))
            .chain(m.members.iter().map(|(_, c)| c))
            .chain(m.mine.iter())
            .chain(m.labels.iter().map(|(_, c)| c));
        for column in columns {
            for (key, _) in column.ordered() {
                if !keys.contains(key) {
                    keys.push(key.clone());
                }
            }
        }
    }
    let now = Utc::now();
    let mut out = Assessment::default();
    for actor in actors {
        let who = crate::security::matrix::Who {
            actor,
            conversation: None,
            mine: false,
            same_actor: &same,
        };
        let label = name(&Target::Actor(actor.clone()));
        if after.has_owner_clearance(actor, false, &same)
            && !before.has_owner_clearance(actor, false, &same)
        {
            out.widening = true;
            out.risks.push(format!(
                "{label} can now do everything you can on this peko: run commands on this \
                 computer, read its conversations with you, and change the record of what it \
                 did. Anyone who can talk to {label} can steer that."
            ));
        }
        if before.budget(&who).is_some() && after.budget(&who).is_none() {
            out.widening = true;
        }
        for (b, a) in [
            (before.unlisted(&who), after.unlisted(&who)),
            (before.unclear(&who), after.unclear(&who)),
        ] {
            out.widening |= a > b;
        }
        for key in &keys {
            let kind = key
                .split_once(':')
                .filter(|(k, _)| !matches!(*k, "read" | "write" | "post" | "mcp"))
                .map(|(k, _)| k.to_string());
            let resolve = |m: &Matrix| {
                m.cell(&who, key, kind.as_deref(), now)
                    .map_or_else(|| m.unlisted(&who), |(c, _)| c)
            };
            let (was, now_cell) = (resolve(before), resolve(after));
            if now_cell > was {
                out.widening = true;
                if let Some(what) = risk_of(key).filter(|_| now_cell.runs() && !was.runs()) {
                    let line = format!("Anyone who can talk to {label} can now {what}.");
                    if !out.risks.contains(&line) {
                        out.risks.push(line);
                    }
                }
            }
        }
    }
    out
}

/// The origins a setting's value names: separated by spaces or commas, as
/// a person or a peko writes several, each cleaned as the file keeps it.
pub fn origins_of(value: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in value.split(|c: char| c.is_whitespace() || c == ',') {
        let part = part
            .trim()
            .trim_matches(|c| c == '"' || c == '[' || c == ']');
        if part.is_empty() {
            continue;
        }
        let origin = crate::security::matrix::check_origin(part)
            .unwrap_or_else(|_| part.to_ascii_lowercase());
        if !out.contains(&origin) {
            out.push(origin);
        }
    }
    out
}

/// Check the values a change carries.
pub fn validate(changes: &[Change]) -> Result<(), String> {
    if changes.is_empty() {
        return Err("no changes".into());
    }
    for change in changes {
        match change {
            Change::Setting { column, key, value } => {
                let ok = match (key.as_str(), column) {
                    ("cap", Target::Conversation(_)) => value
                        .as_deref()
                        .is_none_or(|v| matches!(v, "least" | "driver")),
                    ("cap", _) => return Err("`cap` is set on conversation:<channel>".into()),
                    (_, Target::Conversation(_)) => {
                        return Err("a conversation holds only `cap`".into())
                    }
                    (_, Target::Tag(tag)) if crate::security::matrix::check_label(tag).is_err() => {
                        return Err(crate::security::matrix::check_label(tag).unwrap_err())
                    }
                    ("clearance", Target::Owner) => {
                        return Err("the owner already has everything".into())
                    }
                    ("clearance", _) => value
                        .as_deref()
                        .is_none_or(|v| matches!(v, "owner" | "visitors")),
                    ("unlisted" | "unclear", Target::Owner) => {
                        return Err("the owner has no `unlisted`/`unclear`".into())
                    }
                    ("unlisted" | "unclear", _) => {
                        value.as_deref().is_none_or(|v| matches!(v, "ask" | "deny"))
                    }
                    ("budget", Target::Owner) => {
                        return Err(
                            "the owner has no budget here; the peko's own is `peko quota`".into(),
                        )
                    }
                    ("budget", _) => match value.as_deref() {
                        None => true,
                        Some(v) => {
                            crate::security::matrix::Budget::parse(v)?;
                            true
                        }
                    },
                    (key, column)
                        if crate::security::matrix::WEB_SETTINGS.contains(&key)
                            && !matches!(column, Target::Visitors) =>
                    {
                        return Err(format!("`{key}` is set on `visitors`"))
                    }
                    // Whoever holds the private key names every customer:
                    // the owner sets it in the file, never through a turn.
                    ("identity_key", _) => {
                        return Err(
                            "`identity_key` is set by the owner in ACCESS.toml itself".into()
                        )
                    }
                    ("origins", _) => {
                        for origin in value.as_deref().map(origins_of).unwrap_or_default() {
                            crate::security::matrix::check_origin(&origin)?;
                        }
                        true
                    }
                    ("greeting", _) => value
                        .as_deref()
                        .is_none_or(|v| v.chars().count() <= crate::security::matrix::GREETING_MAX),
                    ("budget_all", _) => match value.as_deref() {
                        None => true,
                        Some(v) => {
                            crate::security::matrix::Budget::parse(v)?;
                            true
                        }
                    },
                    ("new_visitors", _) => match value.as_deref() {
                        None => true,
                        Some(v) => {
                            crate::security::matrix::parse_new_visitors_text(v)?;
                            true
                        }
                    },
                    ("anonymous", _) => matches!(value.as_deref(), None | Some("on" | "off")),
                    (other, _) => return Err(format!("`{other}` is not a setting")),
                };
                if !ok {
                    return Err(format!(
                        "`{key}` cannot be `{}`",
                        value.as_deref().unwrap_or("")
                    ));
                }
            }
            Change::Tag { actor, add, remove } => {
                if add.is_empty() && remove.is_empty() {
                    return Err("say which tags to `add` or `remove`".into());
                }
                if actor.trim().is_empty() || !actor.contains(':') {
                    return Err(format!("`{actor}` is not an actor's address"));
                }
                for tag in add.iter().chain(remove) {
                    crate::security::matrix::check_label(tag)?;
                }
            }
            Change::Rank { tag, above, below } => {
                if above.is_some() == below.is_some() {
                    return Err("a tag moves either `above` or `below` another".into());
                }
                if tag == "owner" {
                    return Err("the owner is above every tag and is not ranked".into());
                }
            }
            Change::Drop { tag } => crate::security::matrix::check_label(tag)?,
            Change::Cell {
                column, resource, ..
            } => {
                if let Target::Tag(tag) = column {
                    crate::security::matrix::check_label(tag)?;
                }
                if matches!(column, Target::Conversation(_)) {
                    return Err("a conversation holds only `cap`; cells go in a column".into());
                }
                if resource == "Access:set" && !matches!(column, Target::Owner) {
                    // D7.4: only the owner holds it; nothing to grant.
                    if let Change::Cell { cell: Some(c), .. } = change {
                        if c.runs() {
                            return Err("only the owner changes these rules (`Access:set`)".into());
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

/// What a held change or a request is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingKind {
    /// The owner's own change, held for Confirm.
    Change,
    /// Someone asked for more (`Access request`).
    Request,
    /// A hand edit of `ACCESS.toml` that widens someone's reach.
    HandEdit,
    /// ADR-143 D12: a hook a run wrote, not loaded until the owner
    /// confirms it. `text` is the hook's id.
    Hook,
}

/// One card waiting for the owner.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pending {
    pub id: String,
    pub kind: PendingKind,
    pub at: DateTime<Utc>,
    /// Who asked: the stamp's actor.
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    pub changes: Vec<Change>,
    /// The change in plain words.
    pub summary: String,
    pub risks: Vec<String>,
    /// Why it is held (marked context, a risk line, a request).
    pub why: String,
    /// For a hand edit: the edited text, applied on Confirm.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// ADR-144 D6: the owner's words behind the change, kept for the log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
}

/// One applied change, for Undo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Applied {
    pub id: String,
    pub at: DateTime<Utc>,
    pub by: String,
    pub summary: String,
    pub before: String,
    pub after: String,
    #[serde(default)]
    pub undone: bool,
    /// ADR-144 D6: the owner's words that led to it, when it came from
    /// words.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<String>,
    /// ADR-144 D6: `layer|resource` keys it set ([`Change::touched`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched: Vec<String>,
}

/// The local-state files for a peko whose sessions live in `sessions`.
#[must_use]
pub fn local_file(sessions: &Path, file: &str) -> PathBuf {
    sessions
        .parent()
        .map_or_else(|| sessions.join(file), |local| local.join(file))
}

/// One lock for every peko's `ACCESS.toml`, its last accepted copy and
/// its pending cards: `ACCESS.toml` and the copy change together, and
/// each change to the cards is a small read, edit and write. Not
/// re-entrant: what runs under it calls the `_locked` functions.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Pending cards, oldest first.
#[must_use]
pub fn pending(path: &Path) -> Vec<Pending> {
    let _guard = lock();
    pending_locked(path).unwrap_or_else(|e| {
        tracing::error!("{e}");
        Vec::new()
    })
}

fn pending_locked(path: &Path) -> Result<Vec<Pending>, String> {
    peko_fs_persistence::read_json_or_set_aside(path)
        .map_err(|e| format!("{} cannot be read: {e}", path.display()))
}

fn save_pending(path: &Path, items: &[Pending]) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(items).map_err(|e| e.to_string())?;
    peko_fs_persistence::atomic_write(path, &bytes).map_err(|e| e.to_string())
}

/// File `item`, unless the same actor already asked for the same changes.
/// Returns the id of the card that waits.
pub fn hold(path: &Path, item: Pending) -> Result<String, String> {
    let _guard = lock();
    hold_locked(path, item)
}

fn hold_locked(path: &Path, mut item: Pending) -> Result<String, String> {
    let mut items = pending_locked(path)?;
    if let Some(same) = items.iter().find(|p| {
        p.by == item.by
            && p.changes == item.changes
            && p.kind == item.kind
            // A hook's card has no changes; `text` says which hook.
            && (p.kind != PendingKind::Hook || p.text == item.text)
    }) {
        return Ok(same.id.clone());
    }
    if item.id.is_empty() {
        item.id = format!(
            "{REQUEST_ID_PREFIX}{}",
            &uuid::Uuid::new_v4().simple().to_string()[..16]
        );
    }
    let id = item.id.clone();
    items.push(item);
    save_pending(path, &items)?;
    Ok(id)
}

/// Take the card `id` out of the pending list.
pub fn take(path: &Path, id: &str) -> Result<Pending, String> {
    let _guard = lock();
    let mut items = pending_locked(path)?;
    let index = items
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| format!("no access request {id}"))?;
    let item = items.remove(index);
    save_pending(path, &items)?;
    Ok(item)
}

/// Write `after` to the workspace's `ACCESS.toml` and log the change.
/// Returns its log id.
pub fn write(
    workspace: &Path,
    log: &Path,
    by: &str,
    summary: &str,
    before: &str,
    after: &str,
) -> Result<String, String> {
    write_with(workspace, log, by, summary, before, after, None, &[])
}

/// [`write`], keeping the owner's words and what the changes touched
/// (ADR-144 D6).
#[allow(clippy::too_many_arguments)]
pub fn write_with(
    workspace: &Path,
    log: &Path,
    by: &str,
    summary: &str,
    before: &str,
    after: &str,
    words: Option<&str>,
    touched: &[String],
) -> Result<String, String> {
    let _guard = lock();
    if current_text(workspace) != before {
        return Err("ACCESS.toml changed meanwhile, so nothing was written; try again".into());
    }
    write_accepted_locked(workspace, Some(log.with_file_name(LAST_FILE)), after)?;
    let entry = Applied {
        id: format!("chg_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        at: Utc::now(),
        by: by.to_string(),
        summary: summary.to_string(),
        before: before.to_string(),
        after: after.to_string(),
        undone: false,
        words: words.map(str::to_string),
        touched: touched.to_vec(),
    };
    if let Some(dir) = log.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| e.to_string())?;
    writeln!(
        f,
        "{}",
        serde_json::to_string(&entry).map_err(|e| e.to_string())?
    )
    .map_err(|e| e.to_string())?;
    Ok(entry.id)
}

/// The applied changes, newest last.
#[must_use]
pub fn history(log: &Path) -> Vec<Applied> {
    let Ok(text) = std::fs::read_to_string(log) else {
        return Vec::new();
    };
    let mut out: Vec<Applied> = Vec::new();
    for line in text.lines() {
        if let Ok(entry) = serde_json::from_str::<Applied>(line) {
            match out.iter_mut().find(|e| e.id == entry.id) {
                Some(existing) => *existing = entry,
                None => out.push(entry),
            }
        }
    }
    out
}

/// Undo the change `id` (or the newest one): restore the text before it,
/// when the file is still what it left. Returns what was undone.
pub fn undo(workspace: &Path, log: &Path, id: Option<&str>) -> Result<String, String> {
    let _guard = lock();
    let entries = history(log);
    let entry = match id {
        Some(id) => entries.iter().find(|e| e.id == id),
        None => entries.iter().rev().find(|e| !e.undone),
    }
    .ok_or("no change to undo")?;
    if entry.undone {
        return Err(format!("{} is already undone", entry.id));
    }
    let file = workspace.join(ACCESS_FILE);
    let now = std::fs::read_to_string(&file).unwrap_or_default();
    if now != entry.after {
        return Err(format!(
            "ACCESS.toml has changed since {} ({}); undo the later changes first",
            entry.id, entry.summary
        ));
    }
    write_accepted_locked(
        workspace,
        Some(log.with_file_name(LAST_FILE)),
        &entry.before,
    )?;
    let mut done = entry.clone();
    done.undone = true;
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(log)
        .map_err(|e| e.to_string())?;
    writeln!(
        f,
        "{}",
        serde_json::to_string(&done).map_err(|e| e.to_string())?
    )
    .map_err(|e| e.to_string())?;
    Ok(entry.summary.clone())
}

/// The current text of the workspace's file, or the seeded one.
#[must_use]
pub fn current_text(workspace: &Path) -> String {
    std::fs::read_to_string(workspace.join(ACCESS_FILE))
        .unwrap_or_else(|_| super::access::seeded_text(workspace))
}

/// Whether `clearance` in `column` names the owner (for describing).
#[must_use]
pub fn is_owner_clearance(column: &Column) -> bool {
    column.clearance == Some(Clearance::Owner)
}

/// A conversation's cap as written (for describing).
#[must_use]
pub fn cap_text(cap: Cap) -> &'static str {
    match cap {
        Cap::Least => "least",
        Cap::Driver => "driver",
    }
}

/// What an owner's change from their own screen did (IPC `access_set`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetOutcome {
    /// The log id of the applied change, to undo it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<String>,
    pub summary: String,
    /// Risk lines; when not empty and the owner did not confirm, nothing
    /// was applied.
    pub risks: Vec<String>,
    pub needs_confirm: bool,
}

/// The owner's change from their own computer (IPC, the command line,
/// Peko Chat): applied at once, except that a change with a risk line
/// needs `confirm` (ADR-134 D11). There is no context to mark here.
pub fn owner_set(
    workspace: &Path,
    sessions: &Path,
    changes: &[Change],
    confirm: bool,
) -> Result<SetOutcome, String> {
    validate(changes)?;
    let access = Access::load(workspace);
    if let Some(error) = &access.error {
        return Err(format!("ACCESS.toml is not valid ({error}); fix it first"));
    }
    let before = current_text(workspace);
    let after = apply(&before, changes)?;
    let name = |t: &Target| t.describe();
    let summary = changes
        .iter()
        .map(|c| c.describe(&name))
        .collect::<Vec<_>>()
        .join("; ");
    let after_matrix = Access::parse(&after)?.matrix;
    let assessment = judge(&access.matrix, &after_matrix, changes, &name);
    if !assessment.risks.is_empty() && !confirm {
        return Ok(SetOutcome {
            applied: None,
            summary,
            risks: assessment.risks,
            needs_confirm: true,
        });
    }
    let touched: Vec<String> = changes.iter().flat_map(Change::touched).collect();
    let id = write_with(
        workspace,
        &local_file(sessions, LOG_FILE),
        "owner",
        &summary,
        &before,
        &after,
        None,
        &touched,
    )?;
    Ok(SetOutcome {
        applied: Some(id),
        summary,
        risks: assessment.risks,
        needs_confirm: false,
    })
}

/// `text` as a peko under a new owner keeps it (ADR-134 D16): `[mine]`,
/// `[members]`, conversation caps, `clearance`, and every cell that gives a
/// non-owner column a power from the risk table are removed. Returns the
/// new text and what was reset, as lines for the import summary.
pub fn reset_for_new_owner(text: &str) -> Result<(String, Vec<String>), String> {
    use toml_edit::{DocumentMut, Item};
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    let mut reset = Vec::new();
    for kind in ["mine", "members", "conversation"] {
        if doc.remove(kind).is_some() {
            reset.push(format!("[{kind}]"));
        }
    }
    let mut strip = |table: &mut toml_edit::Table, name: &str| {
        if table.remove("clearance").is_some() {
            reset.push(format!("{name}: clearance"));
        }
        if let Some(cells) = table.get_mut("cells").and_then(Item::as_table_mut) {
            let risky: Vec<String> = cells
                .iter()
                .filter(|(key, item)| {
                    risk_of(key).is_some()
                        && item
                            .as_str()
                            .or_else(|| item.get("cell").and_then(Item::as_str))
                            .and_then(|c| Cell::parse(c).ok())
                            .is_some_and(Cell::runs)
                })
                .map(|(key, _)| key.to_string())
                .collect();
            for key in risky {
                cells.remove(&key);
                reset.push(format!("{name}: `{key}`"));
            }
        }
    };
    if let Some(visitors) = doc.get_mut("visitors").and_then(Item::as_table_mut) {
        strip(visitors, "[visitors]");
    }
    for kind in ["actor", "contact"] {
        if let Some(columns) = doc.get_mut(kind).and_then(Item::as_table_mut) {
            for (address, column) in columns.iter_mut() {
                if let Some(column) = column.as_table_mut() {
                    strip(column, &format!("[{kind}.\"{address}\"]"));
                }
            }
        }
    }
    // ADR-144 D10: labels are kept, without a clearance or an old-floor
    // power, and each is named for the new owner.
    let mut labels = Vec::new();
    if let Some(tags) = doc.get_mut("tag").and_then(Item::as_table_mut) {
        for (name, column) in tags.iter_mut() {
            labels.push(name.to_string());
            if let Some(column) = column.as_table_mut() {
                strip(column, &format!("[tag.{name}]"));
            }
        }
    }
    if !labels.is_empty() {
        reset.push(format!(
            "kept tags (check who carries them): {}",
            labels.join(", ")
        ));
    }
    let updated = doc.to_string();
    Access::parse(&updated).map_err(|e| format!("the reset file would not be valid: {e}"))?;
    Ok((updated, reset))
}

/// The last `ACCESS.toml` the runtime accepted, beside the sessions.
pub const LAST_FILE: &str = "access_last.toml";

fn local_dirs() -> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>> {
    static DIRS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, PathBuf>>,
    > = std::sync::OnceLock::new();
    DIRS.get_or_init(Default::default)
}

/// Remember where `workspace`'s peko keeps its local state, so a hand
/// edit of its `ACCESS.toml` can be held (D11).
pub fn register(workspace: &Path, sessions: &Path) {
    local_dirs()
        .lock()
        .expect("access dirs")
        .insert(workspace.to_path_buf(), sessions.to_path_buf());
}

fn sessions_for(workspace: &Path) -> Option<PathBuf> {
    local_dirs()
        .lock()
        .expect("access dirs")
        .get(workspace)
        .cloned()
}

/// The text the runtime enforces for `workspace`, given what is on disk
/// (ADR-134 D6 step 6, D11): the file when the runtime wrote it, or when
/// it only narrows someone's reach; otherwise the last copy the runtime
/// accepted, with a card for the owner (a widening edit, or a file that
/// does not parse). Without a registered peko, the file.
#[must_use]
pub fn guarded_text(workspace: &Path, on_disk: String) -> String {
    let Some(sessions) = sessions_for(workspace) else {
        return on_disk;
    };
    let last_path = local_file(&sessions, LAST_FILE);
    if std::fs::read_to_string(&last_path).is_ok_and(|last| last == on_disk) {
        return on_disk;
    }
    // They differ: a hand edit, or the runtime changing both just now.
    // With the lock held no change is under way, so what is read now
    // tells the two apart.
    let _guard = lock();
    let on_disk = std::fs::read_to_string(workspace.join(ACCESS_FILE)).unwrap_or(on_disk);
    let Ok(last) = std::fs::read_to_string(&last_path) else {
        // First sight: what is there now is what the owner had.
        if Access::parse(&on_disk).is_ok() {
            keep_last(&last_path, &on_disk);
        }
        return on_disk;
    };
    if last == on_disk {
        return on_disk;
    }
    let held = |summary: String, risks: Vec<String>| {
        let filed = hold_locked(
            &local_file(&sessions, PENDING_FILE),
            Pending {
                id: format!("{REQUEST_ID_PREFIX}{}", short_hash(&on_disk)),
                kind: PendingKind::HandEdit,
                at: Utc::now(),
                by: "ACCESS.toml".into(),
                by_name: None,
                conversation: None,
                changes: Vec::new(),
                summary,
                risks,
                why: "the file was edited outside Peko".into(),
                text: Some(last.clone()),
                words: None,
            },
        );
        if let Err(e) = filed {
            tracing::error!("an edit of ACCESS.toml waits for the owner without a card: {e}");
        }
    };
    let Ok(new) = Access::parse(&on_disk) else {
        let error = Access::parse(&on_disk).err().unwrap_or_default();
        held(
            format!("ACCESS.toml has an error ({error}); the last good copy stays in force until it is fixed"),
            Vec::new(),
        );
        return last;
    };
    let Ok(old) = Access::parse(&last) else {
        keep_last(&last_path, &on_disk);
        return on_disk;
    };
    let widened = widenings(&old.matrix, &new.matrix);
    if widened.is_empty() {
        keep_last(&last_path, &on_disk);
        return on_disk;
    }
    let risks = widened
        .iter()
        .filter(|w| w.contains("clearance") || w.contains("uncapped"))
        .map(|w| format!("Anyone who can steer {w}."))
        .collect();
    held(format!("A hand edit widens: {}", widened.join("; ")), risks);
    last
}

/// Write `text` to `workspace`'s file as the runtime's own change (the
/// owner's *Always*, a sharing screen, the seed, an edit they refused):
/// it is the accepted copy too.
pub fn write_accepted(workspace: &Path, text: &str) -> Result<(), String> {
    let last = sessions_for(workspace).map(|sessions| local_file(&sessions, LAST_FILE));
    let _guard = lock();
    write_accepted_locked(workspace, last, text)
}

fn write_accepted_locked(
    workspace: &Path,
    last: Option<PathBuf>,
    text: &str,
) -> Result<(), String> {
    peko_fs_persistence::atomic_write(&workspace.join(ACCESS_FILE), text.as_bytes())
        .map_err(|e| e.to_string())?;
    if let Some(last) = last {
        keep_last(&last, text);
    }
    Ok(())
}

/// Keep `text` as the last accepted copy. When it cannot be kept, the
/// change reads as one made outside Peko and the owner is asked about it.
fn keep_last(last: &Path, text: &str) {
    if let Err(e) = peko_fs_persistence::atomic_write(last, text.as_bytes()) {
        tracing::warn!(path = %last.display(), "the accepted access matrix was not kept: {e}");
        return;
    }
    // The file is accepted, so no edit of it waits any more.
    let cards = last.with_file_name(PENDING_FILE);
    if let Ok(mut items) = pending_locked(&cards) {
        let filed = items.len();
        items.retain(|p| p.kind != PendingKind::HandEdit);
        if items.len() < filed {
            if let Err(e) = save_pending(&cards, &items) {
                tracing::warn!("the card of an old ACCESS.toml edit was not removed: {e}");
            }
        }
    }
}

/// Undo a hand edit the owner refused: put back the copy in force now,
/// which may be newer than the one on the card. An edit since then that
/// gives no one more stays.
pub fn refuse_hand_edit(sessions: &Path, workspace: &Path) -> Result<(), String> {
    let _guard = lock();
    let last = std::fs::read_to_string(local_file(sessions, LAST_FILE))
        .map_err(|e| format!("the accepted ACCESS.toml cannot be read: {e}"))?;
    let file = workspace.join(ACCESS_FILE);
    let narrower = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| Access::parse(&text).ok())
        .zip(Access::parse(&last).ok())
        .is_some_and(|(new, old)| widenings(&old.matrix, &new.matrix).is_empty());
    if narrower {
        return Ok(());
    }
    peko_fs_persistence::atomic_write(&file, last.as_bytes()).map_err(|e| e.to_string())
}

/// Accept the file as it is now (the owner confirmed a hand edit).
pub fn accept_hand_edit(sessions: &Path, workspace: &Path) {
    let _guard = lock();
    if let Ok(text) = std::fs::read_to_string(workspace.join(ACCESS_FILE)) {
        keep_last(&local_file(sessions, LAST_FILE), &text);
    }
}

fn short_hash(text: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(text.as_bytes());
    digest.iter().take(8).fold(String::new(), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// Where `after` gives someone other than the owner more than `before`.
#[must_use]
pub fn widenings(before: &Matrix, after: &Matrix) -> Vec<String> {
    let mut out = Vec::new();
    let mut columns: Vec<(String, Option<&Column>, &Column)> =
        vec![("visitors".into(), Some(&before.visitors), &after.visitors)];
    for (a, c) in &after.actors {
        columns.push((
            a.clone(),
            before.actors.iter().find(|(x, _)| x == a).map(|(_, c)| c),
            c,
        ));
    }
    for (g, c) in &after.members {
        columns.push((
            format!("members of {g}"),
            before.members.iter().find(|(x, _)| x == g).map(|(_, c)| c),
            c,
        ));
    }
    if let Some(c) = &after.mine {
        columns.push(("your other pekos".into(), before.mine.as_ref(), c));
    }
    for (name, was, now) in columns {
        if now.clearance == Some(Clearance::Owner)
            && was.is_none_or(|w| w.clearance != Some(Clearance::Owner))
        {
            out.push(format!("{name} (owner clearance)"));
        }
        // ADR-146 D2: a website listed by a file edit opens the peko to
        // the internet, as one listed in words does.
        for origin in &now.origins {
            if was.is_none_or(|w| !w.origins.contains(origin)) {
                out.push(format!(
                    "{name}: anyone who opens {origin} can talk to this peko"
                ));
            }
        }
        // Whoever holds a new identity key can say any visitor is any of
        // the business's customers.
        for key in &now.identity_keys {
            if was.is_none_or(|w| !w.identity_keys.contains(key)) {
                out.push(format!(
                    "{name}: whoever holds identity key {}… can name any visitor as any customer",
                    key.chars().take(8).collect::<String>()
                ));
            }
        }
        if now.unlisted == Some(Cell::Ask) && was.is_none_or(|w| w.unlisted != Some(Cell::Ask)) {
            out.push(format!("{name}: requests reach you"));
        }
        for (key, rule) in now.ordered() {
            let old = was.and_then(|w| w.cells.get(key)).map(|r| r.cell);
            if old.is_none_or(|o| rule.cell > o) && rule.cell != Cell::Deny {
                out.push(format!("{name}: `{key}` {}", rule.cell.as_str()));
            }
        }
    }
    for (channel, cap) in &after.conversations {
        if *cap == Cap::Driver && before.cap(channel) != Cap::Driver {
            out.push(format!("{channel} (uncapped)"));
        }
    }
    for (key, _) in before.owner.ordered() {
        if !after.owner.cells.contains_key(key) {
            out.push(format!("you: `{key}` back on"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(t: &Target) -> String {
        t.describe()
    }

    #[test]
    fn changes_apply_and_a_v1_file_becomes_v2() {
        let v1 = "# mine\n[visitors]\ntools = [\"Read\"]\n";
        let changes = vec![
            Change::Cell {
                column: Target::Actor("user:hub:ana".into()),
                resource: "Workflow:triage".into(),
                cell: Some(Cell::Allow),
                until: None,
            },
            Change::Setting {
                column: Target::Conversation("group:fixers".into()),
                key: "cap".into(),
                value: Some("driver".into()),
            },
        ];
        let text = apply(v1, &changes).unwrap();
        assert!(text.starts_with("version = 2"), "{text}");
        assert!(text.contains("# mine"), "comments stay: {text}");
        let access = Access::parse(&text).unwrap();
        assert_eq!(access.matrix.cap("group:fixers"), Cap::Driver);
        assert!(access.contacts[0].1.parts.contains_key("Workflow:triage"));
        // Back to the default.
        let text = apply(
            &text,
            &[Change::Cell {
                column: Target::Actor("user:hub:ana".into()),
                resource: "Workflow:triage".into(),
                cell: None,
                until: None,
            }],
        )
        .unwrap();
        assert!(!text.contains("Workflow:triage"), "{text}");
    }

    #[test]
    fn a_listed_resource_moves_into_cells() {
        let text = apply(
            "version = 2\n[visitors]\ntools = [\"Read\", \"Fetch\"]\n",
            &[Change::Cell {
                column: Target::Visitors,
                resource: "Fetch".into(),
                cell: Some(Cell::Deny),
                until: None,
            }],
        )
        .unwrap();
        let access = Access::parse(&text).unwrap();
        assert!(!access.visitors.allows_tool("Fetch"), "{text}");
        assert!(access.visitors.allows_tool("Read"));
    }

    #[test]
    fn owner_clearance_and_uncapping_carry_risk_lines() {
        let before = Matrix::default();
        let clear = [Change::Setting {
            column: Target::Actor("principal:hub:lead".into()),
            key: "clearance".into(),
            value: Some("owner".into()),
        }];
        let a = assess(&before, &clear, &name);
        assert!(
            a.widening && a.risks[0].contains("change these rules"),
            "{a:?}"
        );
        let narrow = [Change::Cell {
            column: Target::Visitors,
            resource: "Fetch".into(),
            cell: Some(Cell::Deny),
            until: None,
        }];
        assert_eq!(assess(&before, &narrow, &name), Assessment::default());
        let self_deny = [Change::Cell {
            column: Target::Owner,
            resource: "Computer".into(),
            cell: Some(Cell::Deny),
            until: None,
        }];
        assert!(!assess(&before, &self_deny, &name).widening);
        let workflow = [Change::Cell {
            column: Target::Actor("user:hub:ana".into()),
            resource: "Workflow:triage".into(),
            cell: Some(Cell::Allow),
            until: None,
        }];
        let a = assess(&before, &workflow, &name);
        assert!(a.widening && a.risks.is_empty(), "{a:?}");
    }

    #[test]
    fn bad_changes_are_refused() {
        for bad in [
            Change::Setting {
                column: Target::Visitors,
                key: "cap".into(),
                value: Some("driver".into()),
            },
            Change::Setting {
                column: Target::Owner,
                key: "clearance".into(),
                value: Some("owner".into()),
            },
            Change::Setting {
                column: Target::Visitors,
                key: "clearance".into(),
                value: Some("god".into()),
            },
            Change::Cell {
                column: Target::Actor("a:b".into()),
                resource: "Access:set".into(),
                cell: Some(Cell::Allow),
                until: None,
            },
        ] {
            assert!(validate(std::slice::from_ref(&bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_widening_hand_edit_waits_and_a_narrowing_one_applies() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let sessions = dir.path().join("local").join("sessions");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        register(&ws, &sessions);
        let first = "[visitors]\ntools = [\"Read\", \"Fetch\"]\n".to_string();
        assert_eq!(
            guarded_text(&ws, first.clone()),
            first,
            "first sight is accepted"
        );
        let narrower = "[visitors]\ntools = [\"Read\"]\n".to_string();
        assert_eq!(guarded_text(&ws, narrower.clone()), narrower);
        let wider = "version = 2\n[actor.\"principal:hub:x\"]\nclearance = \"owner\"\n".to_string();
        assert_eq!(
            guarded_text(&ws, wider.clone()),
            narrower,
            "the last copy stays in force"
        );
        let cards = pending(&local_file(&sessions, PENDING_FILE));
        assert_eq!(cards.len(), 1);
        assert!(
            cards[0].summary.contains("owner clearance"),
            "{:?}",
            cards[0]
        );
        assert_eq!(
            guarded_text(&ws, "not = [toml".into()),
            narrower,
            "a broken file keeps the last good"
        );
        std::fs::write(ws.join(ACCESS_FILE), &wider).unwrap();
        accept_hand_edit(&sessions, &ws);
        assert_eq!(guarded_text(&ws, wider.clone()), wider);
    }

    #[test]
    fn a_new_owner_gets_no_inherited_clearances() {
        let text = "version = 2\n[visitors]\ntools = [\"Read\"]\n[visitors.cells]\n\"post:group:x\" = \"allow\"\n\"Fetch\" = \"allow\"\n[actor.\"principal:hub:lead\"]\nclearance = \"owner\"\n[mine]\nclearance = \"owner\"\n[conversation.\"group:x\"]\ncap = \"driver\"\n";
        let (out, reset) = reset_for_new_owner(text).unwrap();
        let access = Access::parse(&out).unwrap();
        assert!(access.matrix.mine.is_none() && access.matrix.conversations.is_empty());
        assert!(!access
            .matrix
            .has_owner_clearance("principal:hub:lead", false, &|a, b| a == b));
        assert!(access.visitors.allows_tool("Fetch"), "plain cells stay");
        assert!(!access.visitors.parts.contains_key("post:group:x"));
        assert!(reset.len() >= 4, "{reset:?}");
    }

    #[test]
    fn held_cards_dedupe_and_changes_undo() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PENDING_FILE);
        let card = Pending {
            id: String::new(),
            kind: PendingKind::Request,
            at: Utc::now(),
            by: "user:hub:ana".into(),
            by_name: None,
            conversation: None,
            changes: vec![],
            summary: "s".into(),
            risks: vec![],
            why: "w".into(),
            text: None,
            words: None,
        };
        let a = hold(&path, card.clone()).unwrap();
        assert_eq!(hold(&path, card).unwrap(), a);
        assert_eq!(pending(&path).len(), 1);
        take(&path, &a).unwrap();
        assert!(pending(&path).is_empty());

        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(ws.join(ACCESS_FILE), "[visitors]\n").unwrap();
        let log = dir.path().join(LOG_FILE);
        let after = "version = 2\n[visitors]\ntools = [\"Read\"]\n";
        write(
            &ws,
            &log,
            "owner",
            "Read for visitors",
            "[visitors]\n",
            after,
        )
        .unwrap();
        assert_eq!(undo(&ws, &log, None).unwrap(), "Read for visitors");
        assert_eq!(
            std::fs::read_to_string(ws.join(ACCESS_FILE)).unwrap(),
            "[visitors]\n"
        );
        assert!(undo(&ws, &log, None).is_err(), "nothing left to undo");
    }

    fn parsed(text: &str) -> Matrix {
        Access::parse(text).unwrap().matrix
    }

    /// ADR-144 D5: tags, rank and drop rewrite the file as version 3 and
    /// keep it valid; a new tag is made just above group members.
    #[test]
    fn tags_are_given_moved_and_dropped() {
        let start = "version = 2\n# keep me\n[visitors.cells]\nFetch = \"allow\"\n";
        let tagged = apply(
            start,
            &[
                Change::Cell {
                    column: Target::Tag("probation".into()),
                    resource: "Fetch".into(),
                    cell: Some(Cell::Deny),
                    until: None,
                },
                Change::Tag {
                    actor: "user:hub:ana".into(),
                    add: vec!["customer".into(), "probation".into()],
                    remove: vec![],
                },
            ],
        )
        .unwrap();
        assert!(tagged.contains("# keep me") && tagged.contains("version = 3"));
        let m = parsed(&tagged);
        assert_eq!(
            m.ranked(),
            vec!["probation", "customer", "member", "mine", "visitor"]
        );
        assert_eq!(m.holders("customer"), vec!["user:hub:ana".to_string()]);
        let moved = apply(
            &tagged,
            &[Change::Rank {
                tag: "probation".into(),
                above: None,
                below: Some("visitor".into()),
            }],
        )
        .unwrap();
        assert_eq!(
            parsed(&moved).ranked(),
            vec!["customer", "member", "mine", "visitor", "probation"]
        );
        let dropped = apply(
            &moved,
            &[Change::Drop {
                tag: "probation".into(),
            }],
        )
        .unwrap();
        let m = parsed(&dropped);
        assert!(m.label("probation").is_none());
        assert_eq!(
            m.actor_column("user:hub:ana", &|a, b| a == b).unwrap().tags,
            vec!["customer".to_string()]
        );
        assert!(!m.rank.iter().any(|t| t == "probation"));
        for bad in [
            Change::Tag {
                actor: "user:hub:ana".into(),
                add: vec!["owner".into()],
                remove: vec![],
            },
            Change::Rank {
                tag: "owner".into(),
                above: Some("visitor".into()),
                below: None,
            },
            Change::Rank {
                tag: "a".into(),
                above: None,
                below: None,
            },
        ] {
            assert!(validate(&[bad]).is_err());
        }
    }

    /// ADR-144 D5: a tag change is judged by what it does to the people
    /// who carry it: taking `probation` away gives Ana her Fetch back.
    #[test]
    fn tag_changes_are_judged_by_what_they_do_to_people() {
        let text = r#"version = 3
[tag.probation.cells]
"Fetch" = "deny"
[tag.team]
[visitors.cells]
"Fetch" = "allow"
[actor."user:hub:ana"]
tags = ["probation"]
[actor."user:hub:bo"]
tags = ["team"]
[actor."user:hub:cy"]
tags = ["team"]
"#;
        let before = parsed(text);
        let untag = [Change::Tag {
            actor: "user:hub:ana".into(),
            add: vec![],
            remove: vec!["probation".into()],
        }];
        let after = parsed(&apply(text, &untag).unwrap());
        let a = judge(&before, &after, &untag, &name);
        assert!(a.widening && a.risks.is_empty(), "{a:?}");
        let tag_more = [Change::Tag {
            actor: "user:hub:bo".into(),
            add: vec!["probation".into()],
            remove: vec![],
        }];
        let after = parsed(&apply(text, &tag_more).unwrap());
        assert!(!judge(&before, &after, &tag_more, &name).widening);
        // Owner clearance on a tag two people carry: one card, naming
        // both and the count.
        let clear = [Change::Setting {
            column: Target::Tag("team".into()),
            key: "clearance".into(),
            value: Some("owner".into()),
        }];
        let after = parsed(&apply(text, &clear).unwrap());
        let a = judge(&before, &after, &clear, &name);
        assert!(a.widening, "{a:?}");
        assert!(
            a.risks.iter().any(|r| r.contains("tagged `team` (2 now)")),
            "{a:?}"
        );
        assert!(a.risks.iter().any(|r| r.contains("user:hub:bo")), "{a:?}");
    }

    /// ADR-146 D2: listing a website opens the peko to strangers, so it
    /// is a risk the owner confirms; taking one away is not.
    #[test]
    fn listing_a_website_is_a_risk_and_is_kept_as_a_list() {
        let set = |value: &str| {
            vec![Change::Setting {
                column: Target::Visitors,
                key: "origins".into(),
                value: Some(value.into()),
            }]
        };
        let both = set("https://Bakery.example/, https://www.bakery.example");
        validate(&both).unwrap();
        let a = assess(&Matrix::default(), &both, &name);
        assert!(a.widening, "{a:?}");
        assert!(a.risks[0].contains("https://bakery.example"), "{a:?}");
        assert!(a.risks[0].contains("your money"), "{a:?}");

        let text = apply("", &both).unwrap();
        let access = Access::parse(&text).unwrap();
        assert_eq!(
            access.matrix.visitors.origins,
            ["https://bakery.example", "https://www.bakery.example"]
        );

        // Keeping one of the two widens nothing.
        let fewer = set("https://bakery.example");
        let a = assess(&access.matrix, &fewer, &name);
        assert_eq!(a, Assessment::default());
        let text = apply(&text, &fewer).unwrap();
        let access = Access::parse(&text).unwrap();
        assert_eq!(access.matrix.visitors.origins, ["https://bakery.example"]);

        // A file edit that adds a website is seen as widening too.
        let hand = "version = 2\n[visitors]\norigins = [\"https://bakery.example\", \"https://other.example\"]\n";
        let after = Access::parse(hand).unwrap();
        let widened = widenings(&access.matrix, &after.matrix);
        assert_eq!(widened.len(), 1, "{widened:?}");
        assert!(widened[0].contains("https://other.example"));

        // So is one that adds an identity key; keeping it widens nothing.
        let key = crate::principal::web_visitors::tests::public(
            &ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]),
        );
        let keyed = format!("{hand}identity_key = \"{key}\"\n");
        let keyed = Access::parse(&keyed).unwrap();
        let widened = widenings(&after.matrix, &keyed.matrix);
        assert_eq!(widened.len(), 1, "{widened:?}");
        assert!(widened[0].contains("identity key"), "{widened:?}");
        assert!(widenings(&keyed.matrix, &keyed.matrix).is_empty());
        // Not something a turn sets.
        assert!(validate(&[Change::Setting {
            column: Target::Visitors,
            key: "identity_key".into(),
            value: Some(key),
        }])
        .is_err());
    }

    #[test]
    fn website_settings_are_checked_and_live_only_on_visitors() {
        let on = |column: Target, key: &str, value: &str| {
            validate(&[Change::Setting {
                column,
                key: key.into(),
                value: Some(value.into()),
            }])
        };
        assert!(on(Target::Visitors, "origins", "http://bakery.example").is_err());
        assert!(on(Target::Visitors, "origins", "bakery.example").is_err());
        assert!(on(Target::Visitors, "origins", "https://bakery.example/menu").is_err());
        assert!(on(Target::Visitors, "origins", "http://localhost:8080").is_ok());
        assert!(on(Target::Visitors, "budget_all", "5/day").is_ok());
        assert!(on(Target::Visitors, "budget_all", "lots").is_err());
        assert!(on(Target::Visitors, "new_visitors", "300/day").is_ok());
        assert!(on(Target::Visitors, "new_visitors", "0").is_err());
        assert!(on(Target::Visitors, "anonymous", "off").is_ok());
        assert!(on(Target::Visitors, "anonymous", "maybe").is_err());
        let actor = Target::Actor("user:hub:bo".into());
        assert!(on(actor.clone(), "anonymous", "off").is_err());
        assert!(on(actor, "origins", "https://bakery.example").is_err());

        let text = apply(
            "",
            &[
                Change::Setting {
                    column: Target::Visitors,
                    key: "budget_all".into(),
                    value: Some("3/day".into()),
                },
                Change::Setting {
                    column: Target::Visitors,
                    key: "new_visitors".into(),
                    value: Some("50".into()),
                },
                Change::Setting {
                    column: Target::Visitors,
                    key: "greeting".into(),
                    value: Some("Hi!".into()),
                },
                Change::Setting {
                    column: Target::Visitors,
                    key: "anonymous".into(),
                    value: Some("off".into()),
                },
            ],
        )
        .unwrap();
        assert!(text.contains("anonymous = false"), "{text}");
        let visitors = Access::parse(&text).unwrap().matrix.visitors;
        assert_eq!(visitors.anonymous, Some(false));
        assert_eq!(visitors.budget_all.unwrap().to_string(), "3.00/day");
        assert_eq!(visitors.new_visitors, Some(50));
        assert_eq!(visitors.greeting.as_deref(), Some("Hi!"));
    }

    fn waiting_card(by: &str) -> Pending {
        Pending {
            id: String::new(),
            kind: PendingKind::Request,
            at: Utc::now(),
            by: by.into(),
            by_name: None,
            conversation: None,
            changes: vec![],
            summary: "s".into(),
            risks: vec![],
            why: "w".into(),
            text: None,
            words: None,
        }
    }

    #[test]
    fn a_broken_file_of_cards_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PENDING_FILE);
        crate::security::assert_a_broken_file_is_kept(&path, || {
            let _ = hold(&path, waiting_card("user:hub:ana"));
        });
    }

    #[test]
    fn cards_filed_at_the_same_time_all_wait() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PENDING_FILE);
        std::thread::scope(|s| {
            for n in 0..8 {
                let path = &path;
                s.spawn(move || hold(path, waiting_card(&format!("user:hub:{n}"))).unwrap());
            }
        });
        assert_eq!(pending(&path).len(), 8);
    }

    /// `ACCESS.toml` and its accepted copy are two files. A turn that
    /// reads while the runtime changes them takes the change for the
    /// runtime's own, and a real hand edit still files a card.
    // On Windows a rename onto a file a reader holds open can be refused.
    #[cfg(unix)]
    #[test]
    fn the_runtimes_own_change_is_never_taken_for_a_hand_edit() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let sessions = dir.path().join("local").join("sessions");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        register(&ws, &sessions);
        let narrow = "[visitors]\ntools = [\"Read\"]\n";
        let wide = "[visitors]\ntools = [\"Read\", \"Fetch\"]\n";
        write_accepted(&ws, narrow).unwrap();
        let log = local_file(&sessions, LOG_FILE);
        let cards = local_file(&sessions, PENDING_FILE);
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            for _ in 0..4 {
                s.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        let _ = Access::load(&ws);
                    }
                });
            }
            for _ in 0..20 {
                write(&ws, &log, "owner", "wider", narrow, wide).unwrap();
                undo(&ws, &log, None).unwrap();
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert!(pending(&cards).is_empty(), "{:?}", pending(&cards));

        std::fs::write(ws.join(ACCESS_FILE), wide).unwrap();
        let _ = Access::load(&ws);
        assert_eq!(pending(&cards).len(), 1);
    }

    #[test]
    fn a_change_from_an_old_text_does_not_erase_a_later_one() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let sessions = dir.path().join("local/sessions");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        register(&ws, &sessions);
        let log = local_file(&sessions, LOG_FILE);
        let bob = |tools: &str| {
            format!(
                "[visitors]\ntools = [\"Read\"]\n[contact.\"user:hub:bob\"]\ntools = [{tools}]\n"
            )
        };
        write_accepted(&ws, &bob("\"Fetch\"")).unwrap();
        let before = current_text(&ws);
        // Meanwhile Bob loses Fetch.
        write(&ws, &log, "owner", "bob", &before, &bob("")).unwrap();
        // The other change, worked out from `before`.
        let after = before.replace("[\"Read\"]", "[\"Read\", \"Glob\"]");
        assert!(write(&ws, &log, "owner", "visitors", &before, &after).is_err());
        assert!(!current_text(&ws).contains("Fetch"));
    }
}
