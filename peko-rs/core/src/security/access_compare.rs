//! What two versions of `ACCESS.toml` let people do, compared: whom the
//! later one gives more, and what (ADR-134 D11).
//!
//! Someone's reach differs by conversation and by time, so every question
//! here is asked in each conversation a row names, outside all of them, and
//! at each time to come when a row ends. A path is asked about where it
//! leads on disk.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::access_edit::{Change, Target};
use super::floor;
use super::matrix::{
    kind_of, Budget, Cap, Cell, Column, Matrix, Meets, Selector, Who, ANYONE, DEFAULT_BUDGET_ALL,
    DEFAULT_BUDGET_ALL_TOKENS, DEFAULT_NEW_VISITORS, DEFAULT_WEB_VISITOR_BUDGET,
    DEFAULT_WEB_VISITOR_BUDGET_TOKENS,
};
use super::path_rows::{self, PathRow};

/// Where the paths of some rows are: by name, and where a link there leads.
/// Looked up once, since the same rows are asked about many times.
pub(super) struct Ground {
    workspace: PathBuf,
    places: HashMap<String, [PathBuf; 2]>,
}

impl Ground {
    /// For the path rows of `matrices`, in the workspace the first that
    /// knows one has.
    pub(super) fn of(matrices: &[&Matrix]) -> Self {
        let workspace = matrices.iter().find_map(|m| m.workspace.as_deref());
        let mut ground = Self {
            workspace: workspace.map(floor::resolve).unwrap_or_default(),
            places: HashMap::new(),
        };
        for matrix in matrices {
            for key in matrix.columns().flat_map(|column| column.cells.keys()) {
                if let Some((_, path)) = path_rows::parse(key) {
                    ground.add(path);
                }
            }
        }
        ground
    }

    pub(super) fn add(&mut self, path: &str) {
        if !self.places.contains_key(path) {
            let named = self.workspace.join(path);
            let leads = if self.workspace.as_os_str().is_empty() {
                named.clone()
            } else {
                floor::resolve(&named)
            };
            // The place a link leads to has a name of its own.
            if let Some(real) = self.path_of(&leads).filter(|_| leads != named) {
                let there = || [leads.clone(), leads.clone()];
                self.places.entry(real).or_insert_with(there);
            }
            self.places.insert(path.to_string(), [named, leads]);
        }
    }

    /// `path` by its name.
    pub(super) fn named(&self, path: &str) -> &Path {
        &self.places[path][0]
    }

    /// Where `path` leads.
    pub(super) fn leads(&self, path: &str) -> &Path {
        &self.places[path][1]
    }

    /// `target` as a row names it. `None` outside the workspace.
    pub(super) fn path_of(&self, target: &Path) -> Option<String> {
        let inside = target.strip_prefix(&self.workspace).ok()?;
        Some(inside.to_string_lossy().replace('\\', "/"))
    }

    /// Where `row` holds.
    pub(super) fn place(&self, row: &PathRow) -> &Path {
        let [named, leads] = &self.places[&row.path];
        if row.cell.runs() {
            named
        } else {
            leads
        }
    }

    /// The row that decides reading (or writing) `target`.
    pub(super) fn deciding<'a>(
        &'a self,
        rows: &'a [PathRow],
        target: &Path,
        write: bool,
    ) -> Option<&'a PathRow> {
        path_rows::deciding_at(rows, &|row| Cow::Borrowed(self.place(row)), target, write)
            .map(|(row, _)| row)
    }
}

/// The conversations rows of `matrices` hold in, `None` for all others.
pub(super) fn places(matrices: &[&Matrix]) -> Vec<Option<String>> {
    let mut places = vec![None];
    for m in matrices {
        places.extend(m.members.iter().map(|(group, _)| Some(group.clone())));
        let rules = m.columns().flat_map(|c| c.cells.values());
        places.extend(rules.flat_map(|rule| rule.in_.iter().cloned().map(Some)));
    }
    places.sort();
    places.dedup();
    places
}

/// The times to come when a row of `layers` ends.
pub(super) fn lapses<'a>(
    layers: &'a [(Selector, &'a Column)],
) -> impl Iterator<Item = DateTime<Utc>> + 'a {
    let now = Utc::now();
    layers
        .iter()
        .flat_map(|(_, column)| column.cells.values())
        .filter_map(move |rule| rule.until.filter(|until| *until > now))
}

