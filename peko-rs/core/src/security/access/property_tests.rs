//! Generated checks of what changing `ACCESS.toml` does to people: many
//! small files, each decided by the functions the dispatcher decides calls
//! with. A failure prints the file and the call.

use std::path::Path;

use chrono::{DateTime, Utc};

use super::*;
use crate::security::access_edit::{self, Change, Target};
use crate::security::matrix::{kind_of, Budget, Cap, Selector, ANYONE};

const ANA: &str = "user:hub:ana";
const BO: &str = "user:hub:bo";
/// The same person's other address.
const BO_HERE: &str = "user:local:bo";
/// One of the owner's other pekos that no column names.
const MINE: &str = "mine";
/// Someone no column names who carries the tag `t`.
const TAGGED: &str = "tagged";
const PEOPLE: &[&str] = &[ANA, BO, ANYONE, MINE, TAGGED];
/// `g3` is a conversation no row names.
const PLACES: &[Option<&str>] = &[None, Some("g1"), Some("g2"), Some("g3")];
const ENDS: &[&str] = &[
    "2020-01-01T00:00:00Z",
    "2098-01-01T00:00:00Z",
    "2099-01-01T00:00:00Z",
];
const PATHS: &[&str] = &["docs", "docs/a", "docs/a/p.md", "docs/b.md", "notes"];
const HOOK: &str = "hook:guard";
const TOOLS: &[&str] = &[
    "Fetch",
    "Workflow",
    "Workflow:a",
    "Workflow:b",
    "MCP",
    "mcp:orders",
    "mcp:orders/refund",
];

/// A small generator with a seed, so a failure can be run again.
struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % n
    }
    fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    fn pick<'a, T: ?Sized>(&mut self, of: &[&'a T]) -> &'a T {
        of[self.below(of.len())]
    }
    fn path_row(&mut self) -> String {
        format!("{}:{}", self.pick(&["read", "write"]), self.pick(PATHS))
    }
    fn resource(&mut self) -> String {
        if self.chance(65) {
            self.path_row()
        } else {
            self.pick(TOOLS).to_string()
        }
    }
    fn cell(&mut self) -> &'static str {
        self.pick(&["allow", "review", "ask", "propose", "deny", "deny"])
    }
    /// A cell as the file has it, some with an end or for some places.
    fn rule(&mut self) -> String {
        let cell = self.cell();
        if self.chance(65) {
            return format!("\"{cell}\"");
        }
        let mut out = format!("{{ cell = \"{cell}\"");
        if self.chance(60) {
            out.push_str(&format!(", until = \"{}\"", self.pick(ENDS)));
        }
        if self.chance(50) {
            out.push_str(&format!(
                ", in = [{}]",
                self.pick(&["\"g1\"", "\"g2\"", "\"g1\", \"g2\""])
            ));
        }
        out + " }"
    }
    fn cells(&mut self, table: &str, most: usize) -> String {
        let mut out = String::new();
        let mut keys: Vec<String> = Vec::new();
        for _ in 0..self.below(most + 1) {
            let key = if self.chance(5) {
                HOOK.to_string()
            } else {
                self.resource()
            };
            if !keys.contains(&key) {
                out.push_str(&format!("\"{key}\" = {}\n", self.rule()));
                keys.push(key);
            }
        }
        if out.is_empty() {
            return out;
        }
        format!("[{table}.cells]\n{out}")
    }
    /// A file with a few rows in every kind of column.
    fn file(&mut self) -> String {
        let mut out = String::from("version = 3\n");
        if self.chance(20) {
            out.push_str("rank = [\"visitor\", \"t\", \"member\", \"mine\"]\n");
        }
        out.push_str("[visitors]\n");
        if self.chance(30) {
            out.push_str("unlisted = \"ask\"\n");
        }
        out.push_str(&self.cells("visitors", 4));
        out.push_str("[tag.t]\n");
        if self.chance(40) {
            out.push_str(&self.cells("tag.t", 2));
        }
        if self.chance(60) {
            out.push_str(&format!("[actor.\"{ANA}\"]\n"));
            if self.chance(40) {
                out.push_str("tags = [\"t\"]\n");
            }
            out.push_str(&self.cells(&format!("actor.\"{ANA}\""), 3));
        }
        if self.chance(30) {
            let bo = self.pick(&[BO, BO_HERE]);
            out.push_str(&format!("[actor.\"{bo}\"]\n"));
            if self.chance(30) {
                out.push_str("tags = [\"t\"]\n");
            }
            if self.chance(30) {
                out.push_str("unlisted = \"ask\"\n");
            }
            out.push_str(&self.cells(&format!("actor.\"{bo}\""), 2));
        }
        if self.chance(40) {
            out.push_str("[members.\"g1\"]\n");
            out.push_str(&self.cells("members.\"g1\"", 3));
        }
        if self.chance(25) {
            out.push_str("[mine]\n");
            out.push_str(&self.cells("mine", 2));
        }
        out
    }
}

