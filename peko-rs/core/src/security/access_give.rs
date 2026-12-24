//! Setting a row in one person's own column (ADR-134 D6) without opening
//! what other columns keep back in it.
//!
//! A person's own column comes before every other, so `read:public` there
//! also covers the file in `public` that everyone's rules deny. What was
//! decided inside the row before is therefore written into the column with
//! it: whoever is given a folder is not given the file in it that nobody
//! gets. [`keep`] does the same for a person where others' rows changed.

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::access::{row_of, Access};
use super::access_compare::{lapses, places, Ground};
use super::access_edit::{actor_table, apply, cell_item, Change, Target};
use super::matrix::{kind_of, Cell, CellRule, Matrix, Meets};
use super::path_rows::{self, PathRow};

/// The address `actor`'s own column has in the file, or would have.
pub fn own_column(matrix: &Matrix, actor: &str, same_actor: &dyn Fn(&str, &str) -> bool) -> String {
    let mut addresses = matrix.actors.iter().map(|(address, _)| address);
    addresses
        .find(|address| *address == actor || same_actor(address, actor))
        .map_or_else(|| actor.to_string(), Clone::clone)
}

/// `text` with `resource` set to `cell` in `actor`'s own column, and what
/// was decided inside it before as it was. Where the file has no way to say
/// that in one row for each thing, the stricter is written: nothing is
/// opened that was kept back anywhere, or that will be.
pub fn give(
    text: &str,
    workspace: &Path,
    actor: &str,
    same_actor: &dyn Fn(&str, &str) -> bool,
    resource: &str,
    cell: Cell,
) -> Result<String, String> {
    let before = Access::parse_at(text, workspace)?.matrix;
    let address = own_column(&before, actor, same_actor);
    let resource = row_of(resource);
    let mut ground = Ground::of(&[&before]);
    if let Some((_, path)) = path_rows::parse(&resource) {
        ground.add(path);
    }

    let column = Target::Actor(address.clone());
    let set = |resource: &str, cell| Change::Cell {
        column: column.clone(),
        resource: resource.to_string(),
        cell,
        until: None,
    };
    // Another name for the same place would still decide there.
    let own = before.actors.iter().find(|(a, _)| *a == address);
    let mut changes: Vec<Change> = own
        .iter()
        .flat_map(|(_, column)| column.cells.keys())
        .filter(|key| **key != resource && same_place(&ground, &resource, key))
        .map(|key| set(key, None))
        .collect();
    changes.push(set(&resource, Some(cell)));
    let text = apply(text, &changes)?;

    let mut after = Access::parse_at(&text, workspace)?.matrix;
    let keeping = Keeping {
        given: Some((&resource, cell)),
        ..Keeping::new(&before, &[], &ground, &address, same_actor)
    };
    let rows = match keeping.rows(&mut after) {
        Ok(rows) => rows,
        // Turned off, it goes off with all that is in it.
        Err(_) if !cell.runs() => return Ok(text),
        Err(row) => {
            return Err(format!(
                "`{resource}` was not changed: it would open `{row}`, which is kept back in it"
            ))
        }
    };
    // Rows that keep something back also hold for the owner's clearance.
    if let Some((row, _)) = rows.iter().find(|(_, rule)| !rule.cell.runs()) {
        if cell.runs() && keeping.meets(&before).iter().any(Meets::cleared) {
            return Err(format!(
                "`{resource}` was not changed: {address} has your clearance, and would lose \
                 `{row}` with this change"
            ));
        }
    }
    insert(&text, &address, &rows)
}

/// `text` with `rows` in the column of `address`.
fn insert(text: &str, address: &str, rows: &[(String, CellRule)]) -> Result<String, String> {
    use toml_edit::{DocumentMut, Item, Table};
    if rows.is_empty() {
        return Ok(text.to_string());
    }
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| e.to_string())?;
    let cells = actor_table(&mut doc, address)?
        .entry("cells")
        .or_insert(Item::Table(Table::new()))
        .as_table_mut()
        .ok_or("`cells` in ACCESS.toml is not a table")?;
    for (row, rule) in rows {
        cells.insert(row, cell_item(rule));
    }
    let updated = doc.to_string();
    Access::parse(&updated).map_err(|e| format!("the change would not be valid: {e}"))?;
    Ok(updated)
}

