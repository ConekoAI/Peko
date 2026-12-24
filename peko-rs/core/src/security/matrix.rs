//! The access matrix (ADR-134): one per peko, in `ACCESS.toml`.
//!
//! Columns are actors (the owner, one actor, a group's members, the
//! owner's other pekos, visitors), rows are resources (tools and their
//! parts, MCP servers, paths, posting to conversations), and each cell
//! says what that actor's runs may do with that resource. The file keeps
//! only the cells that differ from the defaults; settings (`clearance`,
//! `unlisted`, `unclear`, `cap`) are kept apart from cells.
//!
//! A version-1 file (ADR-113: `[visitors]` and `[contact."…"]` sections
//! of lists) reads as a matrix whose contact columns replace `[visitors]`
//! whole, which is what they meant. Resolution (D6) is a pure function of
//! the matrix, the actor and the conversation: [`Matrix::chain`] lists the
//! columns that name an actor, most specific first, and the first one that
//! names a resource decides.

use std::collections::BTreeMap;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::path_rows::{self, PathRow};

/// What a cell says (D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cell {
    /// Refused.
    Deny,
    /// A write lands in `kb/inbox/` for the owner.
    Propose,
    /// The owner decides each time.
    Ask,
    /// The policy reviewer decides.
    Review,
    /// The call runs.
    Allow,
}

impl Cell {
    pub fn parse(text: &str) -> Result<Self, String> {
        match text {
            "allow" => Ok(Self::Allow),
            "review" => Ok(Self::Review),
            "ask" => Ok(Self::Ask),
            "propose" => Ok(Self::Propose),
            "deny" => Ok(Self::Deny),
            other => Err(format!(
                "`{other}` is not a cell; use allow, review, ask, propose or deny"
            )),
        }
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Review => "review",
            Self::Ask => "ask",
            Self::Propose => "propose",
            Self::Deny => "deny",
        }
    }

    /// Whether a run gets past this cell without the owner (allow, or
    /// review, which the reviewer then decides).
    #[must_use]
    pub fn runs(self) -> bool {
        matches!(self, Self::Allow | Self::Review)
    }
}

/// One cell with its conditions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CellRule {
    pub cell: Cell,
    /// The cell lapses then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<DateTime<Utc>>,
    /// The conversations it holds in; empty holds everywhere.
    #[serde(default, rename = "in", skip_serializing_if = "Vec::is_empty")]
    pub in_: Vec<String>,
}

impl CellRule {
    #[must_use]
    pub fn plain(cell: Cell) -> Self {
        Self {
            cell,
            until: None,
            in_: Vec::new(),
        }
    }

    /// The stricter of two cells for one row, wherever and as long as either
    /// holds.
    fn stricter(&self, other: &Self) -> Self {
        let mut in_ = Vec::new();
        if !self.in_.is_empty() && !other.in_.is_empty() {
            in_.clone_from(&self.in_);
            in_.extend(other.in_.iter().filter(|c| !self.in_.contains(c)).cloned());
        }
        Self {
            cell: self.cell.min(other.cell),
            until: self.until.zip(other.until).map(|(a, b)| a.max(b)),
            in_,
        }
    }

    /// Whether the cell holds now, in `conversation`.
    #[must_use]
    pub fn holds(&self, now: DateTime<Utc>, conversation: Option<&str>) -> bool {
        self.until.is_none_or(|until| until > now)
            && (self.in_.is_empty()
                || conversation.is_some_and(|c| self.in_.iter().any(|i| i == c)))
    }
}

/// Which column another one starts as a copy of (D6).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Clearance {
    /// Everything the owner has: such an actor's runs have owner trust.
    Owner,
    /// The `[visitors]` column.
    Visitors,
}

/// How long a visitor budget lasts before it starts again (ADR-141 D8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetPeriod {
    Day,
    Week,
    Month,
}

impl BudgetPeriod {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
        }
    }
}

/// What a budget is counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetAmount {
    /// US dollars, kept in cents. Counts what the usage record prices, so
    /// it bounds nothing on a model that has no price.
    Usd { cents: u64 },
    /// Tokens, in and out together. Counts on any model.
    Tokens(u64),
}

/// What the actors a column covers may spend through this peko, each of
/// them, per period (ADR-141 D8): `budget = "1.50/day"` in dollars, or
/// `budget = "2M tokens/day"` in tokens (ADR-146 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Budget {
    pub amount: BudgetAmount,
    pub per: BudgetPeriod,
}

impl Budget {
    /// A budget in dollars.
    #[must_use]
    pub const fn usd_cents(cents: u64, per: BudgetPeriod) -> Self {
        Self {
            amount: BudgetAmount::Usd { cents },
            per,
        }
    }

    /// Read `1.50/day`, `$5/week`, `20/month` (dollars), or `2M/day`,
    /// `500k tokens/week`, `250000 tokens/month` (tokens). A bare number is
    /// dollars; tokens are named, or carry `k` or `M`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let wrong = || {
            format!(
                "a budget is dollars or tokens per day, week or month, like 1.50/day or \
                 2M tokens/day (not `{text}`)"
            )
        };
        let (amount, per) = text.trim().split_once('/').ok_or_else(wrong)?;
        let per = match per.trim() {
            "day" => BudgetPeriod::Day,
            "week" => BudgetPeriod::Week,
            "month" => BudgetPeriod::Month,
            _ => return Err(wrong()),
        };
        let amount = amount.trim().to_ascii_lowercase();
        let named = ["tokens", "token", "tok"]
            .iter()
            .find_map(|word| amount.strip_suffix(word))
            .map(str::trim);
        let number = named.unwrap_or(&amount);
        let (digits, scale) = match number.chars().last() {
            Some('k') => (&number[..number.len() - 1], Some(1e3)),
            Some('m') => (&number[..number.len() - 1], Some(1e6)),
            Some('b') => (&number[..number.len() - 1], Some(1e9)),
            _ => (number, None),
        };
        if named.is_some() || scale.is_some() {
            let count: f64 = digits
                .trim()
                .replace(['_', ','], "")
                .parse()
                .map_err(|_| wrong())?;
            let tokens = (count * scale.unwrap_or(1.0)).round();
            if !(1.0..1e15).contains(&tokens) {
                return Err(format!("a budget is at least 1 token (not `{text}`)"));
            }
            return Ok(Self {
                amount: BudgetAmount::Tokens(tokens as u64),
                per,
            });
        }
        let usd: f64 = amount
            .trim_start_matches('$')
            .parse()
            .map_err(|_| wrong())?;
        let cents = (usd * 100.0).round();
        if !(1.0..1e12).contains(&cents) {
            return Err(format!("a budget is at least $0.01 (not `{text}`)"));
        }
        Ok(Self::usd_cents(cents as u64, per))
    }

    /// Whether it is counted in tokens.
    #[must_use]
    pub fn in_tokens(self) -> bool {
        matches!(self.amount, BudgetAmount::Tokens(_))
    }

    /// The limit as a number of its own unit: dollars, or tokens.
    #[must_use]
    pub fn limit(self) -> f64 {
        match self.amount {
            BudgetAmount::Usd { cents } => cents as f64 / 100.0,
            BudgetAmount::Tokens(tokens) => tokens as f64,
        }
    }

    /// The amount as people read it: `$5.00`, `2M tokens`.
    #[must_use]
    pub fn amount_words(self) -> String {
        match self.amount {
            BudgetAmount::Usd { cents } => format!("${}.{:02}", cents / 100, cents % 100),
            BudgetAmount::Tokens(tokens) => format!("{} tokens", short_count(tokens)),
        }
    }

    /// Whether it may let someone spend more than `other` does. Two units
    /// cannot be compared, so another unit counts as more.
    #[must_use]
    pub fn exceeds(self, other: Self) -> bool {
        // How many of these periods one of `other`'s can touch.
        let times = match (self.per, other.per) {
            (BudgetPeriod::Day, BudgetPeriod::Week) => 7,
            (BudgetPeriod::Day, BudgetPeriod::Month) => 31,
            (BudgetPeriod::Week, BudgetPeriod::Month) => 6,
            _ => 1,
        };
        match (self.amount, other.amount) {
            (BudgetAmount::Usd { cents: new }, BudgetAmount::Usd { cents: old })
            | (BudgetAmount::Tokens(new), BudgetAmount::Tokens(old)) => {
                new.saturating_mul(times) > old
            }
            _ => true,
        }
    }

    /// `$5.00 a day`, `2M tokens a week`.
    #[must_use]
    pub fn words(self) -> String {
        format!("{} a {}", self.amount_words(), self.per.as_str())
    }
}