/// What a change does to someone's reach (D10, D11).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Assessment {
    /// It gives someone other than the owner more than they had, or the
    /// owner's own runs what the owner had turned off.
    pub widening: bool,
    /// Risk lines, written by the runtime: a change with any waits for
    /// the owner's Confirm.
    pub risks: Vec<String>,
    /// Rows a change opens beside the one it names: a folder given in a
    /// higher column gives the file a lower one kept back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub also: Vec<String>,
}

/// Resources a non-owner reaching would make a risk line (the old floor,
/// and what runs code as the computer's user).
pub(super) fn risk_of(resource: &str) -> Option<&'static str> {
    Some(match resource {
        "Bash" => "run commands on this computer, as you",
        "Computer" => "use your screen, mouse and keyboard",
        "Browser" => "use this peko's signed-in browser",
        "Secret" => "ask you for secrets",
        "Plan" | "Changes" => "change your plans and undo your work",
        "Agent:as_owner" => "hand you tasks that run as you",
        r if r.starts_with("Skill:") => "run a skill's commands on this computer, as you",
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

/// The risk line of the owner's clearance given to `who`.
fn clearance_risk(who: &str) -> String {
    format!(
        "{who} can now do everything you can on this peko: run commands on this computer, read \
         its conversations with you, and change these rules and the record of what it did. \
         Anyone who can talk to {who} can steer that."
    )
}

/// Judge a change by what it does (ADR-134 D11, ADR-144 D5): what everyone
/// reaches with `after` that they did not with `before`. `changes` are what
/// the owner asked for, to say which other rows open with them.
#[must_use]
pub fn judge(
    before: &Matrix,
    after: &Matrix,
    changes: &[Change],
    name: &dyn Fn(&Target) -> String,
    same_actor: &dyn Fn(&str, &str) -> bool,
) -> Assessment {
    let [before, after] = &one_column_each(before, after, same_actor);
    let mut out = Assessment {
        widening: !back_on(before, after).is_empty(),
        ..Assessment::default()
    };
    let risk = |out: &mut Assessment, line: String| {
        if !out.risks.contains(&line) {
            out.risks.push(line);
        }
    };
    let part_given = |key: &str| {
        changes.iter().any(|change| match change {
            Change::Cell {
                resource,
                cell: Some(cell),
                ..
            } => cell.runs() && key != resource && part_of(resource, key),
            _ => false,
        })
    };
    for (target, gain) in gains(before, after) {
        out.widening = true;
        let who = name(&target);
        match gain {
            Gain::Clearance => {
                // Of a label, with how many carry it.
                let who = match &target {
                    Target::Tag(tag) => format!("{who} ({} now)", after.holders(tag).len()),
                    _ => who,
                };
                risk(&mut out, clearance_risk(&who));
            }
            Gain::Row { key, was, now } if now.runs() && !was.runs() => {
                let kept = before.columns().any(|c| c.cells.contains_key(&key));
                if kept && part_given(&key) && !out.also.contains(&key) {
                    out.also.push(key.clone());
                }
                // A skill's commands are a gain of their own.
                let risky = risk_of(&key).filter(|_| kind_of(&key) != Some("Skill"));
                if let Some(what) = risky {
                    risk(
                        &mut out,
                        format!("Anyone who can talk to {who} can now {what}."),
                    );
                }
            }
            Gain::Commands(key) => {
                if let Some(what) = risk_of(&key) {
                    risk(
                        &mut out,
                        format!("Anyone who can talk to {who} can now {what}."),
                    );
                }
            }
            Gain::Row { .. } | Gain::Hook(_) | Gain::Budget(_) | Gain::Asks | Gain::Folder => {}
        }
    }
    for opening in openings(before, after) {
        out.widening = true;
        match opening {
            Opening::Uncapped(channel) => {
                let who = name(&Target::Conversation(channel));
                risk(
                    &mut out,
                    format!(
                        "In {who}, each turn gets the standing of whoever started it, so \
                         whatever any member writes there can reach a turn with that standing."
                    ),
                );
            }
            Opening::Websites(new) => risk(
                &mut out,
                format!(
                    "Anyone on the internet who opens {} can talk to this peko, with what \
                     visitors reach here, and every reply is your money up to the budgets.",
                    new.join(" or ")
                ),
            ),
            Opening::Strangers | Opening::Key(_) | Opening::Limit(_) => {}
        }
    }
    out
}

/// `before` and `after` with the one column of each actor that is in force,
/// the first for them, under one address in both.
fn one_column_each(
    before: &Matrix,
    after: &Matrix,
    same_actor: &dyn Fn(&str, &str) -> bool,
) -> [Matrix; 2] {
    let mut known: Vec<String> = Vec::new();
    [before, after].map(|matrix| {
        let mut matrix = matrix.clone();
        let mut seen: Vec<String> = Vec::new();
        matrix.actors.retain_mut(|(address, _)| {
            match known
                .iter()
                .find(|k| *k == address || same_actor(k, address))
            {
                Some(name) => *address = name.clone(),
                None => known.push(address.clone()),
            }
            let first = !seen.contains(address);
            seen.push(address.clone());
            first
        });
        matrix
    })
}

/// Whether the row `key` is for a part of `whole`, or a path in it.
fn part_of(whole: &str, key: &str) -> bool {
    match (path_rows::parse(whole), path_rows::parse(key)) {
        (Some((_, folder)), Some((_, path))) => {
            path_rows::covers(Path::new(folder), Path::new(path)).is_some()
        }
        (None, None) => kind_of(key) == Some(whole),
        _ => false,
    }
}

/// Something an actor has under one matrix and not under another.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Gain {
    Clearance,
    /// A higher budget, or none any more.
    Budget(Option<Budget>),
    /// Its requests reach the owner.
    Asks,
    /// Its conversations have a folder, or another one.
    Folder,
    /// A hook that ran for it does not, or the other way round. It may hold
    /// their posts or act for them, so neither is less than the other.
    Hook(String),
    /// The command lines of the skill this row names
    /// ([`Meets::opens_by_name`]): it could be read before, or not.
    Commands(String),
    Row {
        key: String,
        was: Cell,
        now: Cell,
    },
}

/// Something that is opened to everyone, or in a whole conversation.
enum Opening {
    /// Websites whose visitors reach the peko (ADR-146 D2).
    Websites(Vec<String>),
    /// Someone the website does not name may chat.
    Strangers,
    /// Whoever holds a new identity key can say any visitor is any of the
    /// business's customers.
    Key(String),
    /// A limit on all visitors together, raised.
    Limit(String),
    /// Turns in a conversation have the standing of whoever started them.
    Uncapped(String),
}

fn openings(before: &Matrix, after: &Matrix) -> Vec<Opening> {
    let mut out = Vec::new();
    let (was, now) = (&before.visitors, &after.visitors);
    let new = |old: &[String], new: &[String]| -> Vec<String> {
        new.iter().filter(|x| !old.contains(x)).cloned().collect()
    };
    let sites = new(&was.origins, &now.origins);
    let strangers = |c: &Column| !c.origins.is_empty() && c.anonymous != Some(false);
    if sites.is_empty() && strangers(now) && !strangers(was) {
        out.push(Opening::Strangers);
    }
    if !sites.is_empty() {
        out.push(Opening::Websites(sites));
    }
    let keys = new(&was.identity_keys, &now.identity_keys);
    out.extend(keys.into_iter().map(Opening::Key));
    // It is for website visitors.
    let budgets = [DEFAULT_BUDGET_ALL, DEFAULT_BUDGET_ALL_TOKENS];
    if !now.origins.is_empty() && raised(was.budget_all, now.budget_all, Some(&budgets)) {
        let words = now.budget_all.map_or("the default".into(), Budget::words);
        out.push(Opening::Limit(format!(
            "all visitors together may spend {words}"
        )));
    }
    let [old, count] = [was, now].map(|c| c.new_visitors.unwrap_or(DEFAULT_NEW_VISITORS));
    if count > old {
        out.push(Opening::Limit(format!(
            "{count} new website visitors a day"
        )));
    }
    for (channel, cap) in &after.conversations {
        if *cap == Cap::Driver && before.cap(channel) != Cap::Driver {
            out.push(Opening::Uncapped(channel.clone()));
        }
    }
    out
}

/// Whether the later of two budgets may let someone spend more. Where none
/// is set the `default` holds, in dollars and in tokens, else nothing does;
/// one that is set replaces both.
fn raised(was: Option<Budget>, now: Option<Budget>, default: Option<&[Budget]>) -> bool {
    let usual = |like: Budget| {
        default?
            .iter()
            .copied()
            .find(|d| d.in_tokens() == like.in_tokens())
    };
    match (was, now) {
        (None, None) => false,
        (Some(was), None) => usual(was).is_none_or(|usual| usual.exceeds(was)),
        (None, Some(_)) => default.is_some(),
        (Some(was), Some(now)) => now.exceeds(was),
    }
}

/// What an actor meets in one place at one time.
struct Standing<'a> {
    meets: Meets<'a>,
    /// The path rows it meets with the owner's clearance, if it has it.
    cleared: Option<Vec<PathRow>>,
}