/// `text`, made from the text `was` by changing others' rows, with what
/// `address` had under `was` kept in their own column, which the file has.
/// The rows `chosen` are being set for them and may differ. An error names
/// what one row cannot keep.
pub(super) fn keep(
    was: &str,
    text: &str,
    workspace: &Path,
    address: &str,
    same_actor: &dyn Fn(&str, &str) -> bool,
    chosen: &[&String],
) -> Result<String, String> {
    let before = Access::parse_at(was, workspace)?.matrix;
    let after = Access::parse_at(text, workspace)?.matrix;
    // What meets a call no row names.
    let settings = |matrix: &Matrix| {
        let who = matrix.who(address, None, same_actor);
        [matrix.unlisted(&who), matrix.unclear(&who)]
    };
    let mut changes = Vec::new();
    for ((key, was), now) in ["unlisted", "unclear"]
        .into_iter()
        .zip(settings(&before))
        .zip(settings(&after))
    {
        if was != now {
            changes.push(Change::Setting {
                column: Target::Actor(address.to_string()),
                key: key.into(),
                value: Some(was.as_str().into()),
            });
        }
    }
    let text = apply(text, &changes)?;
    let mut after = Access::parse_at(&text, workspace)?.matrix;
    let ground = Ground::of(&[&before, &after]);
    let keeping = Keeping {
        chosen,
        ..Keeping::new(&before, &[&after], &ground, address, same_actor)
    };
    let rows = match keeping.rows(&mut after) {
        Ok(rows) => rows,
        Err(row) => return Err(cannot_keep(&format!("`{row}`"), address, None)),
    };
    let (met, now) = (keeping.meets(&before), keeping.meets(&after));
    let calls = keeping.calls(&met, &now);
    for (spot, (had, has)) in met.iter().zip(&now).enumerate() {
        let place = keeping.places[spot / keeping.times.len()].as_deref();
        for call in &calls {
            let was = Had::exactly(keeping.cell(had, call));
            if closer(keeping.cell(has, call), was) {
                return Err(cannot_keep(&format!("`{}`", call.row()), address, place));
            }
        }
        if had.unlisted() != has.unlisted() {
            return Err(cannot_keep("what no row names", address, place));
        }
    }
    insert(&text, address, &rows)
}

/// Why `address` cannot keep `what` they had, in the conversation `place`.
pub(super) fn cannot_keep(what: &str, address: &str, place: Option<&str>) -> String {
    let place = place.map_or(String::new(), |group| format!(" in `{group}`"));
    format!(
        "{what} would change for {address}{place}, and no one row keeps it as it is for them. \
         Choose the same for them as for everyone, or leave both as they were"
    )
}

/// Whether two rows are for reading (or both for writing) one place.
fn same_place(ground: &Ground, a: &str, b: &str) -> bool {
    match (path_rows::parse(a), path_rows::parse(b)) {
        (Some((write, a)), Some((writes, b))) if write == writes => {
            let covers = |a, b| path_rows::covers(a, b).is_some();
            [ground.named(b), ground.leads(b)]
                .iter()
                .any(|b| covers(ground.named(a), b) && covers(b, ground.named(a)))
        }
        _ => false,
    }
}

/// A call inside the row that is set, or of a path in it; any other where
/// all of them are kept.
enum Inside {
    Path {
        target: PathBuf,
        write: bool,
        /// The path as a row names it.
        path: String,
        /// Whether the row that is set decides it: `read:` says nothing of
        /// writing.
        governed: bool,
    },
    Part(String),
}

impl Inside {
    /// The row that names it.
    fn row(&self) -> String {
        match self {
            Self::Part(part) => part.clone(),
            Self::Path { write, path, .. } => row_for(*write, path),
        }
    }
}

fn row_for(write: bool, path: &str) -> String {
    format!("{}:{path}", if write { "write" } else { "read" })
}

/// What a call met before, at one place and time.
#[derive(Clone, Copy)]
struct Had {
    cell: Cell,
    /// Whether a row decided it that goes on holding: one inside the row
    /// that is set, or any for what that row does not decide.
    inside: bool,
    /// The loosest it may be afterwards.
    most: Cell,
}

impl Had {
    /// It is to stay as it was.
    fn exactly(cell: Cell) -> Self {
        Self {
            cell,
            inside: true,
            most: cell,
        }
    }
}