/// A token count as the file and people write it: `2M`, `500k`, or the
/// digits when it is not a round number of either.
fn short_count(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens % 100_000 == 0 {
        let tenths = tokens / 100_000;
        if tenths % 10 == 0 {
            format!("{}M", tenths / 10)
        } else {
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    } else if tokens >= 1_000 && tokens % 1_000 == 0 {
        format!("{}k", tokens / 1_000)
    } else {
        tokens.to_string()
    }
}

impl std::fmt::Display for Budget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.amount {
            BudgetAmount::Usd { cents } => {
                write!(
                    f,
                    "{}.{:02}/{}",
                    cents / 100,
                    cents % 100,
                    self.per.as_str()
                )
            }
            BudgetAmount::Tokens(tokens) => {
                write!(f, "{} tokens/{}", short_count(tokens), self.per.as_str())
            }
        }
    }
}

/// A column: its settings and its cells.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Column {
    pub clearance: Option<Clearance>,
    pub unlisted: Option<Cell>,
    pub unclear: Option<Cell>,
    /// Resource → cell. Keys are resources as [`resource_keys`] names them.
    pub cells: BTreeMap<String, CellRule>,
    /// The cells' keys in the order the file has them.
    pub order: Vec<String>,
    /// This column's own-folder template base, workspace-relative (ADR-113).
    pub own_base: Option<String>,
    pub own_max_bytes: Option<u64>,
    /// A version-1 `[contact]` section: it replaces `[visitors]` whole, so
    /// nothing falls through below it.
    pub whole: bool,
    /// What each actor this column covers may spend (ADR-141 D8).
    pub budget: Option<Budget>,
    /// ADR-144 D1: the labels an actor's own column carries. Empty on every
    /// other column.
    pub tags: Vec<String>,
    /// ADR-146 D2: the websites whose visitors reach this peko through the
    /// visitor door, as origins (`https://bakery.example`). Only
    /// `[visitors]` holds them; empty keeps the peko off the door.
    pub origins: Vec<String>,
    /// ADR-146 D2: what the widget says before the visitor writes.
    pub greeting: Option<String>,
    /// ADR-146 D5: what all visitors together may spend, per period.
    pub budget_all: Option<Budget>,
    /// ADR-146 D5: how many new web visitors a day may start a
    /// conversation.
    pub new_visitors: Option<u32>,
    /// The Ed25519 public keys (32 bytes, base64url) whose signed tokens
    /// name a website visitor as one of the business's own customers.
    /// Only `[visitors]` holds them; empty leaves every web visitor
    /// anonymous.
    pub identity_keys: Vec<String>,
    /// ADR-146 D11: whether a visitor no one names gets a conversation
    /// at the visitor door. `Some(false)`: only a visitor a website names
    /// (an identity token, or a PekoHub door token) does. Only
    /// `[visitors]` holds it; unset means yes.
    pub anonymous: Option<bool>,
}

/// What a peko on the visitor door may spend for all visitors together
/// when its model has no price and its owner set no budget: a dollar
/// default would count nothing there.
pub const DEFAULT_BUDGET_ALL_TOKENS: Budget = Budget {
    amount: BudgetAmount::Tokens(10_000_000),
    per: BudgetPeriod::Day,
};
/// See [`DEFAULT_BUDGET_ALL_TOKENS`]: each web visitor's own.
pub const DEFAULT_WEB_VISITOR_BUDGET_TOKENS: Budget = Budget {
    amount: BudgetAmount::Tokens(1_000_000),
    per: BudgetPeriod::Day,
};

/// ADR-146 D5: the limits a peko on the visitor door has when its owner
/// set none. They exist because the door faces the internet and every
/// call is the owner's money; the owner changes them in words.
pub const DEFAULT_BUDGET_ALL: Budget = Budget::usd_cents(500, BudgetPeriod::Day);
/// See [`DEFAULT_BUDGET_ALL`]: each web visitor's own budget.
pub const DEFAULT_WEB_VISITOR_BUDGET: Budget = Budget::usd_cents(50, BudgetPeriod::Day);
/// See [`DEFAULT_BUDGET_ALL`]: new web visitors a day.
pub const DEFAULT_NEW_VISITORS: u32 = 300;

/// The longest greeting a widget shows.
pub const GREETING_MAX: usize = 300;

/// An origin as the browser sends it: `scheme://host[:port]`, lowercase,
/// nothing after. `http` only for this computer's own names, so a page
/// served over TLS is the rule.
pub fn check_origin(text: &str) -> Result<String, String> {
    let origin = text.trim().trim_end_matches('/').to_ascii_lowercase();
    let wrong =
        || format!("an origin is a website's address like https://bakery.example (not `{text}`)");
    let (scheme, host) = origin.split_once("://").ok_or_else(wrong)?;
    let name = host.rsplit_once(':').map_or(host, |(name, port)| {
        if port.chars().all(|c| c.is_ascii_digit()) && !port.is_empty() {
            name
        } else {
            host
        }
    });
    let plain = !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        && !name.starts_with('.')
        && !name.ends_with('.');
    if !plain {
        return Err(wrong());
    }
    let local = name == "localhost" || name == "127.0.0.1" || name.ends_with(".localhost");
    match scheme {
        "https" => Ok(origin),
        "http" if local => Ok(origin),
        "http" => Err(format!(
            "`{text}` is not served over https; only https websites (and http://localhost) may be listed"
        )),
        _ => Err(wrong()),
    }
}

/// How a conversation caps its runs (D9).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cap {
    /// If any member is not the owner, a run there is not the owner's.
    #[default]
    Least,
    /// A run gets the column of the actor it acts for, uncapped.
    Driver,
}

/// The whole matrix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Matrix {
    pub version: u8,
    /// The owner's self-denies (every other cell of theirs is `allow`).
    pub owner: Column,
    pub visitors: Column,
    /// `(actor address, column)`.
    pub actors: Vec<(String, Column)>,
    /// `(channel id, column)`: a group's members, in that group only.
    pub members: Vec<(String, Column)>,
    /// The owner's other pekos.
    pub mine: Option<Column>,
    /// `(channel id, cap)`.
    pub conversations: Vec<(String, Cap)>,
    /// ADR-144 D1: the labels the owner made, `(name, column)`, in file
    /// order.
    pub labels: Vec<(String, Column)>,
    /// ADR-144 D3: the rank as written, highest first; empty when the file
    /// has none. [`Matrix::ranked`] gives the full order.
    pub rank: Vec<String>,
    /// The peko whose file this is ([`super::owners::peko_at`]), whose
    /// owner `[mine]` is about. `None` for text not read from a workspace.
    pub peko: Option<String>,
    /// The workspace the file is in, where its paths may be links. `None`
    /// for text not read from one: a path is then what it is called.
    pub workspace: Option<std::path::PathBuf>,
}

/// ADR-144 D2: the facts' names in a rank. `member` stands for every
/// group's members, since a turn is in one group at most.
pub const FACT_MEMBER: &str = "member";
pub const FACT_MINE: &str = "mine";
pub const FACT_VISITOR: &str = "visitor";
/// Names no label may take.
const RESERVED: &[&str] = &[
    "owner",
    FACT_MEMBER,
    FACT_MINE,
    FACT_VISITOR,
    "visitors",
    "members",
    "everyone",
    "runtime",
];

/// Whether `name` may be a label (ADR-144 D2): lowercase letters, digits
/// and `-`, at most 32, not a fact's name.
pub fn check_label(name: &str) -> Result<(), String> {
    let ok_chars = !name.is_empty()
        && name.len() <= 32
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-');
    if !ok_chars {
        return Err(format!(
            "`{name}` is not a tag name: use lowercase letters, digits and `-` (at most 32)"
        ));
    }
    if RESERVED.contains(&name) || name.starts_with("member") {
        return Err(format!(
            "`{name}` is a fact the runtime decides, not a tag you can make or give"
        ));
    }
    Ok(())
}

/// The address of a visitor no column names.
pub const ANYONE: &str = "\u{0}visitor";

/// Where a column came from, as `Access show` names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    Owner,
    Actor(String),
    Members(String),
    Mine,
    Visitors,
    /// ADR-144: a label.
    Tag(String),
}

impl Selector {
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Owner => "[owner]".into(),
            Self::Actor(a) => format!("[actor.\"{a}\"]"),
            Self::Members(c) => format!("[members.\"{c}\"]"),
            Self::Mine => "[mine]".into(),
            Self::Visitors => "[visitors]".into(),
            Self::Tag(t) => format!("[tag.{t}]"),
        }
    }

    /// The layer's name in a rank and in `Access show` (ADR-144 D6).
    #[must_use]
    pub fn layer(&self) -> String {
        match self {
            Self::Owner => "owner".into(),
            Self::Actor(_) => "own cells".into(),
            Self::Members(c) => format!("member:{c}"),
            Self::Mine => FACT_MINE.into(),
            Self::Visitors => FACT_VISITOR.into(),
            Self::Tag(t) => t.clone(),
        }
    }
}