/// Bo has two addresses.
fn same(a: &str, b: &str) -> bool {
    a == b || [BO, BO_HERE].contains(&a) && [BO, BO_HERE].contains(&b)
}

/// A call of a tool, or a file it touches.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Call {
    Path(String, bool),
    /// What it uses, as `resource_keys` lists it.
    Use(Vec<String>),
}

fn calls() -> Vec<Call> {
    let mut out: Vec<Call> = Vec::new();
    for path in PATHS.iter().chain(&["docs/a/new.md", "docs/new.md"]) {
        out.push(Call::Path((*path).into(), false));
        out.push(Call::Path((*path).into(), true));
    }
    for tool in TOOLS
        .iter()
        .chain(&["Workflow:new", "mcp:orders/new", "Other"])
    {
        out.push(Call::Use(vec![(*tool).into()]));
    }
    out.push(Call::Use(vec!["MCP".into(), "mcp:orders".into()]));
    out
}

/// What one actor meets in one place at one time.
struct View<'a> {
    matrix: &'a Matrix,
    who: Who<'a>,
    at: DateTime<Utc>,
    rule: Rule,
    workspace: &'a Path,
}

impl<'a> View<'a> {
    fn new(
        access: &'a Access,
        workspace: &'a Path,
        actor: &'a str,
        place: Option<&'a str>,
        at: DateTime<Utc>,
    ) -> Self {
        let matrix = &access.matrix;
        let who = if actor == MINE {
            Who::any_own_peko(place, &same)
        } else if actor == TAGGED {
            Who::anyone_tagged("t", place, &same)
        } else {
            matrix.who(actor, place, &same)
        };
        Self {
            rule: Rule::resolve(matrix, &who, at),
            matrix,
            who,
            at,
            workspace,
        }
    }

    fn target(&self, path: &str) -> PathBuf {
        if self.workspace.as_os_str().is_empty() {
            PathBuf::from(path)
        } else {
            floor::resolve(&self.workspace.join(path))
        }
    }

    /// With a visitor's standing. Only a write can be proposed.
    fn cell(&self, call: &Call) -> Cell {
        let cell = self.row_cell(call);
        if cell == Cell::Propose && !matches!(call, Call::Path(_, true)) {
            return Cell::Deny;
        }
        cell
    }

    fn row_cell(&self, call: &Call) -> Cell {
        let unlisted = if self.rule.ask_owner {
            Cell::Ask
        } else {
            Cell::Deny
        };
        match call {
            Call::Path(path, write) => self
                .rule
                .path_cell(self.workspace, &self.target(path), *write)
                .map_or(unlisted, |(cell, _)| cell),
            Call::Use(resources) => {
                let of = |r: &String| self.rule.call_cell(r, kind_of(r));
                resources[1..]
                    .iter()
                    .filter_map(of)
                    .fold(of(&resources[0]).unwrap_or(unlisted), Cell::min)
            }
        }
    }

    /// With the owner's, where the actor has it; else as [`Self::cell`].
    fn own(&self, call: &Call) -> Cell {
        if !self.matrix.has_owner_clearance(&self.who) {
            return self.cell(call);
        }
        let denied = match call {
            Call::Path(path, write) => {
                let layers = self.matrix.owner_layers(false, &self.who);
                let rows = OwnerRows {
                    cleared: true,
                    rows: path_rows::in_force(&layers, self.who.conversation, self.at),
                };
                rows.denial(self.workspace, &self.target(path), *write)
                    .map(|row| row.cell)
            }
            Call::Use(resources) => resources
                .iter()
                .filter_map(|r| {
                    self.matrix
                        .owner_trust_denial(false, &self.who, r, kind_of(r), self.at)
                })
                .map(|(cell, _)| cell)
                .min(),
        };
        match denied {
            Some(Cell::Propose) if !matches!(call, Call::Path(_, true)) => Cell::Deny,
            Some(cell) => cell,
            None => Cell::Allow,
        }
    }
}

/// Now, and every time to come when a row of these files ends.
fn times() -> Vec<DateTime<Utc>> {
    let mut out = vec![Utc::now()];
    out.extend(
        ENDS[1..]
            .iter()
            .map(|end| end.parse::<DateTime<Utc>>().unwrap()),
    );
    out
}

/// Whether `path` is `folder` or in it, and whether it is `folder` itself.
fn within(folder: &Path, path: &Path) -> Option<bool> {
    path.starts_with(folder).then(|| path == folder)
}