/// The rows that keep what was decided before.
struct Keeping<'a> {
    /// The row that is set, and what was decided inside it is kept. `None`
    /// keeps everything.
    given: Option<(&'a str, Cell)>,
    /// Rows that need not be kept.
    chosen: &'a [&'a String],
    before: &'a Matrix,
    ground: &'a Ground,
    address: &'a str,
    same_actor: &'a dyn Fn(&str, &str) -> bool,
    places: Vec<Option<String>>,
    /// Now, and each time to come when a row ends.
    times: Vec<DateTime<Utc>>,
}

impl<'a> Keeping<'a> {
    /// In every place and at every time a row of `before` or of the `later`
    /// rules tells apart.
    fn new(
        before: &'a Matrix,
        later: &[&Matrix],
        ground: &'a Ground,
        address: &'a str,
        same_actor: &'a dyn Fn(&str, &str) -> bool,
    ) -> Self {
        let matrices: Vec<&Matrix> = [before].iter().chain(later).copied().collect();
        let mut out = Self {
            given: None,
            chosen: &[],
            before,
            ground,
            address,
            same_actor,
            places: places(&matrices),
            times: vec![Utc::now()],
        };
        let mut times = Vec::new();
        for matrix in matrices {
            for meets in out.meets(matrix) {
                times.extend(lapses(&meets.layers));
            }
        }
        out.times.extend(times);
        out.times.sort();
        out.times.dedup();
        out
    }

    /// What the actor meets under `matrix`, place by place and in each at
    /// every time.
    fn meets<'m>(&'m self, matrix: &'m Matrix) -> Vec<Meets<'m>> {
        let mut out = Vec::new();
        for place in &self.places {
            let who = matrix.who(self.address, place.as_deref(), self.same_actor);
            out.extend(self.times.iter().map(|at| matrix.meets(&who, *at)));
        }
        out
    }

    /// Every call a row inside the one that is set may decide, and those of
    /// the row itself that it does not, nearest first; without one, every
    /// call a row names, `now` or before.
    fn calls(&self, met: &[Meets<'_>], now: &[Meets<'_>]) -> Vec<Inside> {
        let mut keys: Vec<&String> = met.iter().flat_map(Meets::keys).collect();
        let Some((resource, _)) = self.given else {
            keys.extend(now.iter().flat_map(Meets::keys));
            keys.sort();
            keys.dedup();
            let mut calls = self.all(&keys);
            calls.retain(|call| !self.chosen.contains(&&call.row()));
            return calls;
        };
        keys.sort();
        keys.dedup();
        let Some((writes, folder)) = path_rows::parse(resource) else {
            let parts = keys.into_iter();
            let parts = parts.filter(|key| kind_of(key) == Some(resource));
            return parts.map(|key| Inside::Part(key.clone())).collect();
        };
        let root = self.ground.named(folder);
        // A row that shares does not follow a link, so behind one all stays
        // as it is, whatever the row before it said of the place.
        let place = self.ground.leads(folder);
        let covers = |a, b| path_rows::covers(a, b).is_some();
        let link = !(covers(root, place) && covers(place, root));
        let mut found: Vec<(&Path, String)> = Vec::new();
        found.extend(self.ground.path_of(place).map(|path| (place, path)));
        for key in keys {
            if let Some((_, path)) = path_rows::parse(key) {
                let target = self.ground.leads(path);
                if covers(place, target) && !found.iter().any(|(at, _)| *at == target) {
                    found.push((target, path.to_string()));
                }
            }
        }
        found.sort_by_key(|(target, _)| target.components().count());
        let mut out = Vec::new();
        for (target, path) in found {
            for write in [false, true] {
                // The row itself is what is set.
                if link || target != place || write != writes {
                    out.push(Inside::Path {
                        target: target.to_path_buf(),
                        write,
                        path: path.clone(),
                        governed: !link && (writes || !write),
                    });
                }
            }
        }
        out
    }

    /// The calls `keys` name: a whole before its parts, a folder before
    /// what is in it.
    fn all(&self, keys: &[&String]) -> Vec<Inside> {
        let mut out = Vec::new();
        let mut found: Vec<(&Path, &str)> = Vec::new();
        for key in keys {
            match path_rows::parse(key) {
                None => out.push(Inside::Part((*key).clone())),
                Some((_, path)) => {
                    let target = self.ground.leads(path);
                    if !found.iter().any(|(at, _)| *at == target) {
                        found.push((target, path));
                    }
                }
            }
        }
        found.sort_by_key(|(target, _)| target.components().count());
        for (target, path) in found {
            out.extend([false, true].map(|write| Inside::Path {
                target: target.to_path_buf(),
                write,
                path: path.to_string(),
                governed: true,
            }));
        }
        out
    }