/// Who a resolution is for.
pub struct Who<'a> {
    /// The stamp's actor address.
    pub actor: &'a str,
    /// The run's conversation, if any.
    pub conversation: Option<&'a str>,
    /// Whether the actor is one of the owner's other pekos; set by
    /// [`Matrix::who`], so no caller has to know.
    mine: bool,
    /// For someone no column names: the one label they carry.
    label: Option<&'a str>,
    /// The runtime's identity comparison (ADR-081 D1).
    pub same_actor: &'a dyn Fn(&str, &str) -> bool,
}

impl<'a> Who<'a> {
    /// One of the owner's other pekos that no column names.
    #[must_use]
    pub fn any_own_peko(
        conversation: Option<&'a str>,
        same_actor: &'a dyn Fn(&str, &str) -> bool,
    ) -> Self {
        Self {
            actor: ANYONE,
            conversation,
            mine: true,
            label: None,
            same_actor,
        }
    }

    /// Someone with no rules of their own who carries `label`.
    #[must_use]
    pub fn anyone_tagged(
        label: &'a str,
        conversation: Option<&'a str>,
        same_actor: &'a dyn Fn(&str, &str) -> bool,
    ) -> Self {
        Self {
            actor: ANYONE,
            conversation,
            mine: false,
            label: Some(label),
            same_actor,
        }
    }

    /// The same actor as one of the owner's other pekos.
    #[must_use]
    pub fn as_own_peko(self) -> Self {
        Self { mine: true, ..self }
    }

    /// Whether the actor is one of the owner's other pekos.
    #[must_use]
    pub fn is_mine(&self) -> bool {
        self.mine
    }
}

/// The settings keys a column table may hold; everything else is an error.
const COLUMN_SETTINGS: &[&str] = &[
    "clearance",
    "unlisted",
    "unclear",
    "own",
    "own_max_bytes",
    "ask_owner",
    "tools",
    "mcp",
    "read",
    "write",
    "cells",
    "budget",
    "tags",
    "origins",
    "greeting",
    "budget_all",
    "new_visitors",
    "identity_key",
    "anonymous",
];

/// ADR-146: the settings only `[visitors]` holds.
pub const WEB_SETTINGS: &[&str] = &[
    "origins",
    "greeting",
    "budget_all",
    "new_visitors",
    "identity_key",
    "anonymous",
];

/// An Ed25519 public key as `identity_key` gives it: 32 bytes in base64
/// (standard or URL-safe, padded or not). Answers it as base64url.
pub fn check_identity_key(text: &str) -> Result<String, String> {
    use base64::Engine as _;
    let trimmed = text.trim().trim_end_matches('=');
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(trimmed)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(trimmed))
        .map_err(|_| format!("`identity_key` `{text}` is not base64"))?;
    let key: [u8; 32] = bytes
        .try_into()
        .map_err(|_| format!("`identity_key` `{text}` is not an Ed25519 public key (32 bytes)"))?;
    ed25519_dalek::VerifyingKey::from_bytes(&key)
        .map_err(|_| format!("`identity_key` `{text}` is not an Ed25519 public key"))?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(key))
}

impl Column {
    /// Set `resource`'s cell, keeping the file's order.
    pub fn set(&mut self, resource: String, rule: CellRule) {
        if !self.cells.contains_key(&resource) {
            self.order.push(resource.clone());
        }
        self.cells.insert(resource, rule);
    }

    /// Take `resource`'s cell out.
    pub fn unset(&mut self, resource: &str) {
        self.order.retain(|key| key != resource);
        self.cells.remove(resource);
    }

    /// Whether it says nothing at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The cells in the file's order.
    pub fn ordered(&self) -> impl Iterator<Item = (&String, &CellRule)> {
        self.order
            .iter()
            .filter_map(|key| self.cells.get(key).map(|rule| (key, rule)))
    }
}

impl Matrix {
    /// The column for `actor` under `[actor."…"]`, by any alias.
    #[must_use]
    pub fn actor_column(
        &self,
        actor: &str,
        same_actor: &dyn Fn(&str, &str) -> bool,
    ) -> Option<&Column> {
        self.actors
            .iter()
            .find(|(address, _)| address == actor || same_actor(address, actor))
            .map(|(_, column)| column)
    }

    /// ADR-144 D3: every tag of this peko, highest first. The written rank
    /// comes first; a label it leaves out goes just above `member`, under
    /// the labels it names; a fact it leaves out keeps its default place.
    /// With no rank and no labels this is ADR-134 D6's order.
    #[must_use]
    pub fn ranked(&self) -> Vec<String> {
        let facts = [FACT_MEMBER, FACT_MINE, FACT_VISITOR];
        let mut out: Vec<String> = Vec::new();
        for name in &self.rank {
            if !out.contains(name) {
                out.push(name.clone());
            }
        }
        let at_member = |out: &Vec<String>| {
            out.iter()
                .position(|n| n == FACT_MEMBER)
                .unwrap_or(out.len())
        };
        for (label, _) in &self.labels {
            if !out.contains(label) {
                let at = at_member(&out);
                out.insert(at, label.clone());
            }
        }
        for fact in facts {
            if !out.iter().any(|n| n == fact) {
                out.push(fact.to_string());
            }
        }
        out
    }

    /// A label's column.
    #[must_use]
    pub fn label(&self, name: &str) -> Option<&Column> {
        self.labels.iter().find(|(n, _)| n == name).map(|(_, c)| c)
    }

    /// Every column, the owner's included.
    pub fn columns(&self) -> impl Iterator<Item = &Column> {
        [&self.owner, &self.visitors]
            .into_iter()
            .chain(self.actors.iter().map(|(_, c)| c))
            .chain(self.members.iter().map(|(_, c)| c))
            .chain(self.mine.iter())
            .chain(self.labels.iter().map(|(_, c)| c))
    }

    /// The actors carrying `label`, by address as written.
    #[must_use]
    pub fn holders(&self, label: &str) -> Vec<String> {
        self.actors
            .iter()
            .filter(|(_, c)| c.tags.iter().any(|t| t == label))
            .map(|(a, _)| a.clone())
            .collect()
    }