/// A workspace where `notes` leads to `docs/a`, and `docs/b.md` to the file
/// in it.
#[cfg(unix)]
fn linked() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let ws = floor::resolve(dir.path());
    std::fs::create_dir_all(ws.join("docs/a")).unwrap();
    std::fs::write(ws.join("docs/a/p.md"), "").unwrap();
    std::os::unix::fs::symlink(ws.join("docs/a"), ws.join("notes")).unwrap();
    std::os::unix::fs::symlink(ws.join("docs/a/p.md"), ws.join("docs/b.md")).unwrap();
    (dir, ws)
}

/// Whether a call is in what is given, and what the rows inside say of it.
enum Kept {
    Outside,
    /// No row inside names it.
    Unnamed,
    By(Cell),
}

fn kept_inside(view: &View<'_>, given: &str, call: &Call) -> Kept {
    match (path_rows::parse(given), call) {
        (Some((writes, folder)), Call::Path(path, write)) if writes || !write => {
            let folder = &view.workspace.join(folder);
            if within(folder, &view.target(path)).is_none() {
                return Kept::Outside;
            }
            let rows: Vec<PathRow> = view
                .rule
                .paths
                .iter()
                .filter(|row| match within(folder, &row.place(view.workspace)) {
                    Some(true) => writes && !row.write && !write,
                    other => other.is_some(),
                })
                .cloned()
                .collect();
            let row = path_rows::deciding(&rows, view.workspace, &view.target(path), *write);
            row.map_or(Kept::Unnamed, |(row, _)| Kept::By(row.cell))
        }
        (None, Call::Use(resources)) => {
            let [one] = resources.as_slice() else {
                return Kept::Outside;
            };
            if one == given {
                return Kept::Unnamed;
            }
            if kind_of(one) != Some(given) {
                return Kept::Outside;
            }
            let meets = view.matrix.meets(&view.who, view.at);
            let named = meets.names(one);
            named.map_or(Kept::Unnamed, |(cell, _)| Kept::By(cell))
        }
        _ => Kept::Outside,
    }
}

/// Giving someone a folder, a tool or a server gives it, keeps back what
/// was kept back in it, and changes nothing else for anyone.
#[test]
fn a_grant_gives_what_it_names_and_opens_nothing_kept_back_in_it() {
    check_grants(Path::new("/no/such/workspace"), Path::new(""), 4000);
}

#[cfg(unix)]
#[test]
fn a_grant_opens_nothing_kept_back_behind_a_link() {
    let (_dir, ws) = linked();
    check_grants(&ws, &ws, 100);
}

/// `ground`: where the calls' paths are, by name alone when empty.
fn check_grants(workspace: &Path, ground: &Path, seeds: u64) {
    let calls = calls();
    for seed in 1..=seeds {
        let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        let mut text = rng.file();
        if rng.chance(20) {
            let ana = format!("[actor.\"{ANA}\"]\n");
            text = text.replacen(&ana, &format!("{ana}clearance = \"owner\"\n"), 1);
        }
        let given = rng.resource();
        let cell = if rng.chance(50) {
            Cell::Allow
        } else {
            Cell::Review
        };
        let before = Access::parse(&text).unwrap();
        let cleared = |access: &Access| {
            let matrix = &access.matrix;
            matrix.has_owner_clearance(&matrix.who(ANA, None, &same))
        };
        let after_text = match access_edit::give(&text, workspace, ANA, &same, &given, cell) {
            Ok(text) => text,
            // It would take something from someone who has your clearance.
            Err(e) if cleared(&before) && e.contains("your clearance") => continue,
            Err(e) => panic!("seed {seed}: {given} = {cell:?}: {e}\n{text}"),
        };
        let after = Access::parse(&after_text).unwrap();
        for at in times() {
            for place in PLACES {
                let of = |access, actor| View::new(access, ground, actor, *place, at);
                for actor in PEOPLE {
                    let (had, has) = (of(&before, actor), of(&after, actor));
                    for call in &calls {
                        let (was, now) = (had.cell(call), has.cell(call));
                        let say = || {
                            format!(
                                "seed {seed}: {given} = {cell:?} to {ANA}\n{actor} at {place:?} \
                                 {at}: {call:?} was {was:?}, is {now:?}\n--- before\n{text}\n\
                                 --- after\n{after_text}"
                            )
                        };
                        if *actor != ANA {
                            assert_eq!(was, now, "{}", say());
                            continue;
                        }
                        if cleared(&before) {
                            let [was, now] = [&had, &has].map(|view| view.own(call));
                            assert!(now.runs() || !was.runs(), "taken away: {}", say());
                        }
                        let itself = match (path_rows::parse(&given), call) {
                            // A row that shares does not follow a link.
                            (Some((write, path)), Call::Path(p, w)) => {
                                has.target(p) == ground.join(path) && *w == write
                            }
                            (None, Call::Use(r)) => *r == [given.clone()],
                            _ => false,
                        };
                        if itself {
                            assert_eq!(now, cell, "not given: {}", say());
                            continue;
                        }
                        match kept_inside(&had, &given, call) {
                            Kept::By(kept) if !was.runs() && !kept.runs() => {
                                assert!(now <= kept, "opened: {}", say());
                            }
                            Kept::By(_) | Kept::Unnamed => {}
                            // The `MCP` tool's calls of a server given.
                            Kept::Outside if matches!(call, Call::Use(r) if r.len() > 1) => {}
                            Kept::Outside => {
                                assert!(now <= was, "opened outside it: {}", say());
                                let beside = match (path_rows::parse(&given), call) {
                                    (Some((_, folder)), Call::Path(p, _)) => {
                                        within(&had.target(folder), &had.target(p)).is_none()
                                    }
                                    _ => true,
                                };
                                assert!(!beside || now == was, "changed: {}", say());
                            }
                        }
                    }
                }
            }
        }
    }
}