    /// What `call` meets.
    fn cell(&self, meets: &Meets<'_>, call: &Inside) -> Cell {
        match call {
            Inside::Path { target, write, .. } => self
                .ground
                .deciding(&meets.paths, target, *write)
                .map_or_else(|| meets.unlisted(), |row| row.cell),
            Inside::Part(part) => meets.listed(part),
        }
    }

    fn had(&self, meets: &Meets<'_>, call: &Inside) -> Had {
        let cell = self.cell(meets, call);
        let Some((resource, given)) = self.given else {
            return Had::exactly(cell);
        };
        // What the rows inside say by themselves, and whether one of them
        // is the row that decided.
        let (within, inside) = match call {
            // Not the row's to change, so a row that decided it goes on
            // deciding it.
            Inside::Path {
                target,
                write,
                governed: false,
                ..
            } => {
                return Had {
                    cell,
                    inside: self.ground.deciding(&meets.paths, target, *write).is_some(),
                    most: cell,
                }
            }
            Inside::Path { target, write, .. } => {
                let of = |rows| self.ground.deciding(rows, target, *write);
                let inside = |row: &PathRow| self.is_inside(resource, row, *write);
                let rows: Vec<PathRow> =
                    meets.paths.iter().filter(|r| inside(r)).cloned().collect();
                let within = of(&rows).map(|row| row.cell);
                let decided = of(&meets.paths).is_some_and(inside);
                (within, decided)
            }
            Inside::Part(part) => {
                let names = |key: &str| meets.names(key);
                let (own, whole) = (names(part), names(resource));
                let decided = own
                    .as_ref()
                    .is_some_and(|(_, at)| whole.is_none_or(|(_, whole)| *at <= whole));
                (own.map(|(cell, _)| cell), decided)
            }
        };
        let most = if !given.runs() {
            // Something turned off: what a row inside says still holds.
            if inside {
                cell
            } else {
                given
            }
        } else {
            // What ran before may go on running.
            within
                .filter(|kept| !kept.runs() && !cell.runs())
                .unwrap_or(Cell::Allow)
        };
        Had { cell, inside, most }
    }

    /// Whether `row` is for something inside the row that is set. A
    /// `read:` row for the same place still says who reads it where writing
    /// is set.
    fn is_inside(&self, resource: &str, row: &PathRow, writing: bool) -> bool {
        let Some((writes, folder)) = path_rows::parse(resource) else {
            return false;
        };
        let (root, place) = (self.ground.named(folder), self.ground.place(row));
        path_rows::covers(root, place).is_some()
            && (path_rows::covers(place, root).is_none() || writes && !row.write && !writing)
    }