impl<'a> Standing<'a> {
    fn new(meets: Meets<'a>) -> Self {
        Self {
            cleared: meets.cleared().then(|| meets.owner_paths()),
            meets,
        }
    }

    /// Reading (or writing) `target`: with the actor's own standing, and
    /// where a conversation's cap takes the owner's clearance away.
    fn path(&self, ground: &Ground, target: &Path, write: bool) -> [Cell; 2] {
        // Only a write can be proposed.
        let cell = |rows| {
            let row = ground.deciding(rows, target, write)?;
            Some(if write { row.cell } else { settled(row.cell) })
        };
        let listed = cell(&self.meets.paths).unwrap_or_else(|| self.meets.unlisted());
        let own = match &self.cleared {
            Some(rows) => cell(rows)
                .filter(|cell| !cell.runs())
                .unwrap_or(Cell::Allow),
            None => listed,
        };
        [own, listed]
    }

    /// Using `resource`, in the same two ways; and, for an MCP server, the
    /// same for the `MCP` tool's calls that name it, which need the tool's
    /// row and meet the server's where there is one.
    fn uses(&self, resource: &str) -> [Cell; 4] {
        let meets = &self.meets;
        let of = |resource: &str| {
            let listed = meets.listed(resource);
            let own = if self.cleared.is_some() {
                meets.as_owner(resource)
            } else {
                listed
            };
            [settled(own), settled(listed)]
        };
        let [own, listed] = of(resource);
        if !resource.starts_with("mcp:") || kind_of(resource).is_some() {
            return [own, listed, own, listed];
        }
        let [tool, tool_listed] = of("MCP");
        let named = meets
            .cell(resource, None)
            .map_or(tool_listed, |(cell, _)| settled(cell).min(tool_listed));
        let named_own = if self.cleared.is_some() {
            own.min(tool)
        } else {
            named
        };
        [own, listed, named_own, named]
    }
}