    /// `actor` as this peko's columns name it.
    #[must_use]
    pub fn who<'a>(
        &self,
        actor: &'a str,
        conversation: Option<&'a str>,
        same_actor: &'a dyn Fn(&str, &str) -> bool,
    ) -> Who<'a> {
        let mine = self
            .peko
            .as_deref()
            .is_some_and(|me| super::owners::is_mine(me, actor, same_actor));
        Who {
            actor,
            conversation,
            mine,
            label: None,
            same_actor,
        }
    }

    /// The layers that name `who`, highest first (ADR-144 D4): their own
    /// cells, then their tags in rank order. `member` counts only in that
    /// group's turns, `mine` only for the owner's other pekos. Owner
    /// clearance is not a layer here: such actors have owner trust, and
    /// only resolve through this chain when a conversation caps them.
    #[must_use]
    pub fn chain(&self, who: &Who<'_>) -> Vec<(Selector, &Column)> {
        let mut chain = Vec::new();
        let own = self
            .actors
            .iter()
            .find(|(address, _)| address == who.actor || (who.same_actor)(address, who.actor));
        if let Some((address, column)) = own {
            chain.push((Selector::Actor(address.clone()), column));
            if column.whole {
                return chain;
            }
        }
        let carries = |label: &str| {
            who.label == Some(label) || own.is_some_and(|(_, c)| c.tags.iter().any(|t| t == label))
        };
        for name in self.ranked() {
            match name.as_str() {
                FACT_MEMBER => {
                    if let Some(conversation) = who.conversation {
                        if let Some((channel, column)) = self
                            .members
                            .iter()
                            .find(|(channel, _)| channel == conversation)
                        {
                            chain.push((Selector::Members(channel.clone()), column));
                        }
                    }
                }
                FACT_MINE => {
                    if who.mine {
                        if let Some(column) = &self.mine {
                            chain.push((Selector::Mine, column));
                        }
                    }
                }
                FACT_VISITOR => chain.push((Selector::Visitors, &self.visitors)),
                label => {
                    if carries(label) {
                        if let Some(column) = self.label(label) {
                            chain.push((Selector::Tag(label.to_string()), column));
                        }
                    }
                }
            }
        }
        chain
    }

    /// ADR-144 D8: whether turn hook `id`, bound `for` these tags, runs
    /// for `who`. The walk stops at the first layer that sets a
    /// `hook:<id>` cell (allow runs, anything else skips) or is a tag `for`
    /// names. With nothing matching, a hook with `for` does not run and
    /// one without does. The owner has only `owner`: a deny cell there
    /// skips it.
    #[must_use]
    pub fn hook_runs(
        &self,
        who: &Who<'_>,
        actor_is_owner: bool,
        id: &str,
        for_: &[String],
        now: DateTime<Utc>,
    ) -> bool {
        let key = format!("hook:{id}");
        let named = |name: &str| for_.iter().any(|f| f == name);
        if actor_is_owner {
            if let Some(rule) = self
                .owner
                .cells
                .get(&key)
                .filter(|r| r.holds(now, who.conversation))
            {
                return rule.cell == Cell::Allow;
            }
            return for_.is_empty() || named("owner");
        }
        for (selector, column) in self.chain(who) {
            if let Some(rule) = column
                .cells
                .get(&key)
                .filter(|r| r.holds(now, who.conversation))
            {
                return rule.cell == Cell::Allow;
            }
            let tagged = match &selector {
                Selector::Tag(t) => named(t),
                Selector::Visitors => named(FACT_VISITOR) || named("visitors"),
                Selector::Mine => named(FACT_MINE),
                Selector::Members(c) => named(FACT_MEMBER) || named(&format!("member:{c}")),
                Selector::Actor(a) => named(a),
                Selector::Owner => false,
            };
            if tagged {
                return true;
            }
        }
        for_.is_empty()
    }

    /// How `resource` resolves for `who`, layer by layer (ADR-144 D6): what
    /// each layer sets, and which one decided. `None` in `sets` passes.
    #[must_use]
    pub fn trace(
        &self,
        who: &Who<'_>,
        resource: &str,
        kind: Option<&str>,
        now: DateTime<Utc>,
    ) -> Vec<TraceStep> {
        let mut steps = Vec::new();
        let mut decided = false;
        for (selector, column) in self.chain(who) {
            let sets = std::iter::once(resource)
                .chain(kind)
                .find_map(|key| {
                    column
                        .cells
                        .get(key)
                        .filter(|r| r.holds(now, who.conversation))
                })
                .map(|r| r.cell);
            let decides = !decided && sets.is_some();
            decided |= decides;
            steps.push(TraceStep {
                layer: selector,
                sets,
                decided: decides,
                clearance: column.clearance.clone(),
            });
            if !decided && column.clearance.is_some() {
                break;
            }
        }
        steps
    }

    /// The cell `resource` resolves to for `who`, and the column that
    /// decided it. `kind` is the resource's kind cell (`Workflow` for
    /// `Workflow:triage`), tried after the exact one in each column; for a
    /// path, the row that covers it does ([`path_rows`]).
    /// `None` when no column names it: the caller applies `unlisted`.
    #[must_use]
    pub fn cell(
        &self,
        who: &Who<'_>,
        resource: &str,
        kind: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<(Cell, Selector)> {
        self.meets(who, now)
            .cell(resource, kind)
            .map(|(cell, from)| (cell, from.clone()))
    }

    /// What `who` meets now, to ask about many resources.
    #[must_use]
    pub fn meets<'a>(&'a self, who: &Who<'a>, now: DateTime<Utc>) -> Meets<'a> {
        Meets::new(self.chain(who), who.conversation, now)
    }

    /// The budget for `who`: the most specific column that names one
    /// (ADR-141 D8). The owner's column never has one.
    #[must_use]
    pub fn budget(&self, who: &Who<'_>) -> Option<Budget> {
        self.chain(who)
            .into_iter()
            .find_map(|(_, column)| column.budget)
    }

    /// The most specific `unlisted` setting for `who`; `deny` when none.
    #[must_use]
    pub fn unlisted(&self, who: &Who<'_>) -> Cell {
        self.chain(who)
            .into_iter()
            .find_map(|(_, column)| column.unlisted)
            .unwrap_or(Cell::Deny)
    }

    /// The most specific `unclear` setting for `who`; `deny` when none.
    #[must_use]
    pub fn unclear(&self, who: &Who<'_>) -> Cell {
        self.chain(who)
            .into_iter()
            .find_map(|(_, column)| column.unclear)
            .unwrap_or(Cell::Deny)
    }

    /// Whether `who` has owner clearance (ADR-134 D6, ADR-144 D4 rule
    /// 6): the highest of its layers that sets `clearance` says `owner`.
    /// A group's members never carry it.
    #[must_use]
    pub fn has_owner_clearance(&self, who: &Who<'_>) -> bool {
        owner_clearance(&self.chain(who))
    }

    /// The cap a conversation sets (D9).
    #[must_use]
    pub fn cap(&self, channel: &str) -> Cap {
        self.conversations
            .iter()
            .find(|(c, _)| c == channel)
            .map(|(_, cap)| *cap)
            .unwrap_or_default()
    }

    /// The columns a run with owner trust meets, highest first: the owner's
    /// own, or, for an actor with owner clearance, their layers down to the
    /// highest one that sets `clearance` (ADR-144 D4 rule 5: below it, the
    /// owner's column stands in).
    #[must_use]
    pub fn owner_layers(&self, actor_is_owner: bool, who: &Who<'_>) -> Vec<(Selector, &Column)> {
        if actor_is_owner {
            return vec![(Selector::Owner, &self.owner)];
        }
        let mut chain = self.chain(who);
        let own = cleared_layers(&chain).len();
        chain.truncate(own);
        chain
    }

    /// For a run with owner trust: the cell that refuses `resource`, if
    /// one does. The owner's own self-denies are `[owner]` cells; an
    /// actor with owner clearance is refused what its own column denies,
    /// and never holds `Access:set` (D7.4).
    #[must_use]
    pub fn owner_trust_denial(
        &self,
        actor_is_owner: bool,
        who: &Who<'_>,
        resource: &str,
        kind: Option<&str>,
        now: DateTime<Utc>,
    ) -> Option<(Cell, Selector)> {
        if !actor_is_owner && resource == "Access:set" {
            return Some((Cell::Deny, Selector::Actor(who.actor.to_string())));
        }
        let layers = self.owner_layers(actor_is_owner, who);
        first_cell(&layers, resource, kind, who.conversation, now)
            .filter(|(cell, _)| !cell.runs())
            .map(|(cell, from)| (cell, from.clone()))
    }

    /// What the owner meets in their own column.
    #[must_use]
    pub fn owner_meets<'a>(
        &'a self,
        conversation: Option<&'a str>,
        now: DateTime<Utc>,
    ) -> Meets<'a> {
        Meets::new(vec![(Selector::Owner, &self.owner)], conversation, now)
    }
}

/// The cell of the first of `layers` that names `resource`, or `kind`, the
/// whole it is a part of.
fn first_cell<'l>(
    layers: &'l [(Selector, &Column)],
    resource: &str,
    kind: Option<&str>,
    conversation: Option<&str>,
    now: DateTime<Utc>,
) -> Option<(Cell, &'l Selector)> {
    layers.iter().find_map(|(selector, column)| {
        std::iter::once(resource)
            .chain(kind)
            .filter_map(|key| column.cells.get(key))
            .find(|rule| rule.holds(now, conversation))
            .map(|rule| (rule.cell, selector))
    })
}

/// Whether an actor these layers name has the owner's clearance. A group's
/// members never carry it.
fn owner_clearance(layers: &[(Selector, &Column)]) -> bool {
    layers
        .iter()
        .filter(|(selector, _)| !matches!(selector, Selector::Members(_)))
        .find_map(|(_, column)| column.clearance.clone())
        == Some(Clearance::Owner)
}

/// The layers down to the highest one that sets `clearance`.
fn cleared_layers<'l, 'a>(layers: &'l [(Selector, &'a Column)]) -> &'l [(Selector, &'a Column)] {
    let at = layers.iter().position(|(_, c)| c.clearance.is_some());
    &layers[..at.map_or(layers.len(), |at| at + 1)]
}

/// The layers that name one actor in one place, and what they say at one
/// moment ([`Matrix::meets`]).
pub struct Meets<'a> {
    pub layers: Vec<(Selector, &'a Column)>,
    conversation: Option<&'a str>,
    now: DateTime<Utc>,
    /// The path rows in force.
    pub paths: Vec<PathRow>,
}

impl<'a> Meets<'a> {
    fn new(
        layers: Vec<(Selector, &'a Column)>,
        conversation: Option<&'a str>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            paths: path_rows::in_force(&layers, conversation, now),
            layers,
            conversation,
            now,
        }
    }

    /// See [`Matrix::cell`].
    #[must_use]
    pub fn cell(&self, resource: &str, kind: Option<&str>) -> Option<(Cell, &Selector)> {
        if let Some((write, path)) = path_rows::parse(resource) {
            return path_rows::deciding(&self.paths, Path::new(""), Path::new(path), write)
                .map(|(row, _)| (row.cell, &row.from));
        }
        first_cell(&self.layers, resource, kind, self.conversation, self.now)
    }

