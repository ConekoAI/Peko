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
                } else if text.contains(':') {
                    Self::Actor(text.to_string())
                } else {
                    return Err(format!(
                        "`{text}` names no column: use owner, visitors, mine, an actor's \
                         address, members:<group>, or conversation:<channel>"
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
}

impl Change {
    #[must_use]
    pub fn column(&self) -> &Target {
        match self {
            Self::Cell { column, .. } | Self::Setting { column, .. } => column,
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
                        "{}: each may spend ${:.2} a {} on models through this peko",
                        name(column),
                        b.usd(),
                        b.per.as_str()
                    ),
                    Err(_) => format!("{}: `budget` = `{value}`", name(column)),
                },
                ("budget", None) => format!("{}: no budget", name(column)),
                (key, Some(value)) => format!("{}: `{key}` = `{value}`", name(column)),
                (key, None) => format!("{}: `{key}` removed", name(column)),
            },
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
    if doc.get("version").and_then(Item::as_integer) != Some(2) {
        let mut fresh = DocumentMut::new();
        fresh.insert("version", toml_edit::value(2));
        for (key, item) in doc.iter() {
            fresh.insert(key, item.clone());
        }
        doc = fresh;
    }
    for change in changes {
        let (kind, key) = change.column().table();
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
                Some(value) => {
                    table.insert(key, toml_edit::value(value.as_str()));
                }
                None => {
                    table.remove(key);
                }
            },
        }
    }
    let updated = doc.to_string();
    Access::parse(&updated).map_err(|e| format!("the change would not be valid: {e}"))?;
    Ok(updated)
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
        let who = name(change.column());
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
                _ => {}
            },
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
    }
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
                    (other, _) => return Err(format!("`{other}` is not a setting")),
                };
                if !ok {
                    return Err(format!(
                        "`{key}` cannot be `{}`",
                        value.as_deref().unwrap_or("")
                    ));
                }
            }
            Change::Cell {
                column, resource, ..
            } => {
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
}

/// The local-state files for a peko whose sessions live in `sessions`.
#[must_use]
pub fn local_file(sessions: &Path, file: &str) -> PathBuf {
    sessions
        .parent()
        .map_or_else(|| sessions.join(file), |local| local.join(file))
}

/// Pending cards, oldest first.
#[must_use]
pub fn pending(path: &Path) -> Vec<Pending> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_pending(path: &Path, items: &[Pending]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(
        &tmp,
        serde_json::to_vec_pretty(items).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// File `item`, unless the same actor already asked for the same changes.
/// Returns the id of the card that waits.
pub fn hold(path: &Path, mut item: Pending) -> Result<String, String> {
    let mut items = pending(path);
    if let Some(same) = items
        .iter()
        .find(|p| p.by == item.by && p.changes == item.changes && p.kind == item.kind)
    {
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
    let mut items = pending(path);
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
    let file = workspace.join(ACCESS_FILE);
    let tmp = file.with_extension("toml.tmp");
    std::fs::write(&tmp, after).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &file).map_err(|e| e.to_string())?;
    if let Some(local) = log.parent() {
        let _ = std::fs::write(local.join(LAST_FILE), after);
    }
    let entry = Applied {
        id: format!("chg_{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
        at: Utc::now(),
        by: by.to_string(),
        summary: summary.to_string(),
        before: before.to_string(),
        after: after.to_string(),
        undone: false,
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
    std::fs::write(&file, &entry.before).map_err(|e| e.to_string())?;
    if let Some(local) = log.parent() {
        let _ = std::fs::write(local.join(LAST_FILE), &entry.before);
    }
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
/// Peko Desktop): applied at once, except that a change with a risk line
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
    let assessment = assess(&access.matrix, changes, &name);
    if !assessment.risks.is_empty() && !confirm {
        return Ok(SetOutcome {
            applied: None,
            summary,
            risks: assessment.risks,
            needs_confirm: true,
        });
    }
    let id = write(
        workspace,
        &local_file(sessions, LOG_FILE),
        "owner",
        &summary,
        &before,
        &after,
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
    let Ok(last) = std::fs::read_to_string(&last_path) else {
        // First sight: what is there now is what the owner had.
        if Access::parse(&on_disk).is_ok() {
            let _ = std::fs::write(&last_path, &on_disk);
        }
        return on_disk;
    };
    if last == on_disk {
        return on_disk;
    }
    let held = |summary: String, risks: Vec<String>| {
        let _ = hold(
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
            },
        );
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
        let _ = std::fs::write(&last_path, &on_disk);
        return on_disk;
    };
    let widened = widenings(&old.matrix, &new.matrix);
    if widened.is_empty() {
        let _ = std::fs::write(&last_path, &on_disk);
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

/// The runtime itself wrote `text` to `workspace`'s file (the owner's
/// *Always*, a sharing screen, the seed): it is the accepted copy.
pub fn accepted(workspace: &Path, text: &str) {
    if let Some(sessions) = sessions_for(workspace) {
        let _ = std::fs::write(local_file(&sessions, LAST_FILE), text);
    }
}

/// Accept the file as it is now (the owner confirmed a hand edit).
pub fn accept_hand_edit(sessions: &Path, workspace: &Path) {
    if let Ok(text) = std::fs::read_to_string(workspace.join(ACCESS_FILE)) {
        let _ = std::fs::write(local_file(sessions, LAST_FILE), text);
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
}