/// `propose` for a call that is no write: refused, as by `deny`.
fn settled(cell: Cell) -> Cell {
    if cell == Cell::Propose {
        Cell::Deny
    } else {
        cell
    }
}

/// What `after` gives anyone but the owner that `before` did not, by what
/// each resource resolves to. Said of everyone it holds for where a column
/// gives it to all of them, else of each actor.
fn gains(before: &Matrix, after: &Matrix) -> Vec<(Target, Gain)> {
    let same = |a: &str, b: &str| a == b;
    let ground = Ground::of(&[before, after]);
    let mut actors: Vec<&String> = Vec::new();
    for (actor, _) in before.actors.iter().chain(&after.actors) {
        actors.push(actor);
    }
    actors.sort();
    actors.dedup();
    // A label no one carries is asked about by itself: whoever is given it
    // later has what it says then. One that is carried is asked about in
    // those who carry it, and by itself only for the owner's clearance.
    let mut labels: Vec<&String> = Vec::new();
    for (label, _) in before.labels.iter().chain(&after.labels) {
        labels.push(label);
    }
    labels.sort();
    labels.dedup();
    let mut out: Vec<(Target, Gain)> = Vec::new();
    for place in &places(&[before, after]) {
        let place = place.as_deref();
        let members = place
            .filter(|p| {
                [before, after]
                    .iter()
                    .any(|m| m.members.iter().any(|(g, _)| g == p))
            })
            .map(|group| Target::Members(group.to_string()));
        let anyone = members.clone().unwrap_or(Target::Visitors);
        let mut people = vec![
            (anyone, before.who(ANYONE, place, &same)),
            (Target::Mine, Who::any_own_peko(place, &same)),
        ];
        for label in &labels {
            let who = Who::anyone_tagged(label, place, &same);
            people.push((Target::Tag((*label).clone()), who));
        }
        for actor in &actors {
            let who = || before.who(actor, place, &same);
            let target = || Target::Actor((*actor).clone());
            people.push((target(), who()));
            // Which peko is the owner's is asked by address here, and may
            // be known by another one.
            if actor.starts_with("principal:") && !who().is_mine() {
                people.push((target(), who().as_own_peko()));
            }
        }
        for (target, who) in people {
            let meets = |at| [before, after].map(|m| Standing::new(m.meets(&who, at)));
            let [had, has] = meets(Utc::now());
            if had.meets.layers == has.meets.layers {
                continue;
            }
            // Those whose gains are this one's too.
            let mut groups = vec![Target::Visitors];
            groups.extend(members.clone());
            groups.extend(who.is_mine().then_some(Target::Mine));
            let carried = matches!(&target, Target::Tag(tag) if !after.holders(tag).is_empty());
            let mut note = |gain: Gain| {
                if carried && gain != Gain::Clearance {
                    return;
                }
                let said =
                    |(t, g): &(Target, Gain)| *g == gain && (*t == target || groups.contains(t));
                if !out.iter().any(said) {
                    out.push((target.clone(), gain));
                }
            };
            if has.cleared.is_some() && had.cleared.is_none() {
                note(Gain::Clearance);
                continue;
            }
            // A website's visitors have a budget when no one set one.
            let defaults = [
                DEFAULT_WEB_VISITOR_BUDGET,
                DEFAULT_WEB_VISITOR_BUDGET_TOKENS,
            ];
            let budget = |s: &Standing<'_>| s.meets.setting(|c| c.budget);
            let (was, now) = (budget(&had), budget(&has));
            let web = !after.visitors.origins.is_empty()
                && !who.is_mine()
                && (who.actor == ANYONE || who.actor.starts_with("visitor:"));
            if raised(was, now, None) || web && raised(was, now, Some(&defaults)) {
                note(Gain::Budget(now));
            }
            let asks = |of: fn(&Column) -> Option<Cell>| {
                [&had, &has].map(|s| s.meets.setting(of).unwrap_or(Cell::Deny))
            };
            if [asks(|c| c.unlisted), asks(|c| c.unclear)]
                .iter()
                .any(|[was, now]| now > was)
            {
                note(Gain::Asks);
            }
            let [was, now] = [&had, &has].map(|s| s.meets.setting(|c| c.own_base.clone()));
            if now.is_some() && now != was {
                note(Gain::Folder);
            }
            let mut times: Vec<_> = lapses(&had.meets.layers)
                .chain(lapses(&has.meets.layers))
                .collect();
            times.sort();
            times.dedup();
            // Only the owner holds `Access:set`, whatever a row says.
            let rows = had.meets.keys().chain(has.meets.keys());
            let mut keys: Vec<&String> = rows.filter(|k| *k != "Access:set").collect();
            keys.sort();
            keys.dedup();
            let mut moments = vec![[had, has]];
            moments.extend(times.into_iter().map(meets));
            let (hooks, keys): (Vec<_>, Vec<_>) = keys.into_iter().partition(|k| is_hook(k));
            for key in hooks {
                let differs = |[had, has]: &[Standing<'_>; 2]| {
                    hook_row(&had.meets, key) != hook_row(&has.meets, key)
                };
                if moments.iter().any(differs) {
                    note(Gain::Hook(key.clone()));
                }
            }
            for key in keys.iter().filter(|k| kind_of(k) == Some("Skill")) {
                let opened = |[had, has]: &[Standing<'_>; 2]| {
                    has.meets.opens_by_name(key) && !had.meets.opens_by_name(key)
                };
                if moments.iter().any(opened) {
                    note(Gain::Commands((*key).clone()));
                }
            }
            let mut gained = |key: String, of: &dyn Fn(&Standing<'_>) -> [Cell; 4]| {
                let more = moments.iter().flat_map(|[had, has]| {
                    let both = of(had).into_iter().zip(of(has));
                    both.filter(|(was, now)| now > was).collect::<Vec<_>>()
                });
                // What it comes to at most.
                if let Some((was, now)) =
                    more.max_by_key(|(was, now)| (now.runs() && !was.runs(), *now))
                {
                    note(Gain::Row { key, was, now });
                }
            };
            for key in keys {
                let Some((_, path)) = path_rows::parse(key) else {
                    gained(key.clone(), &|s| s.uses(key));
                    continue;
                };
                // A `read:` row can hold for writing, and a `write:` row for
                // reading.
                let target = ground.leads(path);
                for (kind, write) in [("read", false), ("write", true)] {
                    gained(format!("{kind}:{path}"), &|s| {
                        let [own, listed] = s.path(&ground, target, write);
                        [own, listed, own, listed]
                    });
                }
            }
        }
    }
    out
}