/// With nothing kept back inside it, all of what is given runs; and what
/// was open for a time only is not open for longer.
#[test]
fn a_grant_with_nothing_kept_back_runs_everywhere_in_it() {
    let calls = calls();
    for seed in 1..=1500u64 {
        let mut rng = Rng(seed.wrapping_mul(0xD134_2543_DE82_EF95));
        let text = rng.file();
        let given = rng.resource();
        let before = Access::parse(&text).unwrap();
        let after = access_edit::give(
            &text,
            Path::new("/no/such/workspace"),
            ANA,
            &same,
            &given,
            Cell::Allow,
        )
        .unwrap();
        let after = Access::parse(&after).unwrap();
        let spots: Vec<_> = times()
            .into_iter()
            .flat_map(|at| PLACES.iter().map(move |place| (*place, at)))
            .collect();
        let view = |access, (place, at): (_, _)| View::new(access, Path::new(""), ANA, place, at);
        let kept = calls.iter().any(|call| {
            spots.iter().any(|spot| {
                matches!(kept_inside(&view(&before, *spot), &given, call), Kept::By(c) if !c.runs())
            })
        });
        if kept {
            continue;
        }
        for spot in &spots {
            let (had, has) = (view(&before, *spot), view(&after, *spot));
            for call in &calls {
                if !matches!(kept_inside(&had, &given, call), Kept::Outside) {
                    assert!(
                        has.cell(call).runs(),
                        "seed {seed}: {given}: {call:?} at {spot:?}\n{text}"
                    );
                }
            }
        }
    }
}

/// Settings and what everyone meets, to compare two files by.
fn loosened(before: &Access, after: &Access, workspace: &Path, calls: &[Call]) -> Option<String> {
    // By a column that is in force: an actor's second one is not.
    let carried = [ANA, BO].iter().any(|actor| {
        let layers = after.matrix.chain(&after.matrix.who(actor, None, &same));
        let tag = |(from, _): &(Selector, _)| *from == Selector::Tag("t".into());
        layers.iter().any(tag)
    });
    for at in times() {
        for place in PLACES {
            for call in calls {
                let [was, now] =
                    [before, after].map(|a| owners(a, workspace, *place, at, call).runs());
                if now && !was {
                    return Some(format!("the owner at {place:?} {at}: {call:?} is back on"));
                }
            }
            let hook = |access: &Access, for_: &[String]| {
                let who = access.matrix.who("owner", *place, &same);
                access.matrix.hook_runs(&who, true, "guard", for_, at)
            };
            if [vec![], vec!["nobody".to_string()]]
                .iter()
                .any(|for_| hook(before, for_) != hook(after, for_))
            {
                return Some(format!("the owner at {place:?} {at}: the hook"));
            }
            for actor in PEOPLE {
                let had = View::new(before, workspace, actor, *place, at);
                let has = View::new(after, workspace, actor, *place, at);
                if *actor == TAGGED && carried {
                    let cleared = |v: &View<'_>| v.matrix.has_owner_clearance(&v.who);
                    if cleared(&has) && !cleared(&had) {
                        return Some("whoever carries the tag has your clearance".into());
                    }
                    continue;
                }
                for call in calls {
                    let was = [had.own(call), had.cell(call)];
                    let now = [has.own(call), has.cell(call)];
                    if now[0] > was[0] || now[1] > was[1] {
                        return Some(format!(
                            "{actor} at {place:?} {at}: {call:?} was {was:?}, is {now:?}"
                        ));
                    }
                }
                // Whether a hook runs for them, whomever it says it is for.
                let hook = |view: &View<'_>| {
                    [vec![], vec!["nobody".to_string()]]
                        .map(|for_| view.matrix.hook_runs(&view.who, false, "guard", &for_, at))
                };
                if hook(&had) != hook(&has) {
                    return Some(format!("{actor} at {place:?} {at}: the hook"));
                }
                if has.rule.unclear_asks && !had.rule.unclear_asks {
                    return Some(format!("{actor} at {place:?}: unclear calls ask"));
                }
                let budget = |v: &View<'_>| v.matrix.budget(&v.who);
                let web =
                    [ANYONE, TAGGED].contains(actor) && !after.matrix.visitors.origins.is_empty();
                let more = match (budget(&had), budget(&has)) {
                    (Some(_), None) => true,
                    (Some(was), Some(now)) => spends_more(was, now),
                    // A website's visitors have $0.50 and 1M tokens a day
                    // unless told, and one set replaces both.
                    (None, now) => web && now.is_some(),
                };
                if more {
                    return Some(format!("{actor} at {place:?}: may spend more"));
                }
            }
        }
    }
    let (was, now) = (&before.matrix, &after.matrix);
    let new = |a: &[String], b: &[String]| b.iter().any(|x| !a.contains(x));
    if new(&was.visitors.origins, &now.visitors.origins)
        || new(&was.visitors.identity_keys, &now.visitors.identity_keys)
    {
        return Some("a new website or key".into());
    }
    let strangers =
        |m: &Matrix| !m.visitors.origins.is_empty() && m.visitors.anonymous != Some(false);
    if strangers(now) && !strangers(was) {
        return Some("the website door opens to strangers".into());
    }
    for place in PLACES.iter().flatten() {
        if now.cap(place) == Cap::Driver && was.cap(place) != Cap::Driver {
            return Some(format!("{place} is uncapped"));
        }
    }
    None
}

