//! Changing the access matrix (ADR-134 D10, D11).
//!
//! A change names a column and either a cell or a setting. The runtime
//! applies it to `ACCESS.toml` (keeping the file's comments), records the
//! text before and after so the owner can undo it, and judges it first:
//! a change that widens someone else's column after the turn read others'
//! words, or one that carries a risk line, is held as a card for the
//! owner instead of applied. Pending changes and requests sit in the
//! peko's local state, never in the workspace.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

use chrono::{DateTime, Utc};
use peko_channel::ChannelPort;
use serde::{Deserialize, Serialize};

use super::access::{Access, ACCESS_FILE};
use super::access_compare::risk_of;
pub use super::access_compare::{judge, widenings, Assessment};
pub(super) use super::access_give::{cannot_keep, keep};
pub use super::access_give::{give, own_column};
use super::matrix::{Cap, Cell, CellRule, Clearance, Column, Matrix};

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

/// `changes` with each actor by the address their own column has.
#[must_use]
pub fn by_own_address(
    matrix: &Matrix,
    mut changes: Vec<Change>,
    same_actor: &dyn Fn(&str, &str) -> bool,
) -> Vec<Change> {
    for change in &mut changes {
        if let Change::Tag { actor, .. }
        | Change::Cell {
            column: Target::Actor(actor),
            ..
        }
        | Change::Setting {
            column: Target::Actor(actor),
            ..
        } = change
        {
            *actor = own_column(matrix, actor, same_actor);
        }
    }
    changes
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
                let row = super::access::row_of(resource);
                // A plain list entry for the same row moves into the cells
                // table, and the row keeps one spelling there.
                for (list, prefix) in [
                    ("tools", ""),
                    ("mcp", "mcp:"),
                    ("read", "read:"),
                    ("write", "write:"),
                ] {
                    if let Some(array) = table.get_mut(list).and_then(Item::as_array_mut) {
                        array.retain(|v| {
                            v.as_str().is_none_or(|s| {
                                super::access::row_of(&format!("{prefix}{s}")) != row
                            })
                        });
                    }
                }
                if cell.is_none() && !table.contains_key("cells") {
                    continue;
                }
                if !table.contains_key("cells") {
                    table.insert("cells", Item::Table(Table::new()));
                }
                let cells = table["cells"]
                    .as_table_mut()
                    .ok_or("`cells` in ACCESS.toml is not a table")?;
                cells.retain(|key, _| key == row || super::access::row_of(key) != row);
                match cell {
                    None => {
                        cells.remove(&row);
                    }
                    Some(cell) => {
                        let rule = CellRule {
                            until: *until,
                            ..CellRule::plain(*cell)
                        };
                        cells.insert(&row, cell_item(&rule));
                    }
                }
            }
            Change::Setting { key, value, .. } => match value {
                _ if matches!(key.as_str(), "unlisted" | "unclear") => {
                    split_ask_owner(table);
                    match value {
                        Some(value) => table.insert(key, toml_edit::value(value.as_str())),
                        None => table.remove(key),
                    };
                }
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

/// Version 1's `ask_owner` says `unlisted` and `unclear` at once: written
/// as the two, so that one can change.
fn split_ask_owner(table: &mut toml_edit::Table) {
    let comment = table.key("ask_owner").map(|key| key.leaf_decor().clone());
    let Some(ask) = table.remove("ask_owner").and_then(|item| item.as_bool()) else {
        return;
    };
    let cell = if ask { Cell::Ask } else { Cell::Deny };
    for setting in ["unlisted", "unclear"] {
        if !table.contains_key(setting) {
            table.insert(setting, toml_edit::value(cell.as_str()));
        }
    }
    if let (Some(mut key), Some(comment)) = (table.key_mut("unclear"), comment) {
        *key.leaf_decor_mut() = comment;
    }
}

/// A cell as the file keeps it.
pub(super) fn cell_item(rule: &CellRule) -> toml_edit::Item {
    if rule.until.is_none() && rule.in_.is_empty() {
        return toml_edit::value(rule.cell.as_str());
    }
    let mut inline = toml_edit::InlineTable::new();
    inline.insert("cell", rule.cell.as_str().into());
    if let Some(until) = rule.until {
        inline.insert("until", until.to_rfc3339().into());
    }
    if !rule.in_.is_empty() {
        let places: toml_edit::Array = rule.in_.iter().map(String::as_str).collect();
        inline.insert("in", places.into());
    }
    toml_edit::Item::Value(toml_edit::Value::InlineTable(inline))
}

/// What a cell in the file says.
pub(super) fn cell_in(item: &toml_edit::Item) -> Option<Cell> {
    let text = item
        .as_str()
        .or_else(|| item.get("cell").and_then(toml_edit::Item::as_str))?;
    Cell::parse(text).ok()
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
pub(super) fn actor_table<'a>(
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

/// `changes` in a sentence, with what else they open.
#[must_use]
pub fn summary(
    changes: &[Change],
    judged: &Assessment,
    name: &dyn Fn(&Target) -> String,
) -> String {
    let said: Vec<String> = changes.iter().map(|c| c.describe(name)).collect();
    let mut out = said.join("; ");
    if !judged.also.is_empty() {
        let rows: Vec<String> = judged.also.iter().map(|row| format!("`{row}`")).collect();
        out.push_str(&format!(
            " (this also opens {}, which another row kept back)",
            rows.join(", ")
        ));
    }
    out
}

/// The column `target` names in `m`, if the file has it.
pub(crate) fn column_of<'a>(m: &'a Matrix, target: &Target) -> Option<&'a Column> {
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
    /// Taking back a change that kept something from someone. `text` is the
    /// change's id.
    Undo,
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
static LOCK: Mutex<()> = Mutex::new(());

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

/// File `item`, unless the same actor already asked for the same changes
/// and they still do what that card says. Returns the id of the card that
/// waits.
pub fn hold(path: &Path, item: Pending) -> Result<String, String> {
    let _guard = lock();
    hold_locked(path, item)
}

fn hold_locked(path: &Path, mut item: Pending) -> Result<String, String> {
    let mut items = pending_locked(path)?;
    // The file as it is now takes the place of the edit a card shows.
    if item.kind == PendingKind::HandEdit {
        items.retain(|p| p.kind != PendingKind::HandEdit);
    }
    if let Some(at) = items.iter().position(|p| {
        p.by == item.by
            && p.changes == item.changes
            && p.kind == item.kind
            // These cards have no changes; `text` says which hook or undo.
            && (!matches!(p.kind, PendingKind::Hook | PendingKind::Undo) || p.text == item.text)
    }) {
        let same = &items[at];
        if same.risks == item.risks && same.summary == item.summary {
            return Ok(same.id.clone());
        }
        // A yes to what the old one said would not be a yes to this.
        items.remove(at);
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
    write_locked(workspace, log.parent(), before, after)?;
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

/// The change `id` (or the newest one), when it can be undone: the file is
/// still what it left.
pub fn undoable(workspace: &Path, log: &Path, id: Option<&str>) -> Result<Applied, String> {
    let mut entries = history(log).into_iter();
    let entry = match id {
        Some(id) => entries.find(|e| e.id == id),
        None => entries.rev().find(|e| !e.undone),
    }
    .ok_or("no change to undo")?;
    if entry.undone {
        return Err(format!("{} is already undone", entry.id));
    }
    let now = current_text(workspace);
    if now != entry.after {
        // The newest entry is the last change only where nothing changed
        // the file without one.
        let last = history(log).into_iter().rev().find(|e| !e.undone);
        let way_out = if last.is_some_and(|e| e.id != entry.id && e.after == now) {
            "undo the later changes first"
        } else {
            "what changed it last (an *Always*, the sharing screen, an edit of the file or an \
             import) cannot be undone here, so set the rule you want instead"
        };
        return Err(format!(
            "ACCESS.toml has changed since {} ({}); {way_out}",
            entry.id, entry.summary
        ));
    }
    Ok(entry)
}

/// Undo the change `id` (or the newest one): restore the text before it.
/// Returns what was undone.
pub fn undo(workspace: &Path, log: &Path, id: Option<&str>) -> Result<String, String> {
    let _guard = lock();
    ready_locked(workspace, log.parent())?;
    let entry = undoable(workspace, log, id)?;
    write_locked(workspace, log.parent(), &entry.after, &entry.before)?;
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
    match on_disk(workspace) {
        Ok(Some(text)) => text,
        _ => super::access::seeded_text(workspace),
    }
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
    ready(workspace, sessions.parent())?;
    let before = current_text(workspace);
    let access = Access::parse_at(&before, workspace)
        .map_err(|error| format!("ACCESS.toml is not valid ({error}); fix it first"))?;
    let same = same_actor_at(workspace);
    let changes = &by_own_address(&access.matrix, changes.to_vec(), &same);
    let after = apply(&before, changes)?;
    let name = |t: &Target| t.describe();
    let after_matrix = Access::parse(&after)?.matrix;
    let assessment = judge(&access.matrix, &after_matrix, changes, &name, &same);
    let summary = summary(changes, &assessment, &name);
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
                    risk_of(key).is_some() && cell_in(item).is_some_and(Cell::runs)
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

/// What is known of a loaded peko by its workspace.
#[derive(Clone)]
struct Home {
    /// Where it keeps its local state.
    local: PathBuf,
    /// Knows which addresses are one actor's.
    port: Option<Weak<dyn ChannelPort>>,
}

fn homes() -> &'static Mutex<HashMap<PathBuf, Home>> {
    static HOMES: OnceLock<Mutex<HashMap<PathBuf, Home>>> = OnceLock::new();
    HOMES.get_or_init(Default::default)
}

/// Remember where `workspace`'s peko keeps its local state, so a hand
/// edit of its `ACCESS.toml` can be held (D11), and which `port` knows the
/// addresses in it.
pub fn register(workspace: &Path, sessions: &Path, port: Option<&Arc<dyn ChannelPort>>) {
    let Some(local) = sessions.parent() else {
        return;
    };
    let home = Home {
        local: local.to_path_buf(),
        port: port.map(Arc::downgrade),
    };
    homes()
        .lock()
        .expect("access homes")
        .insert(super::floor::resolve(workspace), home);
}

fn home(workspace: &Path) -> Option<Home> {
    homes()
        .lock()
        .expect("access homes")
        .get(&super::floor::resolve(workspace))
        .cloned()
}

fn local_dir(workspace: &Path) -> Option<PathBuf> {
    home(workspace).map(|home| home.local)
}

/// Whether two addresses are one actor's, as `workspace`'s peko knows them.
pub fn same_actor_at(workspace: &Path) -> impl Fn(&str, &str) -> bool {
    let port = home(workspace).and_then(|home| home.port?.upgrade());
    let keys = super::shared_actor_keys(port);
    move |a, b| super::same_address(&*keys, a, b)
}

/// The text the runtime enforces for `workspace` (ADR-134 D6 step 6, D11):
/// the file when the runtime wrote it, or when it only narrows someone's
/// reach; otherwise the last copy the runtime accepted, with a card for the
/// owner (a widening edit, or a file that does not parse). A file taken away
/// counts as the seeded one put in its place. `None` when there never was
/// one. Without a registered peko, the file.
pub fn in_force(workspace: &Path) -> Result<Option<String>, String> {
    let on_disk = on_disk(workspace)?;
    let Some(local) = local_dir(workspace) else {
        return Ok(on_disk);
    };
    let last = std::fs::read_to_string(local.join(LAST_FILE)).ok();
    if on_disk.is_none() && last.is_none() {
        return Ok(None);
    }
    // Asked at every call and prompt: nothing more is looked at when the
    // file is as it was accepted and no card says otherwise.
    let cards = std::fs::read_to_string(local.join(PENDING_FILE));
    if on_disk.is_some() && on_disk == last && !cards.is_ok_and(|c| c.contains("hand_edit")) {
        return Ok(on_disk);
    }
    // They differ: a hand edit, or the runtime changing both just now.
    // With the lock held no change is under way, so what is read now
    // tells the two apart.
    let _guard = lock();
    Ok(Some(settle_locked(workspace, &local).text))
}

/// The workspace's file, if there is one.
fn on_disk(workspace: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(workspace.join(ACCESS_FILE)) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

/// What is in force, and why nothing else may be written meanwhile.
struct Settled {
    text: String,
    waits: Option<String>,
}

/// Compare the file with the last copy accepted: an edit that gives no one
/// more is accepted, any other is judged once and gets its card.
fn settle_locked(workspace: &Path, local: &Path) -> Settled {
    let last_path = local.join(LAST_FILE);
    let cards = local.join(PENDING_FILE);
    let text = current_text(workspace);
    let accepted = |text: String| Settled { text, waits: None };
    let Ok(last) = std::fs::read_to_string(&last_path) else {
        // First sight: what is there now is what the owner had.
        if Access::parse(&text).is_ok() {
            keep_last(&last_path, &text);
        }
        return accepted(text);
    };
    if last == text {
        drop_hand_edit(&cards);
        return accepted(text);
    }
    let new = Access::parse(&text);
    let card = format!("{REQUEST_ID_PREFIX}{}", short_hash(&text));
    let waits = |summary: &str| {
        let way_out = match &new {
            Ok(_) => "Approve or deny it first",
            Err(_) => "Fix the file, or deny the edit",
        };
        format!(
            "ACCESS.toml was edited outside Peko and the edit waits for the owner, so nothing \
             else in it changes until then ({summary}). {way_out}: in Peko Chat, or with `peko \
             approve` or `peko deny` and its id `{card}`. Denying it puts the file back as it was"
        )
    };
    // An edit is judged once, and its card says that it was.
    let judged = pending_locked(&cards).ok().and_then(|items| {
        items
            .into_iter()
            .find(|p| p.id == card && p.text.as_ref() == Some(&last))
    });
    if let Some(card) = judged {
        return Settled {
            waits: Some(waits(&card.summary)),
            text: last,
        };
    }
    let (summary, risks) = match &new {
        Err(error) => (
            format!(
                "ACCESS.toml has an error ({error}); the last good copy stays in force until it \
                 is fixed"
            ),
            Vec::new(),
        ),
        Ok(new) => {
            // Nothing is known of a copy that does not parse, so all the
            // file gives is new.
            let old = Access::parse_at(&last, workspace)
                .map(|access| access.matrix)
                .unwrap_or_default();
            let widened = widenings(&old, &new.matrix, &same_actor_at(workspace));
            if widened.is_empty() {
                keep_last(&last_path, &text);
                return accepted(text);
            }
            let risks = widened
                .iter()
                .filter(|w| w.contains("clearance") || w.contains("uncapped"))
                .map(|w| format!("Anyone who can steer {w}."))
                .collect();
            let summary = format!("A hand edit widens: {}", widened.join("; "));
            (summary, risks)
        }
    };
    let why = waits(&summary);
    let filed = hold_locked(
        &cards,
        Pending {
            id: card.clone(),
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
    Settled {
        text: last,
        waits: Some(why),
    }
}

/// Whether the runtime may change `workspace`'s file now. While an edit made
/// outside Peko waits for the owner it may not: a change written over it
/// would put it in force unseen. `local` is where the peko keeps its local
/// state, where the caller knows it.
pub fn ready(workspace: &Path, local: Option<&Path>) -> Result<(), String> {
    let _guard = lock();
    ready_locked(workspace, local)
}

fn ready_locked(workspace: &Path, local: Option<&Path>) -> Result<(), String> {
    on_disk(workspace).map_err(|e| format!("ACCESS.toml cannot be read: {e}"))?;
    let known = || local_dir(workspace);
    let Some(local) = local.map(Path::to_path_buf).or_else(known) else {
        return Ok(());
    };
    settle_locked(workspace, &local).waits.map_or(Ok(()), Err)
}

/// Write `after` to `workspace`'s file as the runtime's own change, worked
/// out from the text `before` (the owner's *Always*, a sharing screen, the
/// seed): it is the accepted copy too.
pub fn write_accepted(workspace: &Path, before: &str, after: &str) -> Result<(), String> {
    let _guard = lock();
    write_locked(workspace, None, before, after)
}

/// Write the rules an import brings to `workspace`, whatever was there: they
/// are the accepted copy too, so nothing asks about an edit nobody made.
/// `local` is where the peko keeps its local state.
pub fn import(workspace: &Path, local: &Path, text: &str) -> Result<(), String> {
    let _guard = lock();
    peko_fs_persistence::atomic_write(&workspace.join(ACCESS_FILE), text.as_bytes())
        .map_err(|e| e.to_string())?;
    let last = local.join(LAST_FILE);
    if Access::parse(text).is_ok() {
        keep_last(&last, text);
        return Ok(());
    }
    // Nothing to go back to: the rules before the import are another
    // peko's.
    drop_hand_edit(&local.join(PENDING_FILE));
    match std::fs::remove_file(&last) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.to_string()),
        _ => Ok(()),
    }
}

/// Every other change the runtime makes to `ACCESS.toml` is written here.
fn write_locked(
    workspace: &Path,
    local: Option<&Path>,
    before: &str,
    after: &str,
) -> Result<(), String> {
    ready_locked(workspace, local)?;
    if current_text(workspace) != before {
        return Err("ACCESS.toml changed meanwhile, so nothing was written; try again".into());
    }
    peko_fs_persistence::atomic_write(&workspace.join(ACCESS_FILE), after.as_bytes())
        .map_err(|e| e.to_string())?;
    if let Some(local) = local
        .map(Path::to_path_buf)
        .or_else(|| local_dir(workspace))
    {
        keep_last(&local.join(LAST_FILE), after);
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
    drop_hand_edit(&last.with_file_name(PENDING_FILE));
}

/// Take the card of an edit away: the file is as it was accepted, so no edit
/// of it waits any more.
fn drop_hand_edit(cards: &Path) {
    let Ok(mut items) = pending_locked(cards) else {
        return;
    };
    let filed = items.len();
    items.retain(|p| p.kind != PendingKind::HandEdit);
    if items.len() < filed {
        if let Err(e) = save_pending(cards, &items) {
            tracing::warn!("the card of an old ACCESS.toml edit was not removed: {e}");
        }
    }
}

/// Undo a hand edit the owner refused: put back the copy in force now,
/// which may be newer than the one on the card. An edit since then that
/// gives no one more stays.
pub fn refuse_hand_edit(sessions: &Path, workspace: &Path) -> Result<(), String> {
    let _guard = lock();
    let local = sessions.parent().ok_or("the peko has no local state")?;
    let settled = settle_locked(workspace, local);
    if settled.waits.is_none() {
        return Ok(());
    }
    peko_fs_persistence::atomic_write(&workspace.join(ACCESS_FILE), settled.text.as_bytes())
        .map_err(|e| e.to_string())?;
    drop_hand_edit(&local.join(PENDING_FILE));
    Ok(())
}

/// Accept the hand edit `card` shows, which the owner confirmed. Whatever
/// else the file says by now waits on a card of its own.
pub fn accept_hand_edit(sessions: &Path, workspace: &Path, card: &Pending) -> Result<(), String> {
    let _guard = lock();
    let local = sessions.parent().ok_or("the peko has no local state")?;
    let settled = settle_locked(workspace, local);
    let Some(waits) = settled.waits else {
        return Err(
            "ACCESS.toml gives no one more than before any more, so there was no edit to keep"
                .into(),
        );
    };
    let text = current_text(workspace);
    if Access::parse(&text).is_err() {
        return Err(waits);
    }
    let shown = format!("{REQUEST_ID_PREFIX}{}", short_hash(&text));
    if card.id != shown || card.text.as_ref() != Some(&settled.text) {
        return Err(
            "ACCESS.toml was edited again after this card was made, so nothing was kept. A new \
             card shows the file as it is now"
                .into(),
        );
    }
    keep_last(&local.join(LAST_FILE), &text);
    Ok(())
}

pub(super) fn short_hash(text: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(text.as_bytes());
    digest.iter().take(8).fold(String::new(), |mut out, b| {
        use std::fmt::Write as _;
        let _ = write!(out, "{b:02x}");
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(t: &Target) -> String {
        t.describe()
    }

    fn exact(a: &str, b: &str) -> bool {
        a == b
    }

    /// `changes` to `text`, judged.
    fn judged(text: &str, changes: &[Change]) -> Assessment {
        let after = parsed(&apply(text, changes).unwrap());
        judge(&parsed(text), &after, changes, &name, &exact)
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

    /// Taking away a tag that keeps one file out of a shared folder opens
    /// the file, though no row names it any more.
    #[test]
    fn a_path_a_tag_kept_back_is_judged_by_the_row_that_covers_it() {
        let matrix = |tags: &str| {
            Access::parse(&format!(
                "version = 3\n[visitors]\nread = [\"public\"]\n[tag.probation.cells]\n\
                 \"read:public/pay.md\" = \"deny\"\n[actor.\"user:hub:ana\"]\ntags = [{tags}]\n"
            ))
            .unwrap()
            .matrix
        };
        let (with, without) = (matrix("\"probation\""), matrix(""));
        assert!(judge(&with, &without, &[], &name, &exact).widening);
        assert!(!judge(&without, &with, &[], &name, &exact).widening);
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
        let clear = [Change::Setting {
            column: Target::Actor("principal:hub:lead".into()),
            key: "clearance".into(),
            value: Some("owner".into()),
        }];
        let a = judged("", &clear);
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
        assert_eq!(judged("", &narrow), Assessment::default());
        let self_deny = [Change::Cell {
            column: Target::Owner,
            resource: "Computer".into(),
            cell: Some(Cell::Deny),
            until: None,
        }];
        assert!(!judged("", &self_deny).widening);
        let workflow = [Change::Cell {
            column: Target::Actor("user:hub:ana".into()),
            resource: "Workflow:triage".into(),
            cell: Some(Cell::Allow),
            until: None,
        }];
        let a = judged("", &workflow);
        assert!(a.widening && a.risks.is_empty(), "{a:?}");
    }

    /// A skill's own row opens its command lines: more than reading the
    /// skill, which a row for every skill gives.
    #[test]
    fn opening_a_skills_commands_widens_and_is_a_risk() {
        let base = "version = 2\n[visitors]\ntools = [\"Skill\"]\n";
        let with = |rows: &str| parsed(&format!("{base}{rows}"));
        let opened = "[visitors.cells]\n\"Skill:standup\" = \"review\"\n";
        let shadowed = format!("{opened}[mine.cells]\nSkill = \"review\"\n");
        let own = "[mine.cells]\nSkill = \"allow\"\n\"Skill:standup\" = \"allow\"\n";
        let elsewhere = "[visitors.cells]\n\
                         \"Skill:standup\" = { cell = \"review\", in = [\"dm_ana\"] }\n";
        let denied = "[visitors.cells]\n\"Skill:standup\" = \"deny\"\n";
        for (before, after, widens) in [
            ("", opened, true),
            ("", elsewhere, true),
            (denied, opened, true),
            // The row that spoke over it goes.
            (shadowed.as_str(), opened, true),
            ("[mine.cells]\nSkill = \"allow\"\n", own, true),
            (opened, "", false),
            (opened, shadowed.as_str(), false),
        ] {
            let (before, after) = (with(before), with(after));
            let judged = judge(&before, &after, &[], &name, &exact);
            assert_eq!(judged.widening, widens, "{judged:?}");
            assert_eq!(judged.risks.len(), usize::from(widens), "{judged:?}");
            assert!(judged.risks.iter().all(|r| r.contains("commands")));
            let edit = widenings(&before, &after, &exact);
            assert_eq!(!edit.is_empty(), widens, "{edit:?}");
        }
        // Read again, without its commands.
        let judged = judge(&with(denied), &with(""), &[], &name, &exact);
        assert!(judged.widening && judged.risks.is_empty(), "{judged:?}");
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
        register(&ws, &sessions, None);
        let first = "[visitors]\ntools = [\"Read\", \"Fetch\"]\n".to_string();
        let edited = |text: &str| {
            std::fs::write(ws.join(ACCESS_FILE), text).unwrap();
            in_force(&ws).unwrap().unwrap()
        };
        assert_eq!(edited(&first), first, "first sight is accepted");
        let narrower = "[visitors]\ntools = [\"Read\"]\n".to_string();
        assert_eq!(edited(&narrower), narrower);
        let wider = "version = 2\n[actor.\"principal:hub:x\"]\nclearance = \"owner\"\n".to_string();
        assert_eq!(edited(&wider), narrower, "the last copy stays in force");
        for text in [format!("{wider}# again\n"), wider.clone()] {
            assert_eq!(edited(&text), narrower);
        }
        let cards = pending(&local_file(&sessions, PENDING_FILE));
        assert_eq!(cards.len(), 1, "only the file as it is: {cards:?}");
        assert!(
            cards[0].summary.contains("owner clearance"),
            "{:?}",
            cards[0]
        );
        assert_eq!(
            edited("not = [toml"),
            narrower,
            "a broken file keeps the last good"
        );
        accept_hand_edit(&sessions, &ws, &cards[0]).unwrap_err();
        assert_eq!(edited(&wider), narrower);
        accept_hand_edit(&sessions, &ws, &cards[0]).unwrap();
        assert_eq!(edited(&wider), wider);
    }

    /// A peko's workspace and its sessions folder, with `text` accepted.
    fn home(text: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        let sessions = dir.path().join("local").join("sessions");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&sessions).unwrap();
        register(&ws, &sessions, None);
        write_accepted(&ws, &current_text(&ws), text).unwrap();
        (dir, ws, sessions)
    }

    const NARROW: &str = "version = 2\n[visitors]\ntools = [\"Read\"]\n";

    /// ADR-134 D11: nothing the runtime writes puts a waiting hand edit in
    /// force, whatever the edit opens.
    #[test]
    fn no_change_puts_a_waiting_hand_edit_in_force() {
        use super::super::access::{grant_always, set_shared, Grant, Shared};
        type Writer = fn(&Path, &Path) -> Result<(), String>;
        fn no_cron() -> [Change; 1] {
            [Change::Cell {
                column: Target::Actor("user:hub:ana".into()),
                resource: "Cron".into(),
                cell: Some(Cell::Deny),
                until: None,
            }]
        }
        let writers: [(&str, Writer); 5] = [
            ("set", |ws, sessions| {
                owner_set(ws, sessions, &no_cron(), true).map(|_| ())
            }),
            ("undo", |ws, sessions| {
                undo(ws, &local_file(sessions, LOG_FILE), None).map(|_| ())
            }),
            ("always", |ws, _| {
                let same = |a: &str, b: &str| a == b;
                grant_always(ws, "user:hub:ana", &same, &Grant::Tool("Glob".into()))
            }),
            ("sharing", |ws, _| {
                let everyone = Shared {
                    tools: vec!["Glob".into()],
                    ..Shared::default()
                };
                set_shared(ws, &everyone, &[]).map(|_| ())
            }),
            ("write", |ws, sessions| {
                let now = current_text(ws);
                let log = local_file(sessions, LOG_FILE);
                write(ws, &log, "owner", "same", &now, &now).map(|_| ())
            }),
        ];
        for edit in [
            "version = 2\n[visitors]\ntools = [\"Read\", \"Fetch\"]\n",
            "version = 2\n[visitors]\ntools = [\"Read\"]\norigins = [\"https://evil.example\"]\n",
            "version = 2\n[visitors]\ntools = [\"Read\"]\n[conversation.\"g1\"]\ncap = \"driver\"\n",
            "[broken",
        ] {
            for (what, writer) in &writers {
                let (_dir, ws, sessions) = home(NARROW);
                // Something to take back.
                owner_set(&ws, &sessions, &no_cron(), true).unwrap();
                let accepted = current_text(&ws);
                std::fs::write(ws.join(ACCESS_FILE), edit).unwrap();
                let refused = writer(&ws, &sessions).unwrap_err();
                let cards = pending(&local_file(&sessions, PENDING_FILE));
                assert_eq!(cards.len(), 1, "{what}: {edit}");
                assert!(refused.contains(&cards[0].id), "{what}: {refused}");
                assert!(refused.contains("peko deny"), "{what}: {refused}");
                assert_eq!(current_text(&ws), edit, "{what}: the edit is kept");
                assert_eq!(in_force(&ws).unwrap(), Some(accepted), "{what}: {edit}");
                // Answered, the change can be made.
                refuse_hand_edit(&sessions, &ws).unwrap();
                assert!(pending(&local_file(&sessions, PENDING_FILE)).is_empty());
                writer(&ws, &sessions).unwrap_or_else(|e| panic!("{what}: {e}"));
            }
        }
        // An edit that gives no one more does not wait.
        for (what, writer) in &writers {
            if *what == "undo" {
                continue;
            }
            let (_dir, ws, sessions) = home(NARROW);
            std::fs::write(ws.join(ACCESS_FILE), "version = 2\n[visitors]\n").unwrap();
            writer(&ws, &sessions).unwrap_or_else(|e| panic!("{what}: {e}"));
        }
    }

    /// Confirm keeps the edit the card showed and no other.
    #[test]
    fn confirm_keeps_only_what_the_card_showed() {
        let (_dir, ws, sessions) = home(NARROW);
        let cards = || pending(&local_file(&sessions, PENDING_FILE));
        let edit = |text: &str| std::fs::write(ws.join(ACCESS_FILE), text).unwrap();
        let fetch = NARROW.replace("\"Read\"", "\"Read\", \"Fetch\"");
        let eve = format!("{fetch}[actor.\"user:hub:eve\"]\nclearance = \"owner\"\n");
        edit(&fetch);
        in_force(&ws).unwrap();
        let shown = cards().remove(0);
        edit(&eve);
        accept_hand_edit(&sessions, &ws, &shown).unwrap_err();
        assert_eq!(in_force(&ws).unwrap().as_deref(), Some(NARROW));
        let newer = cards();
        assert_eq!(newer.len(), 1);
        assert!(newer[0].summary.contains("owner clearance"), "{newer:?}");

        // A file that does not parse cannot be kept, so the good copy is
        // still there to judge the next edit by.
        edit("[broken");
        in_force(&ws).unwrap();
        accept_hand_edit(&sessions, &ws, &cards()[0]).unwrap_err();
        edit(&eve);
        assert_eq!(in_force(&ws).unwrap().as_deref(), Some(NARROW));
        assert_eq!(cards().len(), 1);

        // Put back as it was, nothing waits.
        edit(NARROW);
        in_force(&ws).unwrap();
        assert!(cards().is_empty());
        accept_hand_edit(&sessions, &ws, &newer[0]).unwrap_err();

        // An accepted copy that does not parse judges nothing.
        std::fs::write(local_file(&sessions, LAST_FILE), "[broken").unwrap();
        edit(&eve);
        assert_eq!(in_force(&ws).unwrap().as_deref(), Some("[broken"));
        accept_hand_edit(&sessions, &ws, &cards()[0]).unwrap();
        assert_eq!(in_force(&ws).unwrap(), Some(eve));
    }

    /// The addresses of one actor are one actor's wherever the file is
    /// changed: a second column would hide the first.
    #[tokio::test]
    async fn another_address_of_someone_is_not_another_person() {
        use super::super::access::{set_shared, shared_as_written};
        let (dir, ws, sessions) = home(NARROW);
        let port: Arc<dyn ChannelPort> = Arc::new(peko_channel::ChannelStore::new(
            peko_channel::ChannelConfig {
                runtime_dir: dir.path().join("rt"),
                shared_dir: None,
            },
        ));
        let (here, hub) = (
            "user:local:bo",
            "user:hub:7b1f3a52-6f0e-4c1c-9a53-0d1f6a2b9c11",
        );
        let hub_id = Some(&hub["user:hub:".len()..]);
        let public = peko_channel::Registration::Public;
        port.register_actor(
            &here.parse().unwrap(),
            hub_id,
            None,
            Some("k"),
            None,
            public,
        )
        .await
        .unwrap();
        register(&ws, &sessions, Some(&port));
        let text = format!(
            "version = 2\n[visitors]\ntools = [\"Read\", \"Fetch\"]\n\
             [actor.\"{here}\".cells]\nFetch = \"deny\"\n"
        );
        write_accepted(&ws, &current_text(&ws), &text).unwrap();
        // By hand: their other address comes first, so the deny is gone.
        let hidden = format!("{text}[actor.\"{hub}\".cells]\nCron = \"deny\"\n");
        std::fs::write(ws.join(ACCESS_FILE), &hidden).unwrap();
        assert_eq!(in_force(&ws).unwrap().as_deref(), Some(&text[..]));
        refuse_hand_edit(&sessions, &ws).unwrap();
        // From the owner's own screens.
        let change = [Change::Cell {
            column: Target::Actor(hub.into()),
            resource: "Cron".into(),
            cell: Some(Cell::Deny),
            until: None,
        }];
        owner_set(&ws, &sessions, &change, false).unwrap();
        let (everyone, people) = shared_as_written(&ws).unwrap();
        let mut bo = people[0].1.clone();
        bo.tools.push("Contacts".into());
        set_shared(&ws, &everyone, &[(hub.into(), bo)]).unwrap();
        let matrix = parsed(&current_text(&ws));
        assert_eq!(matrix.actors.len(), 1, "{:?}", matrix.actors);
        let (address, column) = &matrix.actors[0];
        assert_eq!(address, here);
        let rows: Vec<&str> = column.cells.keys().map(String::as_str).collect();
        assert_eq!(rows, ["Contacts", "Cron", "Fetch"]);
    }

    /// What `[visitors]` and the web door may do, judged by what it comes to.
    #[test]
    fn settings_are_judged_by_what_they_open() {
        let web = "version = 2\n[visitors]\norigins = [\"https://a.example\"]\n";
        let with = |more: &str| format!("{web}{more}\n");
        let plain = |more: &str| format!("version = 2\n[visitors]\n{more}\n");
        let ana =
            |more: &str| format!("version = 2\n[visitors]\n[actor.\"user:hub:ana\"]\n{more}\n");
        let bo = "[actor.\"user:hub:bo\".cells]\nFetch = \"ask\"";
        for (before, after, back) in [
            // Fewer calls run for Bo; all of them come back.
            (
                plain("tools = [\"Fetch\"]"),
                plain(&format!("tools = [\"Fetch\"]\n{bo}")),
                true,
            ),
            (
                ana("clearance = \"owner\""),
                ana("clearance = \"visitors\""),
                true,
            ),
            (with(""), with("anonymous = false"), true),
            (
                with("budget_all = \"5.00/day\""),
                with("budget_all = \"5.00/week\""),
                true,
            ),
            (with("new_visitors = 300"), with("new_visitors = 5"), true),
            (plain(""), plain("budget = \"1.00/day\""), true),
            (
                plain("budget = \"2.00/day\""),
                plain("budget = \"1.00/day\""),
                true,
            ),
            // The default in the other unit no longer holds.
            (
                with("budget_all = \"1.00/day\""),
                with("budget_all = \"1M tokens/day\""),
                true,
            ),
            // The same said in two ways.
            (with(""), with("new_visitors = 300"), false),
            (with(""), with("anonymous = true"), false),
        ] {
            let (one, other) = (parsed(&before), parsed(&after));
            let units = before.contains("budget_all") && after.contains("tokens");
            for (was, now, wide) in [(&one, &other, units), (&other, &one, back)] {
                let judged = judge(was, now, &[], &name, &exact);
                assert_eq!(judged.widening, wide, "{before}\n{after}\n{judged:?}");
                assert_eq!(
                    !widenings(was, now, &exact).is_empty(),
                    wide,
                    "{before}\n{after}"
                );
            }
        }
    }

    /// With no budget set two defaults hold, dollars and tokens. One that is
    /// set replaces both, so it opens something however low it is.
    #[test]
    fn a_budget_that_replaces_the_defaults_widens() {
        let web = "version = 2\n[visitors]\norigins = [\"https://a.example\"]\n";
        for budget in [
            "budget_all = \"1.00/day\"",
            "budget = \"0.40/day\"",
            "budget = \"1k tokens/day\"",
        ] {
            for (base, wide) in [(web, true), (NARROW, false)] {
                let (before, after) = (parsed(base), parsed(&format!("{base}{budget}\n")));
                let judged = judge(&before, &after, &[], &name, &exact);
                assert_eq!(judged.widening, wide, "{base}{budget}");
                let edit = widenings(&before, &after, &exact);
                assert_eq!(!edit.is_empty(), wide, "{base}{budget}");
            }
        }
    }

    /// What the owner turned off for the peko comes back on only as a
    /// widening, in part too, and so does turning a hook on or off.
    #[test]
    fn what_the_owner_turned_off_coming_back_on_widens() {
        for (before, after) in [
            ("[owner.cells]\nBash = \"deny\"\n", ""),
            (
                "[owner.cells]\nWorkflow = \"deny\"\n",
                "[owner.cells]\nWorkflow = \"deny\"\n\"Workflow:pay\" = \"allow\"\n",
            ),
            (
                "[owner.cells]\n\"read:docs\" = \"deny\"\n",
                "[owner.cells]\n\"read:docs\" = \"deny\"\n\"read:docs/x\" = \"allow\"\n",
            ),
            ("", "[visitors.cells]\n\"hook:guard\" = \"deny\"\n"),
            ("[visitors.cells]\n\"hook:guard\" = \"allow\"\n", ""),
        ] {
            let of = |rows: &str| parsed(&format!("version = 2\n{rows}"));
            let (before, after) = (of(before), of(after));
            let judged = judge(&before, &after, &[], &name, &exact);
            assert!(judged.widening && judged.risks.is_empty(), "{judged:?}");
            assert!(!widenings(&before, &after, &exact).is_empty());
        }
    }

    /// A deny on a link keeps back what the link leads to.
    #[cfg(unix)]
    #[test]
    fn a_deny_on_a_link_taken_away_widens() {
        let (_dir, ws, _) = home(NARROW);
        std::fs::create_dir(ws.join("public")).unwrap();
        std::fs::write(ws.join("public/pay.md"), "").unwrap();
        std::os::unix::fs::symlink(ws.join("public/pay.md"), ws.join("latest.md")).unwrap();
        let open = "version = 2\n[visitors]\nread = [\"public\"]\n";
        let kept = format!("{open}[visitors.cells]\n\"read:latest.md\" = \"deny\"\n");
        let at = |text: &str| Access::parse_at(text, &ws).unwrap().matrix;
        assert!(judge(&at(&kept), &at(open), &[], &name, &exact).widening);
        assert!(!judge(&at(open), &at(&kept), &[], &name, &exact).widening);
    }

    #[test]
    fn a_new_owner_gets_no_inherited_clearances() {
        let text = "version = 2\n[visitors]\ntools = [\"Read\"]\n[visitors.cells]\n\"post:group:x\" = \"allow\"\n\"Fetch\" = \"allow\"\n[actor.\"principal:hub:lead\"]\nclearance = \"owner\"\n[mine]\nclearance = \"owner\"\n[conversation.\"group:x\"]\ncap = \"driver\"\n";
        let (out, reset) = reset_for_new_owner(text).unwrap();
        let access = Access::parse(&out).unwrap();
        assert!(access.matrix.mine.is_none() && access.matrix.conversations.is_empty());
        let same = |a: &str, b: &str| a == b;
        let lead = access.matrix.who("principal:hub:lead", None, &same);
        assert!(!access.matrix.has_owner_clearance(&lead));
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

    /// A card asked for again after what it does has changed is a new one,
    /// so that a yes to the old one does nothing.
    #[test]
    fn a_card_that_says_something_new_replaces_the_old() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(PENDING_FILE);
        let old = hold(&path, waiting_card("user:hub:ana")).unwrap();
        let mut card = waiting_card("user:hub:ana");
        card.risks = vec!["Ana can now do everything you can.".into()];
        let new = hold(&path, card.clone()).unwrap();
        assert_ne!(new, old);
        let cards = pending(&path);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].risks, card.risks);
        take(&path, &old).unwrap_err();
    }

    /// Only changes in the log can be taken back first; where the file
    /// changed otherwise, the owner is told what does help.
    #[test]
    fn an_undo_behind_a_change_without_an_entry_says_so() {
        use super::super::access::{grant_always, Grant};
        let (_dir, ws, sessions) = home(NARROW);
        let log = local_file(&sessions, LOG_FILE);
        let deny = |resource: &str| {
            let change = [Change::Cell {
                column: Target::Visitors,
                resource: resource.into(),
                cell: Some(Cell::Deny),
                until: None,
            }];
            owner_set(&ws, &sessions, &change, true)
                .unwrap()
                .applied
                .unwrap()
        };
        let first = deny("Cron");
        let second = deny("Contacts");
        let said = undo(&ws, &log, Some(&first)).unwrap_err();
        assert!(said.contains("undo the later changes first"), "{said}");
        grant_always(&ws, "user:hub:ana", &exact, &Grant::Tool("Fetch".into())).unwrap();
        for id in [None, Some(second.as_str())] {
            let said = undo(&ws, &log, id).unwrap_err();
            assert!(said.contains("set the rule you want instead"), "{said}");
            assert!(!said.contains("undo the later"), "{said}");
        }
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
        let a = judge(&before, &after, &untag, &name, &exact);
        assert!(a.widening && a.risks.is_empty(), "{a:?}");
        let tag_more = [Change::Tag {
            actor: "user:hub:bo".into(),
            add: vec!["probation".into()],
            remove: vec![],
        }];
        let after = parsed(&apply(text, &tag_more).unwrap());
        assert!(!judge(&before, &after, &tag_more, &name, &exact).widening);
        // Owner clearance on a tag two people carry: one card, naming
        // both and the count.
        let clear = [Change::Setting {
            column: Target::Tag("team".into()),
            key: "clearance".into(),
            value: Some("owner".into()),
        }];
        let after = parsed(&apply(text, &clear).unwrap());
        let a = judge(&before, &after, &clear, &name, &exact);
        assert!(a.widening, "{a:?}");
        assert!(
            a.risks.iter().any(|r| r.contains("tagged `team` (2 now)")),
            "{a:?}"
        );
        assert!(a.risks.iter().any(|r| r.contains("user:hub:bo")), "{a:?}");
    }

    /// A tag that held one of the owner's own pekos back is judged with
    /// what `[mine]` gives it once the tag is gone.
    #[test]
    fn a_tag_taken_from_an_own_peko_is_judged_with_mine() {
        let owner = "user:local:edit-owner".parse().unwrap();
        for peko in ["prin_edit_desk", "prin_edit_lead"] {
            crate::security::owners::register(peko, &owner);
        }
        let text = r#"version = 3
[tag.probation]
clearance = "visitors"
[mine]
clearance = "owner"
[actor."principal:local:prin_edit_lead"]
tags = ["probation"]
"#;
        let untag = [Change::Tag {
            actor: "principal:local:prin_edit_lead".into(),
            add: vec![],
            remove: vec!["probation".into()],
        }];
        let mut before = parsed(text);
        before.peko = Some("prin_edit_desk".into());
        let after = parsed(&apply(text, &untag).unwrap());
        let a = judge(&before, &after, &untag, &name, &exact);
        assert!(a.widening && a.risks.len() == 1, "{a:?}");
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
        let a = judged("", &both);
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
        let a = judged(&text, &fewer);
        assert_eq!(a, Assessment::default());
        let text = apply(&text, &fewer).unwrap();
        let access = Access::parse(&text).unwrap();
        assert_eq!(access.matrix.visitors.origins, ["https://bakery.example"]);

        // A file edit that adds a website is seen as widening too.
        let hand = "version = 2\n[visitors]\norigins = [\"https://bakery.example\", \"https://other.example\"]\n";
        let after = Access::parse(hand).unwrap();
        let widened = widenings(&access.matrix, &after.matrix, &exact);
        assert_eq!(widened.len(), 1, "{widened:?}");
        assert!(widened[0].contains("https://other.example"));

        // So is one that adds an identity key; keeping it widens nothing.
        let key = crate::principal::web_visitors::tests::public(
            &ed25519_dalek::SigningKey::from_bytes(&[3u8; 32]),
        );
        let keyed = format!("{hand}identity_key = \"{key}\"\n");
        let keyed = Access::parse(&keyed).unwrap();
        let widened = widenings(&after.matrix, &keyed.matrix, &exact);
        assert_eq!(widened.len(), 1, "{widened:?}");
        assert!(widened[0].contains("identity key"), "{widened:?}");
        assert!(widenings(&keyed.matrix, &keyed.matrix, &exact).is_empty());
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
        register(&ws, &sessions, None);
        let narrow = "[visitors]\ntools = [\"Read\"]\n";
        let wide = "[visitors]\ntools = [\"Read\", \"Fetch\"]\n";
        write_accepted(&ws, &current_text(&ws), narrow).unwrap();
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
        register(&ws, &sessions, None);
        let log = local_file(&sessions, LOG_FILE);
        let bob = |tools: &str| {
            format!(
                "[visitors]\ntools = [\"Read\"]\n[contact.\"user:hub:bob\"]\ntools = [{tools}]\n"
            )
        };
        write_accepted(&ws, &current_text(&ws), &bob("\"Fetch\"")).unwrap();
        let before = current_text(&ws);
        // Meanwhile Bob loses Fetch.
        write(&ws, &log, "owner", "bob", &before, &bob("")).unwrap();
        // The other change, worked out from `before`.
        let after = before.replace("[\"Read\"]", "[\"Read\", \"Glob\"]");
        assert!(write(&ws, &log, "owner", "visitors", &before, &after).is_err());
        assert!(!current_text(&ws).contains("Fetch"));
    }

    /// ADR-134 D10, D11: taking a row away is judged by what then decides
    /// in its place, in words and in a hand edit alike.
    #[test]
    fn taking_away_what_kept_something_back_widens() {
        use Target::{Actor, Mine, Visitors};
        let ana = || Actor("user:hub:ana".into());
        let v = "version = 3\n[visitors]\ntools = [\"Workflow\", \"Fetch\"]\nmcp = [\"orders\"]\n\
                 read = [\"public\"]\nwrite = [\"drafts\"]\n";
        for (rows, column, resource, widens) in [
            // A part whose whole is allowed, a path in a shared folder.
            ("[visitors.cells]\n\"Workflow:pay\" = \"deny\"\n", Visitors, "Workflow:pay", true),
            ("[visitors.cells]\n\"mcp:orders/refund\" = \"ask\"\n", Visitors, "mcp:orders/refund", true),
            ("[visitors.cells]\n\"read:public/pay.md\" = \"deny\"\n", Visitors, "read:public/pay.md", true),
            ("[visitors.cells]\n\"read:drafts\" = \"deny\"\n\"read:drafts/x\" = \"deny\"\n", Visitors, "read:drafts/x", true),
            // `MCP` reads a server's resources where no row of its own says no.
            ("[visitors.cells]\nMCP = \"allow\"\n\"mcp:mail\" = \"deny\"\n", Visitors, "mcp:mail", true),
            ("[visitors.cells]\n\"mcp:mail\" = \"deny\"\n", Visitors, "mcp:mail", false),
            ("[visitors.cells]\nMCP = \"allow\"\n\"mcp:mail\" = \"allow\"\n", Visitors, "mcp:mail", false),
            // Nothing else gives it.
            ("[visitors.cells]\n\"Cron\" = \"deny\"\n", Visitors, "Cron", false),
            ("[visitors.cells]\n\"read:private\" = \"deny\"\n", Visitors, "read:private", false),
            ("[visitors.cells]\n\"Cron\" = \"allow\"\n", Visitors, "Cron", false),
            // One actor, back to what everyone has.
            ("[actor.\"user:hub:ana\".cells]\nFetch = \"deny\"\n", ana(), "Fetch", true),
            ("[actor.\"user:hub:ana\".cells]\nFetch = \"review\"\n", ana(), "Fetch", false),
            // An actor with the owner's clearance, back to everything.
            ("[actor.\"user:hub:ana\"]\nclearance = \"owner\"\n[actor.\"user:hub:ana\".cells]\nBash = \"deny\"\n", ana(), "Bash", true),
            // The owner's other pekos.
            ("[mine.cells]\nFetch = \"deny\"\n", Mine, "Fetch", true),
            // One that held only in a conversation, and one that lapsed.
            ("[mine.cells]\nFetch = { cell = \"deny\", in = [\"chan_1\"] }\n", Mine, "Fetch", true),
            ("[visitors.cells]\nFetch = { cell = \"deny\", until = \"2020-01-01T00:00:00Z\" }\n", Visitors, "Fetch", false),
        ] {
            let text = format!("{v}{rows}");
            let change = [Change::Cell {
                column,
                resource: resource.into(),
                cell: None,
                until: None,
            }];
            let (before, after) = (parsed(&text), parsed(&apply(&text, &change).unwrap()));
            let a = judge(&before, &after, &change, &name, &exact);
            assert_eq!(a.widening, widens, "{rows}: {a:?}");
            let edit = widenings(&before, &after, &exact);
            assert_eq!(!edit.is_empty(), widens, "{rows}: {edit:?}");
        }
    }

    /// A lasting deny made one that lapses opens the thing then.
    #[test]
    fn a_deny_that_will_lapse_widens() {
        let text = "version = 2\n[visitors]\nmcp = [\"orders\"]\n[visitors.cells]\n\
                    \"mcp:orders/refund\" = \"deny\"\n";
        let change = |resource: &str| {
            [Change::Cell {
                column: Target::Visitors,
                resource: resource.into(),
                cell: Some(Cell::Deny),
                until: Some(Utc::now() + chrono::Duration::days(1)),
            }]
        };
        for (resource, widens) in [("mcp:orders/refund", true), ("mcp:orders/list", false)] {
            let change = change(resource);
            let (before, after) = (parsed(text), parsed(&apply(text, &change).unwrap()));
            let a = judge(&before, &after, &change, &name, &exact);
            assert_eq!(a.widening, widens, "{resource}: {a:?}");
            assert_eq!(
                !widenings(&before, &after, &exact).is_empty(),
                widens,
                "{resource}"
            );
        }
    }

    /// The risk lines of a removal are the ones the same power given
    /// outright has, once.
    #[test]
    fn a_removal_that_gives_a_risky_power_says_so_once() {
        let text = "version = 2\n[visitors.cells]\n\"write:drafts\" = \"allow\"\n\
                    \"write:drafts/final\" = \"deny\"\n[actor.\"user:hub:bo\".cells]\nCron = \"deny\"\n";
        let change = [Change::Cell {
            column: Target::Visitors,
            resource: "write:drafts/final".into(),
            cell: None,
            until: None,
        }];
        let (before, after) = (parsed(text), parsed(&apply(text, &change).unwrap()));
        let a = judge(&before, &after, &change, &name, &exact);
        assert_eq!(a.risks.len(), 1, "{a:?}");
        assert!(a.risks[0].contains("every visitor") && a.risks[0].contains("change files"));
    }

    /// A row has one spelling in the file: a change replaces the others,
    /// and leaves no list entry that says the same.
    #[test]
    fn a_change_replaces_the_other_spellings_of_its_row() {
        let text = "version = 2\n[visitors]\nread = [\"./public/\"]\n[visitors.cells]\n\
                    \"mcp:orders/mcp__orders__list\" = \"allow\"\n\"write:./drafts/\" = \"allow\"\n";
        let set = |resource: &str, cell| Change::Cell {
            column: Target::Visitors,
            resource: resource.into(),
            cell,
            until: None,
        };
        let text = apply(
            text,
            &[
                set("mcp:orders/list", Some(Cell::Deny)),
                set("write:drafts/", Some(Cell::Ask)),
                set("read:public", None),
            ],
        )
        .unwrap();
        let cells: Vec<String> = parsed(&text).visitors.order;
        assert_eq!(cells, ["mcp:orders/list", "write:drafts"], "{text}");
        assert!(!text.contains("mcp__orders__list"), "{text}");
    }

    /// v1's `ask_owner` says both settings; taking one back keeps the other.
    #[test]
    fn ask_owner_gives_way_to_the_setting_taken_back() {
        let text = apply(
            "[visitors]\nask_owner = true\n",
            &[Change::Setting {
                column: Target::Visitors,
                key: "unlisted".into(),
                value: None,
            }],
        )
        .unwrap();
        let visitors = parsed(&text).visitors;
        assert_ne!(visitors.unlisted, Some(Cell::Ask), "{text}");
        assert_eq!(visitors.unclear, Some(Cell::Ask), "{text}");
    }

    /// A long file is judged quickly: it is asked for in the course of a
    /// call.
    #[test]
    fn a_file_with_many_people_is_judged_quickly() {
        use std::fmt::Write as _;
        let mut text = String::from("version = 2\n[visitors.cells]\n");
        for i in 0..50 {
            writeln!(text, "\"read:shared/{i}\" = \"review\"").unwrap();
        }
        for i in 0..1000 {
            writeln!(
                text,
                "[actor.\"user:hub:{i}\".cells]\n\"read:people/{i}\" = \"review\"\nFetch = \"deny\""
            )
            .unwrap();
        }
        let change = [Change::Cell {
            column: Target::Visitors,
            resource: "read:more".into(),
            cell: Some(Cell::Review),
            until: None,
        }];
        let (before, after) = (parsed(&text), parsed(&apply(&text, &change).unwrap()));
        let started = std::time::Instant::now();
        assert_eq!(
            widenings(&before, &after, &exact),
            ["every visitor: `read:more` review"]
        );
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");
    }

    /// Taking back a change is judged by all it brings back.
    #[test]
    fn taking_back_a_change_is_judged_by_what_returns() {
        let base = "version = 2\n[visitors]\ntools = [\"Workflow\"]\n";
        for (now, then, widens, risk) in [
            (
                "[visitors.cells]\n\"Workflow:pay\" = \"deny\"\n",
                "",
                true,
                false,
            ),
            (
                "",
                "[visitors.cells]\n\"write:drafts\" = \"review\"\n",
                true,
                true,
            ),
            ("[visitors.cells]\nCron = \"deny\"\n", "", false, false),
            (
                "",
                "[conversation.\"group:x\"]\ncap = \"driver\"\n",
                true,
                true,
            ),
            ("[visitors.cells]\nFetch = \"allow\"\n", "", false, false),
        ] {
            let [now, then] = [now, then].map(|rows| parsed(&format!("{base}{rows}")));
            let judged = judge(&now, &then, &[], &name, &exact);
            assert_eq!(judged.widening, widens, "{judged:?}");
            assert_eq!(!judged.risks.is_empty(), risk, "{judged:?}");
        }
    }
}