    /// Every row of the layers, highest first.
    pub fn keys(&self) -> impl Iterator<Item = &'a String> + '_ {
        self.layers
            .iter()
            .flat_map(|(_, column)| column.ordered().map(|(key, _)| key))
    }

    /// The highest layer's say in a setting.
    pub fn setting<T>(&self, of: impl Fn(&Column) -> Option<T>) -> Option<T> {
        self.layers.iter().find_map(|(_, column)| of(column))
    }

    /// The cell of the first column with a row for `key` itself, and how
    /// far down that column is.
    #[must_use]
    pub fn names(&self, key: &str) -> Option<(Cell, usize)> {
        self.layers
            .iter()
            .enumerate()
            .find_map(|(at, (_, column))| {
                let rule = column.cells.get(key)?;
                rule.holds(self.now, self.conversation)
                    .then_some((rule.cell, at))
            })
    }

    /// Whether the row for `key` itself, a part of a tool, is the one that
    /// decides it here and now, and lets it run. Not when a higher column's
    /// row for the whole tool decides instead, nor by a row that lapsed or
    /// is for another conversation.
    #[must_use]
    pub fn opens_by_name(&self, key: &str) -> bool {
        let kind = kind_of(key);
        let decides = self.layers.iter().find_map(|(_, column)| {
            std::iter::once(key)
                .chain(kind)
                .filter_map(|name| Some((name, column.cells.get(name)?)))
                .find(|(_, rule)| rule.holds(self.now, self.conversation))
        });
        decides.is_some_and(|(name, rule)| name == key && rule.cell.runs())
    }

    /// What a call no row names meets.
    #[must_use]
    pub fn unlisted(&self) -> Cell {
        self.setting(|c| c.unlisted).unwrap_or(Cell::Deny)
    }

    /// The cell that decides `resource`, else `unlisted`.
    #[must_use]
    pub fn listed(&self, resource: &str) -> Cell {
        self.cell(resource, kind_of(resource))
            .map_or_else(|| self.unlisted(), |(cell, _)| cell)
    }

    /// The path rows an actor with the owner's clearance meets with it.
    #[must_use]
    pub fn owner_paths(&self) -> Vec<PathRow> {
        path_rows::in_force(cleared_layers(&self.layers), self.conversation, self.now)
    }

    /// Whether the actor has the owner's clearance.
    #[must_use]
    pub fn cleared(&self) -> bool {
        owner_clearance(&self.layers)
    }

    /// With the owner's standing: everything the rows down to the clearance
    /// do not refuse.
    #[must_use]
    pub fn as_owner(&self, resource: &str) -> Cell {
        let cell = if let Some((write, path)) = path_rows::parse(resource) {
            path_rows::deciding(&self.owner_paths(), Path::new(""), Path::new(path), write)
                .map(|(row, _)| row.cell)
        } else {
            first_cell(
                cleared_layers(&self.layers),
                resource,
                kind_of(resource),
                self.conversation,
                self.now,
            )
            .map(|(cell, _)| cell)
        };
        cell.filter(|cell| !cell.runs()).unwrap_or(Cell::Allow)
    }
}

/// One layer of a resolution, as `Access show` explains it (ADR-144 D6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceStep {
    pub layer: Selector,
    /// The cell this layer sets for the resource, if any.
    pub sets: Option<Cell>,
    /// Whether this layer decided.
    pub decided: bool,
    /// The clearance it sets, which ends the walk when nothing above set
    /// the resource.
    pub clearance: Option<Clearance>,
}

/// The row for the whole that `resource` is a part of: `Workflow` for
/// `Workflow:triage`, `mcp:orders` for `mcp:orders/refund`. `None` for a
/// whole tool or server, a path and a conversation.
#[must_use]
pub fn kind_of(resource: &str) -> Option<&str> {
    match resource.split_once(':')? {
        ("read" | "write" | "post", _) => None,
        ("mcp", _) => resource.split_once('/').map(|(server, _)| server),
        (tool, _) => Some(tool),
    }
}

/// `mcp:<server>/<tool>` in the one form rows and calls are compared in. A
/// tool may be named as its server names it or as a call does
/// (`mcp__orders__refund`); a name calls cannot carry is kept as they
/// shorten it. With no tool after the `/` it is the server's row. Any other
/// resource is returned as it is.
#[must_use]
pub fn mcp_row(resource: &str) -> String {
    use crate::extensions::mcp::service::registered_name;
    let Some((server, tool)) = resource
        .strip_prefix("mcp:")
        .and_then(|rest| rest.split_once('/'))
    else {
        return resource.to_string();
    };
    if tool.is_empty() {
        return format!("mcp:{server}");
    }
    let prefix = format!("mcp__{server}__");
    let short = |called: &str| {
        called
            .strip_prefix(&prefix)
            .filter(|short| registered_name(server, short) == called)
            .map(str::to_string)
    };
    let shortened = tool.starts_with("mcp__")
        && tool.rsplit_once("__").is_some_and(|(_, digest)| {
            digest.len() == 20 && digest.bytes().all(|b| b.is_ascii_hexdigit())
        });
    let row = short(tool).unwrap_or_else(|| {
        if shortened {
            return tool.to_string();
        }
        let called = registered_name(server, tool);
        short(&called).unwrap_or(called)
    });
    format!("mcp:{server}/{row}")
}

/// The resources one call touches, each with its kind ([`kind_of`]): what
/// it uses, then the MCP server a call of the `MCP` tool names.
#[must_use]
pub fn resource_keys(
    tool: &str,
    mcp: Option<(&str, &str)>,
    params: &serde_json::Value,
) -> Vec<(String, Option<String>)> {
    let mut keys = Vec::new();
    if let Some((server, method)) = mcp {
        keys.push((
            mcp_row(&format!("mcp:{server}/{method}")),
            Some(format!("mcp:{server}")),
        ));
        return keys;
    }
    let part = match tool {
        "Workflow" => params["path"].as_str().map(|path| {
            // Trimmed as the tool trims it.
            std::path::Path::new(path.trim())
                .file_stem()
                .map_or_else(|| path.to_string(), |s| s.to_string_lossy().into_owned())
        }),
        "Skill" => params["name"].as_str().map(str::to_string),
        "Channel" | "Access" => params["action"].as_str().map(str::to_string),
        "Agent" if params["as_owner"].as_bool() == Some(true) => Some("as_owner".into()),
        _ => None,
    };
    if let Some(part) = part {
        keys.push((format!("{tool}:{part}"), Some(tool.to_string())));
    } else {
        keys.push((tool.to_string(), None));
    }
    if tool == "MCP" {
        if let Some(server) = params["server"].as_str() {
            keys.push((format!("mcp:{server}"), None));
        }
    }
    keys
}