/// Whether someone held to `was` a day may spend more when `now` holds.
fn spends_more(was: Budget, now: Budget) -> bool {
    now.in_tokens() != was.in_tokens() || now.limit() > was.limit()
}

/// What the owner's own runs meet.
fn owners(
    access: &Access,
    workspace: &Path,
    place: Option<&str>,
    at: DateTime<Utc>,
    call: &Call,
) -> Cell {
    let meets = access.matrix.owner_meets(place, at);
    match call {
        Call::Path(path, write) => {
            let target = if workspace.as_os_str().is_empty() {
                PathBuf::from(path)
            } else {
                floor::resolve(&workspace.join(path))
            };
            path_rows::deciding(&meets.paths, workspace, &target, *write)
                .map_or(Cell::Allow, |(row, _)| row.cell)
        }
        Call::Use(resources) => {
            let cells = resources.iter().map(|r| meets.as_owner(r));
            cells.min().unwrap_or(Cell::Allow)
        }
    }
}

fn random_change(rng: &mut Rng) -> Change {
    let column = match rng.below(8) {
        7 => Target::Owner,
        6 => Target::Tag("t".into()),
        0 | 1 => Target::Visitors,
        2 | 3 => Target::Actor(rng.pick(&[ANA, BO, BO_HERE]).into()),
        4 => Target::Members("g1".into()),
        _ => Target::Mine,
    };
    let mut setting = |key: &str, values: &[&str]| {
        let value = rng.chance(80).then(|| rng.pick(values).to_string());
        (key.to_string(), value)
    };
    let (key, value) = match setting("", &["a", "b", "c", "d", "e", "f", "g", "h"])
        .1
        .as_deref()
    {
        Some("a") => setting("unlisted", &["ask", "deny"]),
        Some("b") => setting("unclear", &["ask", "deny"]),
        Some("c") => setting("clearance", &["owner", "visitors"]),
        Some("d") => setting("budget", &["0.40/day", "2.00/day", "2M tokens/day"]),
        _ => {
            let resource = if rng.chance(15) {
                HOOK.to_string()
            } else {
                rng.resource()
            };
            let cell = rng.chance(80).then(|| Cell::parse(rng.cell()).unwrap());
            let until =
                (cell.is_some() && rng.chance(25)).then(|| rng.pick(&ENDS[1..]).parse().unwrap());
            return Change::Cell {
                column,
                resource,
                cell,
                until,
            };
        }
    };
    Change::Setting { column, key, value }
}

