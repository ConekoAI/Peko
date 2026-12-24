//! `read:` and `write:` rows of the access matrix (ADR-113 D4, ADR-134
//! D5, D6): which one decides a path.
//!
//! Columns count in rank order, as for every other row. In a column the
//! longest row that covers the path decides, so a file can be kept out of a
//! shared folder, or shared out of a closed one. A `write:` row that runs
//! gives reading too, and what a closer `read:` row keeps from a run may not
//! be overwritten by it either.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};

use super::floor;
use super::matrix::{Cell, Column, Selector};

/// One path row in force for an actor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathRow {
    /// The column it is in, and that column's place in the actor's rank.
    pub from: Selector,
    rank: usize,
    /// A `write:` row; `read:` otherwise.
    pub write: bool,
    /// Workspace-relative.
    pub path: String,
    pub cell: Cell,
}

/// `read:<path>` or `write:<path>` taken apart: whether it writes, and the
/// path.
#[must_use]
pub fn parse(resource: &str) -> Option<(bool, &str)> {
    match resource.split_once(':')? {
        ("read", path) => Some((false, path)),
        ("write", path) => Some((true, path)),
        _ => None,
    }
}

impl PathRow {
    /// The row as the matrix keeps it.
    #[must_use]
    pub fn resource(&self) -> String {
        let kind = if self.write { "write" } else { "read" };
        format!("{kind}:{}", self.path)
    }

    /// The path the row holds for. A row that keeps something back holds
    /// where its path leads; one that shares does not follow a link, so
    /// that a link made later shares nothing the owner did not name. With an
    /// empty `workspace`, its path as written.
    pub(super) fn place(&self, workspace: &Path) -> Cow<'_, Path> {
        if workspace.as_os_str().is_empty() {
            return Cow::Borrowed(Path::new(&self.path));
        }
        let mut full = workspace.to_path_buf();
        full.extend(self.path.split('/'));
        Cow::Owned(if self.cell.runs() {
            full
        } else {
            floor::resolve(&full)
        })
    }
}

/// The path rows of `layers`, highest first, that hold now. A row a higher
/// column has too counts only there.
#[must_use]
pub fn in_force(
    layers: &[(Selector, &Column)],
    conversation: Option<&str>,
    now: DateTime<Utc>,
) -> Vec<PathRow> {
    let mut rows: Vec<PathRow> = Vec::new();
    for (rank, (from, column)) in layers.iter().enumerate() {
        for (key, rule) in column.ordered() {
            let Some((write, path)) = parse(key).filter(|_| rule.holds(now, conversation)) else {
                continue;
            };
            if !rows.iter().any(|r| r.write == write && r.path == path) {
                rows.push(PathRow {
                    from: from.clone(),
                    rank,
                    write,
                    path: path.to_string(),
                    cell: rule.cell,
                });
            }
        }
    }
    rows
}

/// How many folders deep `place` is when it is `target` or above it.
pub(super) fn covers(place: &Path, target: &Path) -> Option<usize> {
    let mut parts = target.components();
    let mut depth = 0;
    for part in place.components() {
        let (a, b) = (part.as_os_str(), parts.next()?.as_os_str());
        if a != b && !floor::same_name(&a.to_string_lossy(), &b.to_string_lossy()) {
            return None;
        }
        depth += 1;
    }
    Some(depth)
}

/// The row that decides reading (or writing) `target`, and how deep it is.
/// `None`: no column names it. Both paths must be [`floor::resolve`]d.
#[must_use]
pub fn deciding<'a>(
    rows: &'a [PathRow],
    workspace: &Path,
    target: &Path,
    write: bool,
) -> Option<(&'a PathRow, usize)> {
    deciding_at(rows, &|row| row.place(workspace), target, write)
}