/// Parse a matrix from `ACCESS.toml` text. `cleaned` checks and normalises
/// a workspace-relative path (`section`, `key`, `raw`); `own_base` checks an
/// `own` template. Both are the version-1 rules (ADR-113), passed in so the
/// two parsers agree.
pub fn parse(
    text: &str,
    clean: &dyn Fn(&str, &str, &str) -> Result<String, String>,
    own_base: &dyn Fn(&str, &str) -> Result<String, String>,
) -> Result<Matrix, String> {
    let doc: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let version = match doc.get("version") {
        None => 1,
        Some(toml::Value::Integer(2)) => 2,
        Some(toml::Value::Integer(3)) => 3,
        Some(other) => return Err(format!("`version` must be 2 or 3, got {other}")),
    };
    let allowed: &[&str] = if version == 1 {
        &["visitors", "contact"]
    } else {
        &[
            "version",
            "owner",
            "visitors",
            "actor",
            "contact",
            "members",
            "mine",
            "conversation",
            "tag",
            "rank",
        ]
    };
    for key in doc.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(format!("unknown section `{key}`"));
        }
        if version == 2 && matches!(key.as_str(), "tag" | "rank") {
            return Err(format!("`{key}` needs `version = 3` (tags, ADR-144)"));
        }
    }
    let mut matrix = Matrix {
        version,
        ..Matrix::default()
    };
    let table = |key: &str| doc.get(key).and_then(toml::Value::as_table);
    if let Some(visitors) = table("visitors") {
        matrix.visitors = column("[visitors]", visitors, version, clean, own_base)?;
    }
    // `[contact."…"]` (ADR-113): a column that replaces `[visitors]` whole.
    for (address, value) in table("contact").into_iter().flatten() {
        let section = format!("[contact.\"{address}\"]");
        let t = value
            .as_table()
            .ok_or_else(|| format!("{section} is not a table"))?;
        let mut col = column(&section, t, version, clean, own_base)?;
        col.whole = true;
        matrix.actors.push((address.clone(), col));
    }
    if version == 1 {
        return Ok(matrix);
    }
    if let Some(owner) = table("owner") {
        matrix.owner = column("[owner]", owner, 2, clean, own_base)?;
        if matrix.owner.clearance.is_some()
            || matrix.owner.unlisted.is_some()
            || matrix.owner.budget.is_some()
        {
            return Err("[owner] holds only cells (the owner's self-denies)".into());
        }
    }
    for (address, value) in table("actor").into_iter().flatten() {
        let section = format!("[actor.\"{address}\"]");
        let t = value
            .as_table()
            .ok_or_else(|| format!("{section} is not a table"))?;
        matrix
            .actors
            .push((address.clone(), column(&section, t, 2, clean, own_base)?));
    }
    for (channel, value) in table("members").into_iter().flatten() {
        let section = format!("[members.\"{channel}\"]");
        let t = value
            .as_table()
            .ok_or_else(|| format!("{section} is not a table"))?;
        let col = column(&section, t, 2, clean, own_base)?;
        if col.clearance == Some(Clearance::Owner) {
            return Err(format!(
                "{section}: a group's members cannot have owner clearance; name each actor"
            ));
        }
        matrix.members.push((channel.clone(), col));
    }
    if let Some(mine) = table("mine") {
        matrix.mine = Some(column("[mine]", mine, 2, clean, own_base)?);
    }
    for (channel, value) in table("conversation").into_iter().flatten() {
        let section = format!("[conversation.\"{channel}\"]");
        let t = value
            .as_table()
            .ok_or_else(|| format!("{section} is not a table"))?;
        let mut cap = Cap::Least;
        for (key, value) in t {
            match (key.as_str(), value.as_str()) {
                ("cap", Some("least")) => cap = Cap::Least,
                ("cap", Some("driver")) => cap = Cap::Driver,
                ("cap", _) => return Err(format!("{section}: `cap` is least or driver")),
                (other, _) => return Err(format!("{section}: unknown setting `{other}`")),
            }
        }
        matrix.conversations.push((channel.clone(), cap));
    }
    // ADR-144: labels, their rank, and who carries them.
    for (name, value) in table("tag").into_iter().flatten() {
        let section = format!("[tag.{name}]");
        check_label(name).map_err(|e| format!("{section}: {e}"))?;
        let t = value
            .as_table()
            .ok_or_else(|| format!("{section} is not a table"))?;
        matrix
            .labels
            .push((name.clone(), column(&section, t, 2, clean, own_base)?));
    }
    if let Some(rank) = doc.get("rank") {
        let items = rank
            .as_array()
            .ok_or("`rank` is a list of tags, highest first")?;
        for item in items {
            let name = item
                .as_str()
                .ok_or("`rank` is a list of tags, highest first")?;
            let known = matches!(name, FACT_MEMBER | FACT_MINE | FACT_VISITOR)
                || matrix.labels.iter().any(|(n, _)| n == name);
            if name == "owner" {
                return Err("`rank`: the owner is above every tag and is not ranked".into());
            }
            if !known {
                return Err(format!("`rank` names `{name}`, which is not a tag here"));
            }
            if matrix.rank.iter().any(|n| n == name) {
                return Err(format!("`rank` names `{name}` twice"));
            }
            matrix.rank.push(name.to_string());
        }
    }
    let sections = matrix
        .labels
        .iter()
        .map(|(n, c)| (format!("[tag.{n}]"), c))
        .chain(
            matrix
                .members
                .iter()
                .map(|(g, c)| (format!("[members.\"{g}\"]"), c)),
        )
        .chain(matrix.mine.iter().map(|c| ("[mine]".to_string(), c)))
        .chain(std::iter::once((
            "[visitors]".to_string(),
            &matrix.visitors,
        )))
        .chain(std::iter::once(("[owner]".to_string(), &matrix.owner)));
    for (section, column) in sections {
        if !column.tags.is_empty() {
            return Err(format!("{section}: only an actor carries `tags`"));
        }
    }
    for (address, column) in &matrix.actors {
        if !column.tags.is_empty() && matrix.version < 3 {
            return Err(format!(
                "[actor.\"{address}\"]: `tags` needs `version = 3` (ADR-144)"
            ));
        }
        for tag in &column.tags {
            if matrix.label(tag).is_none() {
                return Err(format!(
                    "[actor.\"{address}\"]: `{tag}` is not a tag here; make it with [tag.{tag}]"
                ));
            }
        }
    }
    Ok(matrix)
}

/// `new_visitors`: a count a day, as a number or as text (`300`,
/// `300/day`), since a setting set in words arrives as text.
pub fn parse_new_visitors_text(text: &str) -> Result<u32, String> {
    let count = text.trim().trim_end_matches("/day").trim();
    count
        .parse::<u32>()
        .ok()
        .filter(|n| *n >= 1)
        .ok_or_else(|| format!("`new_visitors` is how many a day, like 300 (not `{text}`)"))
}

fn parse_new_visitors(value: &toml::Value) -> Result<u32, String> {
    match value {
        toml::Value::Integer(n) => parse_new_visitors_text(&n.to_string()),
        toml::Value::String(s) => parse_new_visitors_text(s),
        _ => Err("`new_visitors` is how many a day, like 300".into()),
    }
}