fn whole(rng: &mut Rng) -> String {
    let mut out = rng.file();
    for (setting, values) in [
        ("budget", ["\"0.40/day\"", "\"2M tokens/day\""]),
        (
            "origins",
            ["[\"https://a.example\"]", "[\"https://b.example\"]"],
        ),
        ("anonymous", ["true", "false"]),
    ] {
        if rng.chance(30) {
            let value = rng.pick(&values);
            out = out.replacen(
                "[visitors]\n",
                &format!("[visitors]\n{setting} = {value}\n"),
                1,
            );
        }
    }
    if rng.chance(15) {
        out.push_str("[conversation.\"g1\"]\ncap = \"driver\"\n");
    }
    if rng.chance(30) {
        out.push_str(&rng.cells("owner", 3));
    }
    // A second column for Bo, under the address the first does not have.
    let has = |bo: &str| out.contains(&format!("[actor.\"{bo}\"]"));
    if let Some(other) = match (has(BO), has(BO_HERE)) {
        (true, false) => Some(BO_HERE),
        (false, true) => Some(BO),
        _ => None,
    } {
        if rng.chance(30) {
            out.push_str(&rng.cells(&format!("actor.\"{other}\""), 2));
        }
    }
    out
}

/// A change judged harmless gives no one more, and one that gives no one
/// more is judged harmless: as a change, as a change taken back, and as an
/// edit of the file.
#[test]
fn a_change_is_a_widening_when_someone_meets_a_looser_cell() {
    check_changes(Path::new(""), 2000);
}

#[cfg(unix)]
#[test]
fn a_change_behind_a_link_is_a_widening_too() {
    let (_dir, ws) = linked();
    check_changes(&ws, 100);
}

fn check_changes(workspace: &Path, seeds: u64) {
    let calls = calls();
    let name = |t: &Target| t.describe();
    for seed in 1..=seeds {
        let mut rng = Rng(seed.wrapping_mul(0xA076_1D64_78BD_642F));
        let text = whole(&mut rng);
        let changes: Vec<Change> = (0..=rng.below(2))
            .map(|_| random_change(&mut rng))
            .collect();
        // Half of them are any two files, as a hand edit makes.
        let edit = rng.chance(40);
        let changes =
            access_edit::by_own_address(&Access::parse(&text).unwrap().matrix, changes, &same);
        let after_text = if edit {
            whole(&mut rng)
        } else if let Ok(applied) = access_edit::apply(&text, &changes) {
            applied
        } else {
            // A group's members take no clearance.
            continue;
        };
        let parsed = |text: &str| {
            let mut access = Access::parse(text).unwrap();
            access.matrix.workspace = Some(workspace.to_path_buf());
            access
        };
        let (before, after) = (parsed(&text), parsed(&after_text));
        // What was asked for someone holds for them, by either address.
        if let (
            [Change::Cell {
                column: Target::Actor(who),
                resource,
                cell: Some(cell),
                ..
            }],
            false,
        ) = (changes.as_slice(), edit)
        {
            let call = match path_rows::parse(resource) {
                Some((write, path)) => Call::Path(path.into(), write),
                None => Call::Use(vec![resource.clone()]),
            };
            // Only a write can be proposed.
            let said = *cell != Cell::Propose || matches!(call, Call::Path(_, true));
            if workspace.as_os_str().is_empty() && resource != HOOK && said {
                for who in [who.as_str(), if same(who, BO) { BO } else { ANA }] {
                    let view = View::new(&after, workspace, who, None, Utc::now());
                    assert_eq!(
                        view.row_cell(&call),
                        *cell,
                        "{resource} of {who}\n{after_text}"
                    );
                }
            }
        }
        for back in [false, true] {
            let (before, after) = if back {
                (&after, &before)
            } else {
                (&before, &after)
            };
            let looser = loosened(before, after, workspace, &calls);
            let judged = if edit || back {
                access_edit::judge(&before.matrix, &after.matrix, &[], &name, &same)
            } else {
                access_edit::judge(&before.matrix, &after.matrix, &changes, &name, &same)
            };
            let hand = access_edit::widenings(&before.matrix, &after.matrix, &same);
            let say = |what: &str| {
                format!(
                    "seed {seed} (back: {back}): {what}\n{looser:?}\n{judged:?}\n{hand:?}\n\
                     {changes:?}\n--- one\n{text}\n--- other\n{after_text}"
                )
            };
            assert_eq!(looser.is_some(), judged.widening, "{}", say("judged"));
            assert_eq!(looser.is_some(), !hand.is_empty(), "{}", say("hand edit"));
            assert!(
                judged.widening || judged.risks.is_empty(),
                "{}",
                say("risk")
            );
        }
    }
}

/// The rules as a sharing screen has them, whatever order they are in.
fn chosen(shared: &Shared) -> Vec<String> {
    let mut rows = shared.rows("").unwrap();
    rows.sort();
    rows.push(format!("asks: {}", shared.ask_owner));
    rows
}