/// [`deciding`] with each row's place looked up by `place`.
pub(super) fn deciding_at<'a>(
    rows: &'a [PathRow],
    place: &dyn Fn(&'a PathRow) -> Cow<'a, Path>,
    target: &Path,
    write: bool,
) -> Option<(&'a PathRow, usize)> {
    let first = |of: &dyn Fn(&PathRow) -> bool| {
        rows.iter()
            .filter(|row| of(row))
            .filter_map(|row| Some((row, covers(&place(row), target)?)))
            // Of a `read:` and a `write:` row for one path, `read:` says
            // what reading may do. Of two names for one place, the stricter
            // decides.
            .min_by_key(|(row, depth)| (row.rank, Reverse(*depth), row.write, row.cell))
    };
    let reads = first(&|row| !row.write || row.cell.runs());
    if !write {
        return reads;
    }
    let writes = first(&|row| row.write);
    match (reads, writes) {
        (Some((read, at)), Some((row, depth)))
            if !read.cell.runs() && (read.rank, Reverse(at)) < (row.rank, Reverse(depth)) =>
        {
            Some((read, at))
        }
        (Some((read, at)), None) if !read.cell.runs() => Some((read, at)),
        (_, writes) => writes,
    }
}

/// Where the answer may change at `root` or below it: `root` itself, each
/// row's path there and each of `more`, with what `allows` says of it. The
/// longest that covers a path has that path's answer.
pub fn marks(
    rows: &[PathRow],
    more: Option<PathBuf>,
    workspace: &Path,
    root: &Path,
    allows: &dyn Fn(&Path) -> bool,
) -> Vec<(PathBuf, bool)> {
    let mut places: Vec<PathBuf> = rows
        .iter()
        .map(|row| row.place(workspace).into_owned())
        .chain(more)
        .filter(|place| covers(root, place).is_some())
        .chain([root.to_path_buf()])
        .collect();
    places.sort();
    places.dedup();
    places
        .into_iter()
        .map(|place| {
            let allowed = allows(&place);
            (place, allowed)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security::access::Access;

    fn decided(text: &str, actor: &str, path: &str) -> [Option<String>; 2] {
        let matrix = Access::parse(text).unwrap().matrix;
        let same = |a: &str, b: &str| a == b;
        let who = matrix.who(actor, None, &same);
        let rows = in_force(&matrix.chain(&who), None, Utc::now());
        // As callers do: on Windows this also names the drive.
        let ws = floor::resolve(Path::new("/no/such/workspace"));
        let target = floor::resolve(&ws.join(path));
        [false, true].map(|write| {
            deciding(&rows, &ws, &target, write)
                .map(|(row, _)| format!("{} {}", row.resource(), row.cell.as_str()))
        })
    }

    /// Rank first, then length; names are whole folder names.
    #[test]
    fn the_first_column_and_its_longest_row_decide() {
        let text = "version = 2\n[visitors.cells]\n\"read:a\" = \"review\"\n\"read:a/b/c\" = \"ask\"\n\
                    \"write:a/b\" = \"review\"\n[actor.\"user:hub:ana\".cells]\n\"read:a/b\" = \"deny\"\n";
        let some = |s: &str| Some(s.to_string());
        for (actor, path, read, write) in [
            ("user:hub:x", "a/f", some("read:a review"), None),
            ("user:hub:x", "a/bc", some("read:a review"), None),
            (
                "user:hub:x",
                "a/b/f",
                some("write:a/b review"),
                some("write:a/b review"),
            ),
            (
                "user:hub:x",
                "a/b/c/f",
                some("read:a/b/c ask"),
                some("read:a/b/c ask"),
            ),
            (
                "user:hub:ana",
                "a/b/c/f",
                some("read:a/b deny"),
                some("read:a/b deny"),
            ),
            ("user:hub:ana", "a/f", some("read:a review"), None),
            ("user:hub:ana", "z", None, None),
        ] {
            assert_eq!(decided(text, actor, path), [read, write], "{actor} {path}");
        }
    }
}