fn column(
    section: &str,
    t: &toml::Table,
    version: u8,
    clean: &dyn Fn(&str, &str, &str) -> Result<String, String>,
    own_base: &dyn Fn(&str, &str) -> Result<String, String>,
) -> Result<Column, String> {
    let mut col = Column::default();
    for key in t.keys() {
        if !COLUMN_SETTINGS.contains(&key.as_str()) {
            return Err(format!("{section}: unknown setting `{key}`"));
        }
    }
    let list = |key: &str| -> Result<Vec<String>, String> {
        match t.get(key) {
            None => Ok(Vec::new()),
            Some(toml::Value::Array(items)) => items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| format!("{section}: `{key}` holds strings"))
                })
                .collect(),
            Some(_) => Err(format!("{section}: `{key}` is a list")),
        }
    };
    // A listed resource is today's "listed": it runs, and the reviewer
    // still looks at what it looks at (`review`). An explicit `allow` cell
    // skips the reviewer.
    let allow = CellRule::plain(Cell::Review);
    for tool in list("tools")? {
        col.set(tool, allow.clone());
    }
    for server in list("mcp")? {
        col.set(format!("mcp:{server}"), allow.clone());
    }
    for path in list("read")? {
        col.set(
            format!("read:{}", clean(section, "read", &path)?),
            allow.clone(),
        );
    }
    for path in list("write")? {
        col.set(
            format!("write:{}", clean(section, "write", &path)?),
            allow.clone(),
        );
    }
    if let Some(own) = t.get("own") {
        let own = own
            .as_str()
            .ok_or_else(|| format!("{section}: `own` is a string"))?;
        col.own_base = Some(own_base(section, own)?);
    }
    if let Some(bytes) = t.get("own_max_bytes") {
        let bytes = bytes
            .as_integer()
            .filter(|b| *b >= 0)
            .ok_or_else(|| format!("{section}: `own_max_bytes` is a number of bytes"))?;
        col.own_max_bytes = Some(u64::try_from(bytes).unwrap_or(0));
    }
    let setting_cell = |key: &str| -> Result<Option<Cell>, String> {
        t.get(key)
            .map(|v| {
                v.as_str()
                    .ok_or_else(|| format!("{section}: `{key}` is ask or deny"))
                    .and_then(|s| match Cell::parse(s)? {
                        c @ (Cell::Ask | Cell::Deny) => Ok(c),
                        _ => Err(format!("{section}: `{key}` is ask or deny")),
                    })
            })
            .transpose()
    };
    col.unlisted = setting_cell("unlisted")?;
    col.unclear = setting_cell("unclear")?;
    if let Some(ask) = t.get("ask_owner") {
        let ask = ask
            .as_bool()
            .ok_or_else(|| format!("{section}: `ask_owner` is true or false"))?;
        let cell = if ask { Cell::Ask } else { Cell::Deny };
        col.unlisted.get_or_insert(cell);
        col.unclear.get_or_insert(cell);
    }
    if let Some(budget) = t.get("budget") {
        if version == 1 {
            return Err(format!("{section}: `budget` needs `version = 2`"));
        }
        let text = budget
            .as_str()
            .ok_or_else(|| format!("{section}: `budget` is a string like \"1.50/day\""))?;
        col.budget = Some(Budget::parse(text).map_err(|e| format!("{section}: {e}"))?);
    }
    for key in WEB_SETTINGS {
        if !t.contains_key(*key) {
            continue;
        }
        if section != "[visitors]" {
            return Err(format!("{section}: `{key}` is set on [visitors]"));
        }
        if version == 1 {
            return Err(format!("{section}: `{key}` needs `version = 2`"));
        }
    }
    for origin in list("origins")? {
        let origin = check_origin(&origin).map_err(|e| format!("{section}: {e}"))?;
        if !col.origins.contains(&origin) {
            col.origins.push(origin);
        }
    }
    if let Some(greeting) = t.get("greeting") {
        let greeting = greeting
            .as_str()
            .map(str::trim)
            .filter(|g| g.chars().count() <= GREETING_MAX)
            .ok_or_else(|| {
                format!("{section}: `greeting` is text of at most {GREETING_MAX} characters")
            })?;
        col.greeting = (!greeting.is_empty()).then(|| greeting.to_string());
    }
    if let Some(budget) = t.get("budget_all") {
        let text = budget
            .as_str()
            .ok_or_else(|| format!("{section}: `budget_all` is a string like \"5.00/day\""))?;
        col.budget_all = Some(Budget::parse(text).map_err(|e| format!("{section}: {e}"))?);
    }
    if let Some(count) = t.get("new_visitors") {
        col.new_visitors = Some(parse_new_visitors(count).map_err(|e| format!("{section}: {e}"))?);
    }
    if let Some(anonymous) = t.get("anonymous") {
        col.anonymous = Some(
            anonymous
                .as_bool()
                .ok_or_else(|| format!("{section}: `anonymous` is true or false"))?,
        );
    }
    // One key, or several while the business rotates them.
    let identity_keys = match t.get("identity_key") {
        None => Vec::new(),
        Some(toml::Value::String(key)) => vec![key.clone()],
        Some(_) => list("identity_key")?,
    };
    for key in identity_keys {
        let key = check_identity_key(&key).map_err(|e| format!("{section}: {e}"))?;
        if !col.identity_keys.contains(&key) {
            col.identity_keys.push(key);
        }
    }
    for tag in list("tags")? {
        if version == 1 {
            return Err(format!("{section}: `tags` needs `version = 3`"));
        }
        if !col.tags.contains(&tag) {
            col.tags.push(tag);
        }
    }
    if let Some(clearance) = t.get("clearance") {
        if version == 1 {
            return Err(format!("{section}: `clearance` needs `version = 2`"));
        }
        col.clearance = Some(match clearance.as_str() {
            Some("owner") => Clearance::Owner,
            Some("visitors") => Clearance::Visitors,
            _ => return Err(format!("{section}: `clearance` is owner or visitors")),
        });
    }
    if let Some(cells) = t.get("cells") {
        if version == 1 {
            return Err(format!("{section}: `cells` needs `version = 2`"));
        }
        let cells = cells
            .as_table()
            .ok_or_else(|| format!("{section}: `cells` is a table"))?;
        let mut seen: Vec<String> = Vec::new();
        for (given, value) in cells {
            let resource = normalise_resource(section, given, clean)?;
            let rule = match value {
                toml::Value::String(s) => CellRule::plain(
                    Cell::parse(s).map_err(|e| format!("{section} `{resource}`: {e}"))?,
                ),
                toml::Value::Table(t) => {
                    let cell = t
                        .get("cell")
                        .and_then(toml::Value::as_str)
                        .ok_or_else(|| format!("{section} `{resource}`: needs `cell`"))?;
                    let until = t
                        .get("until")
                        .map(|v| {
                            v.as_str()
                                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                                .map(|d| d.with_timezone(&Utc))
                                .ok_or_else(|| {
                                    format!("{section} `{resource}`: `until` is an RFC 3339 time")
                                })
                        })
                        .transpose()?;
                    let in_ = match t.get("in") {
                        None => Vec::new(),
                        Some(toml::Value::Array(items)) => items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect(),
                        Some(_) => return Err(format!("{section} `{resource}`: `in` is a list")),
                    };
                    CellRule {
                        cell: Cell::parse(cell)
                            .map_err(|e| format!("{section} `{resource}`: {e}"))?,
                        until,
                        in_,
                    }
                }
                _ => {
                    return Err(format!(
                        "{section} `{resource}`: a cell is a string or a table"
                    ))
                }
            };
            // A cell replaces a list entry for the same row. Older versions
            // wrote a second spelling of a row beside the first, so `cells`
            // may hold both.
            let rule = match col.cells.get(&resource) {
                Some(other) if seen.contains(&resource) => other.stricter(&rule),
                _ => rule,
            };
            seen.push(resource.clone());
            col.set(resource, rule);
        }
    }
    Ok(col)
}