/// `shared` with a few switches turned.
fn turned(rng: &mut Rng, mut shared: Shared) -> Shared {
    for _ in 0..rng.below(4) {
        let (list, item) = match rng.below(6) {
            0 => (&mut shared.tools, rng.pick(&["Fetch", "Workflow", "MCP"])),
            1 => (&mut shared.mcp, "orders"),
            2 | 3 => (&mut shared.read, rng.pick(PATHS)),
            _ => (&mut shared.write, rng.pick(PATHS)),
        };
        if list.iter().any(|x| x == item) {
            list.retain(|x| x != item);
        } else {
            list.push(item.to_string());
        }
    }
    if rng.chance(15) {
        shared.ask_owner = !shared.ask_owner;
    }
    shared
}

/// What the sharing screen shows after a save is what was chosen, and it
/// runs; and whoever's switches were left alone meets what they met.
#[test]
fn a_saved_sharing_screen_shows_and_does_what_was_chosen() {
    let calls = calls();
    let nowhere = Path::new("/no/such/workspace");
    let lexical = Path::new("");
    let call_of = |row: &str| match path_rows::parse(row) {
        Some((write, path)) => Call::Path(path.into(), write),
        None => Call::Use(vec![row.into()]),
    };
    let mut refused = 0;
    for seed in 1..=3000u64 {
        let mut rng = Rng(seed.wrapping_mul(0xE703_7ED1_A0B4_28DB));
        let text = rng.file();
        let (everyone, listed) = shared_in(nowhere, &text).unwrap();
        let sent_everyone = if rng.chance(50) {
            everyone.clone()
        } else {
            turned(&mut rng, everyone.clone())
        };
        let mut sent: Vec<(String, Shared)> = Vec::new();
        for (address, rules) in &listed {
            if rng.chance(85) {
                let rules = rules.clone();
                let rules = if rng.chance(50) {
                    rules
                } else {
                    turned(&mut rng, rules)
                };
                sent.push((address.clone(), rules));
            }
        }
        let matrix = Access::parse(&text).unwrap().matrix;
        for new in [ANA, BO] {
            let own = access_edit::own_column(&matrix, new, &same);
            if rng.chance(25) && !listed.iter().any(|(a, _)| *a == own) && own == new {
                sent.push((new.into(), turned(&mut rng, everyone.clone())));
            }
        }
        let changed = chosen(&everyone) != chosen(&sent_everyone);
        let saved = match set_shared_rows(nowhere, text.clone(), &sent_everyone, &sent) {
            Ok(saved) => saved,
            // Someone has it in some conversations or for some time only,
            // which one row cannot say.
            Err(e)
                if (e.contains("as it is for") || e.contains("kept together"))
                    && ["in = [", "until", "[members"]
                        .iter()
                        .any(|w| text.contains(w)) =>
            {
                refused += 1;
                continue;
            }
            Err(e) => panic!("seed {seed}: {e}\n{sent_everyone:?}\n{sent:?}\n{text}"),
        };
        let say = |what: String| {
            format!(
                "seed {seed}: {what}\nsent {sent_everyone:?}\n{sent:?}\n--- before\n{text}\n\
                 --- after\n{saved}"
            )
        };
        let (now, _) = shared_in(nowhere, &saved).unwrap();
        assert_eq!(
            chosen(&now),
            chosen(&sent_everyone),
            "{}",
            say("everyone".into())
        );
        let after = Access::parse(&saved).unwrap();
        let before = Access::parse(&text).unwrap();
        for (address, rules) in std::iter::once((ANYONE, &sent_everyone))
            .chain(sent.iter().map(|(a, r)| (a.as_str(), r)))
        {
            let page = shown(nowhere, &saved, address).unwrap();
            assert_eq!(chosen(&page), chosen(rules), "{}", say(address.into()));
            let view = View::new(&after, lexical, address, None, Utc::now());
            let was = View::new(&before, lexical, address, None, Utc::now());
            let had = shown(nowhere, &text, address).unwrap();
            let rows = rules.rows("").unwrap();
            for row in &rows {
                let call = call_of(row);
                let cell = view.cell(&call);
                assert!(
                    cell.runs(),
                    "{}",
                    say(format!("{address}: {call:?} is {cell:?}"))
                );
                // Whoever may change a file there may read it.
                if let Call::Path(path, true) = call {
                    let read = Call::Path(path.clone(), false);
                    let new = !had.write.contains(&path);
                    assert!(
                        view.cell(&read).runs() || !new && !was.cell(&read).runs(),
                        "{}",
                        say(format!("{address} may change {path} and not read it"))
                    );
                }
            }
            // What is off comes to the owner where the screen says so. Where
            // a row holds for a time or a group, it may be off instead.
            let dated = text.contains("until") || text.contains("in = [");
            for row in sent_everyone.rows("").unwrap() {
                let call = call_of(&row);
                if rules.ask_owner && !dated && !rows.contains(&row) && was.cell(&call) >= Cell::Ask
                {
                    assert!(
                        view.cell(&call) >= Cell::Ask,
                        "{}",
                        say(format!("{address}: {call:?} does not ask"))
                    );
                }
            }
        }
        for actor in PEOPLE.iter().chain(&[BO_HERE]) {
            let had = listed.iter().find(|(a, _)| same(a, actor)).map(|(_, r)| r);
            let has = sent.iter().find(|(a, _)| same(a, actor)).map(|(_, r)| r);
            // Everyone's change reaches whoever is not on the screen.
            if had.map(chosen) != has.map(chosen) || changed && had.is_none() {
                continue;
            }
            for at in times() {
                for place in PLACES {
                    let of = |access| View::new(access, lexical, actor, *place, at);
                    let (was, now) = (of(&before), of(&after));
                    for call in &calls {
                        let (was, now) = (was.cell(call), now.cell(call));
                        // A server kept from someone is kept from the `MCP`
                        // tool's calls too.
                        let both = matches!(call, Call::Use(r) if r.len() > 1);
                        let kept = changed && (was.runs() && now.runs() || both && now < was);
                        assert!(
                            was == now || kept,
                            "{}",
                            say(format!(
                                "{actor} at {place:?} {at}: {call:?} was {was:?}, is {now:?}"
                            ))
                        );
                    }
                }
            }
        }
    }
    assert!(refused < 90, "{refused} saves were refused");
}