fn is_hook(key: &str) -> bool {
    key.starts_with("hook:")
}

/// Whether the hook of the row `key` runs, where a row says so.
fn hook_row(meets: &Meets<'_>, key: &str) -> Option<bool> {
    meets.names(key).map(|(cell, _)| cell == Cell::Allow)
}

/// The rows of the owner's own column that kept something back which
/// `after` does not, and those of hooks that ran and do not, or the other
/// way round.
fn back_on(before: &Matrix, after: &Matrix) -> Vec<String> {
    let both = [before, after];
    let ground = Ground::of(&both);
    let owner = both.map(|m| (Selector::Owner, &m.owner));
    let mut times = vec![Utc::now()];
    times.extend(lapses(&owner));
    let mut keys: Vec<&String> = both.iter().flat_map(|m| m.owner.cells.keys()).collect();
    keys.sort();
    keys.dedup();
    let mut out: Vec<String> = Vec::new();
    for place in places(&both) {
        for at in &times {
            let [had, has] = both.map(|m| m.owner_meets(place.as_deref(), *at));
            let mut note = |row: String, back: bool| {
                if back && !out.contains(&row) {
                    out.push(row);
                }
            };
            for key in &keys {
                if is_hook(key) {
                    note((*key).clone(), hook_row(&had, key) != hook_row(&has, key));
                } else if let Some((_, path)) = path_rows::parse(key) {
                    for (kind, write) in [("read", false), ("write", true)] {
                        let off = |meets: &Meets<'_>| {
                            ground
                                .deciding(&meets.paths, ground.leads(path), write)
                                .is_some_and(|row| !row.cell.runs())
                        };
                        note(format!("{kind}:{path}"), off(&had) && !off(&has));
                    }
                } else {
                    let on = |meets: &Meets<'_>| meets.as_owner(key).runs();
                    note((*key).clone(), !on(&had) && on(&has));
                }
            }
        }
    }
    out
}