/// A cell key as stored: paths cleaned (`read:./public/` → `read:public`),
/// a tool of an MCP server as [`mcp_row`] has it.
fn normalise_resource(
    section: &str,
    resource: &str,
    clean: &dyn Fn(&str, &str, &str) -> Result<String, String>,
) -> Result<String, String> {
    for prefix in ["read", "write"] {
        if let Some(path) = resource.strip_prefix(&format!("{prefix}:")) {
            return Ok(format!("{prefix}:{}", clean(section, prefix, path)?));
        }
    }
    if resource.trim().is_empty() {
        return Err(format!("{section}: an empty resource"));
    }
    Ok(mcp_row(resource))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean(_: &str, _: &str, raw: &str) -> Result<String, String> {
        Ok(raw.trim_matches('/').to_string())
    }
    fn own(_: &str, raw: &str) -> Result<String, String> {
        Ok(raw.trim_end_matches("/{conversation}/").to_string())
    }
    fn same(a: &str, b: &str) -> bool {
        a == b
    }
    fn who<'a>(actor: &'a str, conversation: Option<&'a str>) -> Who<'a> {
        Who {
            actor,
            conversation,
            mine: false,
            label: None,
            same_actor: &same,
        }
    }

    const V2: &str = r#"
version = 2
[owner.cells]
"Computer" = "deny"
[visitors]
unlisted = "deny"
tools = ["Read", "ChannelSend"]
read = ["public/"]
[actor."principal:hub:lead"]
clearance = "owner"
[actor."principal:hub:lead".cells]
"Bash" = "deny"
[actor."user:hub:ana".cells]
"Workflow:triage" = "allow"
"Read" = { cell = "deny", in = ["dm_ana"] }
[members."group:support".cells]
"post:group:fixers" = "allow"
[conversation."group:fixers"]
cap = "driver"
"#;

    #[test]
    fn a_column_falls_through_cell_by_cell() {
        let m = parse(V2, &clean, &own).unwrap();
        let now = Utc::now();
        let ana = who("user:hub:ana", Some("dm_x"));
        assert_eq!(
            m.cell(&ana, "Workflow:triage", Some("Workflow"), now)
                .unwrap()
                .0,
            Cell::Allow
        );
        assert!(m
            .cell(&ana, "Workflow:other", Some("Workflow"), now)
            .is_none());
        // Her own column says nothing about ChannelSend: [visitors] decides.
        let (cell, from) = m.cell(&ana, "ChannelSend", None, now).unwrap();
        assert_eq!(
            (cell, from),
            (Cell::Review, Selector::Visitors),
            "a listed tool is reviewed as today"
        );
        // A cell held `in` one conversation only.
        assert_eq!(
            m.cell(&ana, "Read", None, now).unwrap().1,
            Selector::Visitors
        );
        let in_her_dm = who("user:hub:ana", Some("dm_ana"));
        assert_eq!(m.cell(&in_her_dm, "Read", None, now).unwrap().0, Cell::Deny);
    }

    #[test]
    fn members_hold_only_in_their_group() {
        let m = parse(V2, &clean, &own).unwrap();
        let now = Utc::now();
        let in_group = who("user:hub:bo", Some("group:support"));
        assert_eq!(
            m.cell(&in_group, "post:group:fixers", None, now).unwrap().0,
            Cell::Allow
        );
        let elsewhere = who("user:hub:bo", Some("dm_bo"));
        assert!(m.cell(&elsewhere, "post:group:fixers", None, now).is_none());
    }

    #[test]
    fn owner_clearance_caps_and_self_denies() {
        let m = parse(V2, &clean, &own).unwrap();
        let now = Utc::now();
        assert!(m.has_owner_clearance(&who("principal:hub:lead", None)));
        assert!(!m.has_owner_clearance(&who("user:hub:ana", None)));
        assert_eq!(m.cap("group:fixers"), Cap::Driver);
        assert_eq!(m.cap("group:other"), Cap::Least);
        let lead = who("principal:hub:lead", None);
        assert!(m
            .owner_trust_denial(false, &lead, "Bash", None, now)
            .is_some());
        assert!(m
            .owner_trust_denial(false, &lead, "Read", None, now)
            .is_none());
        assert!(
            m.owner_trust_denial(false, &lead, "Access:set", Some("Access"), now)
                .is_some(),
            "only the owner holds Access:set"
        );
        let owner = who("user:local:local", None);
        assert!(m
            .owner_trust_denial(true, &owner, "Computer", None, now)
            .is_some());
        assert!(m
            .owner_trust_denial(true, &owner, "Access:set", Some("Access"), now)
            .is_none());
    }

    #[test]
    fn version_one_contacts_replace_visitors_whole() {
        let v1 = "[visitors]\ntools = [\"Read\"]\n[contact.\"user:hub:x\"]\ntools = [\"Fetch\"]\nask_owner = true\n";
        let m = parse(v1, &clean, &own).unwrap();
        let now = Utc::now();
        let x = who("user:hub:x", None);
        assert!(
            m.cell(&x, "Read", None, now).is_none(),
            "a v1 section replaces [visitors]"
        );
        assert_eq!(m.cell(&x, "Fetch", None, now).unwrap().0, Cell::Review);
        assert_eq!(m.unlisted(&x), Cell::Ask);
        assert_eq!(m.unlisted(&who("user:hub:y", None)), Cell::Deny);
    }

    #[test]
    fn expired_cells_lapse_and_bad_files_are_refused() {
        let text = "version = 2\n[actor.\"user:hub:a\".cells]\n\"Read\" = { cell = \"allow\", until = \"2020-01-01T00:00:00Z\" }\n";
        let m = parse(text, &clean, &own).unwrap();
        assert!(m
            .cell(&who("user:hub:a", None), "Read", None, Utc::now())
            .is_none());
        for bad in [
            "version = 4",
            "version = 2\n[visitors]\nbogus = 1",
            "version = 2\n[members.\"g\"]\nclearance = \"owner\"",
            "version = 2\n[conversation.\"g\"]\ncap = \"all\"",
            "[visitors]\nclearance = \"owner\"",
            "version = 2\n[actor.\"a\".cells]\n\"Read\" = \"maybe\"",
        ] {
            assert!(parse(bad, &clean, &own).is_err(), "{bad}");
        }
    }

    #[test]
    fn calls_name_their_resources() {
        let keys = |tool, params: serde_json::Value| resource_keys(tool, None, &params);
        // Every spelling the tool takes for one file is one resource.
        for path in [
            "triage.py",
            "triage",
            " triage ",
            "workflows/triage.py",
            "workflows/triage",
            "/home/ada/workspace/workflows/triage.py",
        ] {
            assert_eq!(
                keys("Workflow", serde_json::json!({ "path": path }))[0].0,
                "Workflow:triage",
                "{path:?}"
            );
        }
        assert_eq!(
            keys("Channel", serde_json::json!({"action": "remove"}))[0].0,
            "Channel:remove"
        );
        assert_eq!(
            keys("Agent", serde_json::json!({"as_owner": true}))[0].0,
            "Agent:as_owner"
        );
        assert_eq!(
            keys("Read", serde_json::json!({}))[0],
            ("Read".into(), None)
        );
        assert_eq!(
            resource_keys("x", Some(("orders", "refund")), &serde_json::json!({}))[0],
            ("mcp:orders/refund".into(), Some("mcp:orders".into()))
        );
    }

    const V3: &str = r#"
version = 3
rank = ["lead", "probation", "customer", "member", "mine", "visitor"]
[tag.lead]
clearance = "owner"
[tag.lead.cells]
"Computer" = "deny"
[tag.probation.cells]
"Fetch" = "deny"
[tag.customer]
budget = "2/month"
[tag.customer.cells]
"Workflow:triage" = "allow"
"Fetch" = "allow"
[visitors]
unlisted = "deny"
[visitors.cells]
"Read" = "allow"
[actor."user:hub:ana"]
tags = ["customer", "probation"]
[actor."user:hub:bo"]
tags = ["customer"]
[actor."principal:hub:lead"]
tags = ["lead"]
[actor."principal:hub:lead".cells]
"Bash" = "ask"
"#;

    /// ADR-144 D4: the highest tag that sets a cell decides it, and only
    /// that cell; what it leaves alone falls through to the tags below.
    #[test]
    fn the_highest_tag_that_sets_a_cell_decides_it() {
        let m = parse(V3, &clean, &own).unwrap();
        let now = Utc::now();
        let ana = who("user:hub:ana", None);
        let bo = who("user:hub:bo", None);
        assert_eq!(
            m.cell(&ana, "Fetch", None, now),
            Some((Cell::Deny, Selector::Tag("probation".into())))
        );
        assert_eq!(
            m.cell(&bo, "Fetch", None, now),
            Some((Cell::Allow, Selector::Tag("customer".into())))
        );
        // Probation names only Fetch: the triage workflow still comes from
        // `customer`, and Read from visitors.
        assert_eq!(
            m.cell(&ana, "Workflow:triage", Some("Workflow"), now)
                .unwrap()
                .0,
            Cell::Allow
        );
        assert_eq!(
            m.cell(&ana, "Read", None, now).unwrap().1,
            Selector::Visitors
        );
        assert_eq!(m.budget(&ana).unwrap().to_string(), "2.00/month");
        // Moving probation under customer gives Ana her Fetch back.
        let mut moved = m.clone();
        moved.rank = vec!["lead".into(), "customer".into(), "probation".into()];
        assert_eq!(moved.cell(&ana, "Fetch", None, now).unwrap().0, Cell::Allow);
        let trace = m.trace(&ana, "Fetch", None, now);
        assert_eq!(
            trace
                .iter()
                .map(|s| (s.layer.layer(), s.sets, s.decided))
                .collect::<Vec<_>>(),
            vec![
                ("own cells".into(), None, false),
                ("probation".into(), Some(Cell::Deny), true),
                ("customer".into(), Some(Cell::Allow), false),
                ("visitor".into(), None, false),
            ]
        );
    }

    /// ADR-144 D4 rule 5: a tag's clearance makes its holder stand as the
    /// owner, but the layers above it still decide the cells they set.
    #[test]
    fn a_tags_clearance_loses_to_higher_cells() {
        let m = parse(V3, &clean, &own).unwrap();
        let now = Utc::now();
        let lead = who("principal:hub:lead", None);
        assert!(m.has_owner_clearance(&who("principal:hub:lead", None)));
        assert!(!m.has_owner_clearance(&who("user:hub:ana", None)));
        assert_eq!(
            m.owner_trust_denial(false, &lead, "Bash", None, now),
            Some((Cell::Ask, Selector::Actor("principal:hub:lead".into())))
        );
        assert_eq!(
            m.owner_trust_denial(false, &lead, "Computer", None, now),
            Some((Cell::Deny, Selector::Tag("lead".into())))
        );
        // Nothing above the clearance names Fetch: the owner's column
        // stands in, so nothing refuses it.
        assert_eq!(m.owner_trust_denial(false, &lead, "Fetch", None, now), None);
        let trace = m.trace(&lead, "Fetch", None, now);
        assert_eq!(trace.len(), 2, "the walk ends at the clearance");
    }

    /// ADR-144 D3: with no rank written, labels sit above the facts in
    /// file order, so a file with no labels resolves as ADR-134 D6 does.
    #[test]
    fn the_default_rank_keeps_the_old_order() {
        let m = parse(V2, &clean, &own).unwrap();
        assert_eq!(m.ranked(), vec!["member", "mine", "visitor"]);
        let text = "version = 3\n[tag.b]\n[tag.a]\nrank = [\"visitor\"]\n";
        // `rank` after a table belongs to it; write it at the top.
        assert!(parse(text, &clean, &own).is_err());
        let text = "version = 3\nrank = [\"visitor\", \"a\"]\n[tag.b]\n[tag.a]\n";
        let m = parse(text, &clean, &own).unwrap();
        assert_eq!(m.ranked(), vec!["visitor", "a", "b", "member", "mine"]);
    }

    #[test]
    fn tags_are_checked_when_read() {
        for (text, why) in [
            ("version = 2\n[tag.a]\n", "tags need version 3"),
            (
                "version = 3\n[actor.\"user:hub:x\"]\ntags = [\"nope\"]\n",
                "an unknown tag",
            ),
            ("version = 3\n[tag.owner]\n", "a fact's name"),
            ("version = 3\n[tag.Customer]\n", "not lowercase"),
            ("version = 3\nrank = [\"owner\"]\n", "the owner ranked"),
            ("version = 3\nrank = [\"x\"]\n", "an unknown tag ranked"),
            (
                "version = 3\n[visitors]\ntags = [\"a\"]\n[tag.a]\n",
                "tags on a fact",
            ),
        ] {
            assert!(parse(text, &clean, &own).is_err(), "{why}");
        }
    }
}