    /// The rows to add to the column in `after`, which has `resource` set:
    /// first each that keeps something back, until nothing is looser than it
    /// was, then those that open again what that closed. Where no such rows
    /// do, the error is the row that would be looser.
    fn rows(&self, after: &mut Matrix) -> Result<Vec<(String, CellRule)>, String> {
        let met = self.meets(self.before);
        let calls = self.calls(&met, &self.meets(after));
        let had: Vec<Vec<Had>> = calls
            .iter()
            .map(|call| met.iter().map(|meets| self.had(meets, call)).collect())
            .collect();
        let own = after.actors.iter().position(|(a, _)| a == self.address);
        let own = own.ok_or_else(|| self.address.to_string())?;
        let named = |matrix: &Matrix, row: &str| matrix.actors[own].1.cells.contains_key(row);
        let mut rows: Vec<(String, CellRule)> = Vec::new();
        // How often each was kept back, and which were looked at to reopen.
        let mut kept = vec![0u8; calls.len()];
        let mut opened = vec![false; calls.len()];
        loop {
            let now = self.meets(after);
            let is = |i: usize, spot: usize| self.cell(&now[spot], &calls[i]);
            let spots = 0..now.len();
            let looser =
                (0..calls.len()).find(|i| spots.clone().any(|s| is(*i, s) > had[*i][s].most));
            let closed = || {
                (0..calls.len()).find(|i| {
                    !opened[*i]
                        && kept[*i] == 0
                        && spots.clone().any(|s| closer(is(*i, s), had[*i][s]))
                })
            };
            let (i, rules) = if let Some(i) = looser {
                kept[i] += 1;
                if kept[i] > 2 {
                    return Err(calls[i].row());
                }
                // Said where it is needed now, where that is enough; else
                // the strictest, everywhere and for good.
                let needed = |s: usize| (is(i, s) > had[i][s].most).then_some(had[i][s].most);
                let needed: Vec<Option<Cell>> = spots.clone().map(needed).collect();
                let held = had[i].iter().map(|had| had.most);
                let strictest = held.filter(|most| !most.runs()).min().map(CellRule::plain);
                let same = self.same_rule(&needed).filter(|_| kept[i] == 1);
                (i, vec![same, strictest])
            } else if let Some(i) = closed() {
                opened[i] = true;
                let was: Vec<Option<Cell>> = had[i]
                    .iter()
                    .map(|had| had.inside.then_some(had.cell))
                    .collect();
                (i, vec![self.same_rule(&was), self.open_everywhere(&had[i])])
            } else {
                return Ok(rows);
            };
            drop(now);
            let keeps = looser.is_some();
            for rule in rules.into_iter().flatten() {
                let row = match &calls[i] {
                    Inside::Part(part) => part.clone(),
                    Inside::Path {
                        target,
                        write,
                        path,
                        ..
                    } => {
                        // A row that opens something does not follow a link.
                        let path = if rule.cell.runs() {
                            let path = self.ground.path_of(target);
                            path.ok_or_else(|| calls[i].row())?
                        } else {
                            path.clone()
                        };
                        row_for(*write, &path)
                    }
                };
                // What the column already says there stays as it is.
                if !keeps && named(after, &row) {
                    continue;
                }
                let old = after.actors[own].1.cells.get(&row).cloned();
                after.actors[own].1.set(row.clone(), rule.clone());
                let now = self.meets(after);
                let fits = now
                    .iter()
                    .zip(&had[i])
                    .all(|(meets, had)| self.cell(meets, &calls[i]) <= had.most);
                if fits {
                    rows.retain(|(r, _)| *r != row);
                    rows.push((row, rule));
                    break;
                }
                match old {
                    Some(old) => after.actors[own].1.set(row, old),
                    None => after.actors[own].1.unset(&row),
                }
            }
        }
    }

    /// One row that says `cells`, a cell or none for each place and time,
    /// where they are one cell with one end.
    fn same_rule(&self, cells: &[Option<Cell>]) -> Option<CellRule> {
        let cell = cells.iter().flatten().next().copied()?;
        let mut end: Option<usize> = None;
        let mut in_ = Vec::new();
        let mut everywhere = false;
        for (place, said) in self.places.iter().zip(cells.chunks(self.times.len())) {
            let holds = said.iter().take_while(|c| **c == Some(cell)).count();
            if said[holds..].iter().any(Option::is_some) {
                return None;
            }
            if holds == 0 {
                continue;
            }
            if end.replace(holds).is_some_and(|end| end != holds) {
                return None;
            }
            match place {
                None => everywhere = true,
                Some(place) => in_.push(place.clone()),
            }
        }
        if everywhere {
            in_.clear();
        }
        Some(CellRule {
            cell,
            until: self.times.get(end?).copied(),
            in_,
        })
    }

    /// The strictest cell of something that runs in every place now, until
    /// it stops doing so in one.
    fn open_everywhere(&self, had: &[Had]) -> Option<CellRule> {
        let places: Vec<&[Had]> = had.chunks(self.times.len()).collect();
        let runs = |at: usize| places.iter().all(|had| had[at].cell.runs());
        runs(0).then(|| CellRule {
            cell: places
                .iter()
                .map(|had| had[0].cell)
                .min()
                .unwrap_or(Cell::Review),
            until: (0..self.times.len())
                .find(|at| !runs(*at))
                .map(|at| self.times[at]),
            in_: Vec::new(),
        })
    }
}

/// Whether what a row that goes on holding decided is stricter now.
fn closer(now: Cell, had: Had) -> bool {
    had.inside && now < had.cell && !(now.runs() && had.cell.runs())
}