/// Where `after` gives more than `before`: someone other than the owner,
/// or the owner what they had turned off.
#[must_use]
pub fn widenings(
    before: &Matrix,
    after: &Matrix,
    same_actor: &dyn Fn(&str, &str) -> bool,
) -> Vec<String> {
    let [before, after] = &one_column_each(before, after, same_actor);
    let mut out: Vec<String> = Vec::new();
    for (target, gain) in gains(before, after) {
        let who = target.describe();
        let line = match gain {
            Gain::Clearance => format!("{who} (owner clearance)"),
            Gain::Budget(None) => format!("{who}: no budget"),
            Gain::Budget(Some(budget)) => format!("{who}: a budget of {}", budget.words()),
            Gain::Asks => format!("{who}: requests reach you"),
            Gain::Folder => format!("{who}: a folder for each conversation"),
            Gain::Hook(key) => format!("{who}: whether `{key}` runs"),
            Gain::Commands(key) => format!("{who}: the commands of `{key}`"),
            Gain::Row { key, now, .. } => format!("{who}: `{key}` {}", now.as_str()),
        };
        // `read:` and `write:` rows of one path name each other's.
        if !out.contains(&line) {
            out.push(line);
        }
    }
    for opening in openings(before, after) {
        match opening {
            Opening::Websites(new) => out.extend(
                new.iter()
                    .map(|site| format!("anyone who opens {site} can talk to this peko")),
            ),
            Opening::Strangers => {
                out.push(
                    "anyone who opens a listed website can talk to this peko, signed in or not"
                        .into(),
                );
            }
            Opening::Key(key) => out.push(format!(
                "whoever holds identity key {}… can name any visitor as any customer",
                key.chars().take(8).collect::<String>()
            )),
            Opening::Limit(what) => out.push(what),
            Opening::Uncapped(channel) => out.push(format!("{channel} (uncapped)")),
        }
    }
    out.extend(back_on(before, after).into_iter().map(|row| {
        if is_hook(&row) {
            format!("you: whether `{row}` runs")
        } else {
            format!("you: `{row}` back on")
        }
    }));
    out
}