/// Someone taken off the screen keeps only what it never showed.
#[test]
fn a_person_taken_off_the_screen_keeps_the_rules_it_did_not_show() {
    let nowhere = Path::new("/no/such/workspace");
    for seed in 1..=1500u64 {
        let mut rng = Rng(seed.wrapping_mul(0x5895_89BD_6C4F_1C45));
        let text = rng.file();
        let (everyone, listed) = shared_in(nowhere, &text).unwrap();
        if !listed.iter().any(|(a, _)| a == ANA) {
            continue;
        }
        let saved = set_shared_rows(nowhere, text.clone(), &everyone, &[]).unwrap();
        let cells = |text: &str| {
            let matrix = Access::parse(text).unwrap().matrix;
            let own = matrix.actors.into_iter().find(|(a, _)| a == ANA);
            own.map(|(_, c)| c.cells).unwrap_or_default()
        };
        let rows = everyone.rows("").unwrap();
        let mut kept = cells(&text);
        kept.retain(|row, rule| {
            let shown = kind_of(row).is_none() && (rule.cell.runs() || rows.contains(row));
            !shown || rule.until.is_some() || !rule.in_.is_empty()
        });
        assert_eq!(
            cells(&saved),
            kept,
            "seed {seed}\n{text}\n--- after\n{saved}"
        );
    }
}

/// An entry in a list gives way to a cell for the same row; two spellings
/// of a row among the cells come to the stricter.
#[test]
fn a_cell_replaces_the_list_entry_and_two_cells_the_looser_one() {
    for seed in 1..=2000u64 {
        let mut rng = Rng(seed.wrapping_mul(0x1D8E_4E27_C47D_124F));
        let (list, entry, spelled, again) = match rng.below(3) {
            0 => ("tools", "Fetch", "Fetch", None),
            1 => ("read", "docs/", "read:docs", Some("read:./docs/")),
            _ => ("mcp", "orders", "mcp:orders", Some("mcp:orders/")),
        };
        let one = rng.rule();
        let alone = format!("version = 2\n[visitors.cells]\n\"{spelled}\" = {one}\n");
        let listed = alone.replace(
            "[visitors.cells]",
            &format!("[visitors]\n{list} = [\"{entry}\"]\n[visitors.cells]"),
        );
        let parsed = |text: &str| Access::parse(text).unwrap();
        assert_eq!(
            parsed(&listed).matrix.visitors.cells,
            parsed(&alone).matrix.visitors.cells
        );
        let Some(again) = again else {
            continue;
        };
        let other = rng.rule();
        let both = parsed(&format!("{listed}\"{again}\" = {other}\n"));
        let second = parsed(&alone.replace(&one, &other));
        let first = parsed(&alone);
        let call = match path_rows::parse(spelled) {
            Some((write, path)) => Call::Path(path.into(), write),
            None => Call::Use(vec![spelled.into()]),
        };
        for at in times() {
            for place in PLACES {
                let cell =
                    |access| View::new(access, Path::new(""), ANYONE, *place, at).cell(&call);
                // Where a row does not hold, it says nothing.
                let holds = |access: &Access| {
                    let rules = &access.matrix.visitors.cells;
                    rules.values().any(|rule| rule.holds(at, *place))
                };
                for each in [&first, &second] {
                    if holds(each) {
                        assert!(
                            cell(&both) <= cell(each),
                            "{one} and {other} at {place:?} {at}"
                        );
                    }
                }
            }
        }
    }
}
