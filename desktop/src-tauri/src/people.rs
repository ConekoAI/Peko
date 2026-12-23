//! Runtime ADR-151 §7: one Peko folder per computer, and a place inside it
//! for each person who uses Peko here (`people/<name>/`, a whole
//! `PEKO_HOME`). People log in and out of the app; logging in opens the
//! account's place, and the engine runs in the open place only.
//!
//! `people.toml` at the top of the folder names the open place and
//! whether its person logged out of the app:
//!
//! ```toml
//! open = "be27dc44-7285-4e8d-8cc5-2ea19634b854"
//! logged_out = false
//! ```
//!
//! The runtime reads `open` (`paths::open_person_place`); `logged_out`
//! is the app's.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// The folder of places inside the Peko folder.
pub const PEOPLE: &str = "people";
/// The file naming the open place.
const PEOPLE_FILE: &str = "people.toml";
/// The no-account person's place.
pub const LOCAL: &str = "local";

// ─── people.toml ─────────────────────────────────────────────────────

/// What `people.toml` says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Open {
    /// The open place's name.
    pub name: Option<String>,
    /// Its person logged out of the app: the app shows the sign-in screen.
    pub logged_out: bool,
}

/// A place name: one plain path component, never a way out of `people/`.
fn plain_name(name: &str) -> bool {
    let mut parts = Path::new(name).components();
    !name.trim().is_empty()
        && matches!(parts.next(), Some(std::path::Component::Normal(_)))
        && parts.next().is_none()
}

/// Read `people.toml` in `folder`.
pub fn read_open(folder: &Path) -> Open {
    let Ok(text) = std::fs::read_to_string(folder.join(PEOPLE_FILE)) else {
        return Open::default();
    };
    let Ok(table) = text.parse::<toml::Table>() else {
        return Open::default();
    };
    Open {
        name: table
            .get("open")
            .and_then(toml::Value::as_str)
            .map(|n| n.trim().to_string())
            .filter(|n| plain_name(n)),
        logged_out: table
            .get("logged_out")
            .and_then(toml::Value::as_bool)
            .unwrap_or(false),
    }
}

/// Write `people.toml` in `folder`.
pub fn write_open(folder: &Path, name: &str, logged_out: bool) -> std::io::Result<()> {
    if !plain_name(name) {
        return Err(std::io::Error::other(format!("not a place name: {name}")));
    }
    let quoted = toml::Value::String(name.to_string());
    let text = format!(
        "# Whose place in this Peko folder is open (Peko Chat writes it;\n\
         # `peko` and the engine use the open place).\n\
         open = {quoted}\n\
         logged_out = {logged_out}\n"
    );
    crate::storage::replace_file(&folder.join(PEOPLE_FILE), text.as_bytes())
}

/// Whether `folder` keeps its people in places.
pub fn has_people(folder: &Path) -> bool {
    folder.join(PEOPLE).is_dir()
}

/// The open place of `folder`, when it is there.
pub fn open_place(folder: &Path) -> Option<PathBuf> {
    let name = read_open(folder).name?;
    let place = folder.join(PEOPLE).join(name);
    place.is_dir().then_some(place)
}

// ─── Places ──────────────────────────────────────────────────────────

/// One person's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    pub dir: PathBuf,
    pub name: String,
    /// The PekoHub account its person is, `None` for the no-account person.
    pub account: Option<String>,
    /// How many pekos it has.
    pub pekos: u32,
}

/// The PekoHub account a place's person is: its local user's Hub ID, as
/// the engine keeps it (`runtime/actors.json`).
pub fn place_account(place: &Path) -> Option<String> {
    let text = std::fs::read_to_string(place.join("runtime").join("actors.json")).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let list = match &value {
        serde_json::Value::Array(list) => list.clone(),
        serde_json::Value::Object(map) => map
            .values()
            .find_map(|v| v.as_array().cloned())
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    list.iter().find_map(|actor| {
        let info = actor.get("info").unwrap_or(actor);
        let local = info.get("local_id").and_then(|v| v.as_str()) == Some("local");
        let user = info.get("kind").and_then(|v| v.as_str()) == Some("user");
        (local && user)
            .then(|| info.get("hub_id").and_then(|v| v.as_str()))
            .flatten()
            .filter(|id| !id.trim().is_empty())
            .map(str::to_owned)
    })
}

/// Every place in `folder`, by name.
pub fn places(folder: &Path) -> Vec<Place> {
    let Ok(read) = std::fs::read_dir(folder.join(PEOPLE)) else {
        return Vec::new();
    };
    let mut out: Vec<Place> = read
        .filter_map(Result::ok)
        .filter(|e| e.path().is_dir())
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            plain_name(&name).then(|| {
                let dir = e.path();
                Place {
                    account: place_account(&dir),
                    pekos: crate::home::count_pekos(&dir),
                    name,
                    dir,
                }
            })
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// A name in `folder/people` no place has yet: `name`, else `name-2`, ...
fn free_name(folder: &Path, name: &str) -> String {
    let people = folder.join(PEOPLE);
    let mut candidate = name.to_string();
    let mut n = 2;
    while people.join(&candidate).exists() {
        candidate = format!("{name}-{n}");
        n += 1;
    }
    candidate
}

/// Make a new, empty place, private to this user on Unix.
pub fn new_place(folder: &Path, name: &str) -> std::io::Result<Place> {
    let name = free_name(folder, if plain_name(name) { name } else { LOCAL });
    let dir = folder.join(PEOPLE).join(&name);
    make_private_dir(&dir)?;
    Ok(Place {
        dir,
        name,
        account: None,
        pekos: 0,
    })
}

fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// A place a stopped sign-in made goes, while nothing is in it yet: no
/// account and no pekos. Anything else stays. Whether it went.
pub fn discard_if_empty(folder: &Path, name: &str) -> bool {
    if !plain_name(name) {
        return false;
    }
    let dir = folder.join(PEOPLE).join(name);
    if !dir.is_dir() || place_account(&dir).is_some() || crate::home::count_pekos(&dir) > 0 {
        return false;
    }
    std::fs::remove_dir_all(&dir).is_ok()
}

/// Where an account signs in (A2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Landing {
    /// Its own place.
    Own(Place),
    /// The no-account place: it becomes the account's, or the engine
    /// asks D5's question first when it has pekos.
    Local(Place),
    /// A new place.
    New,
}

/// A2: the account's own place, else a no-account place (the open one
/// first, then `local`), else a new one.
pub fn landing(folder: &Path, account: &str, open: Option<&str>) -> Landing {
    let all = places(folder);
    if let Some(own) = all.iter().find(|p| p.account.as_deref() == Some(account)) {
        return Landing::Own(own.clone());
    }
    let local = |name: Option<&str>| {
        all.iter()
            .find(|p| p.account.is_none() && Some(p.name.as_str()) == name)
            .cloned()
    };
    local(open)
        .or_else(|| local(Some(LOCAL)))
        .or_else(|| all.iter().find(|p| p.account.is_none()).cloned())
        .map_or(Landing::New, Landing::Local)
}

/// The no-account place to open for *Use without an account* (A3):
/// `local`, else any, else `None` (make one).
pub fn local_place(folder: &Path) -> Option<Place> {
    let all = places(folder);
    all.iter()
        .find(|p| p.account.is_none() && p.name == LOCAL)
        .or_else(|| all.iter().find(|p| p.account.is_none()))
        .cloned()
}

// ─── Upgrade (A5) ────────────────────────────────────────────────────

/// What an upgrade did.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Upgraded {
    /// The place opened.
    pub open: String,
    /// Folders left where they were, with why.
    pub left: Vec<String>,
}

/// Where an engine without `PEKO_HOME` kept its data and cache: the
/// system's folders, moved into the place with the rest.
#[derive(Debug, Clone, Default)]
pub struct SystemDirs {
    pub data: Option<PathBuf>,
    pub cache: Option<PathBuf>,
}

/// A5: move an old Peko folder into places. `folder` is the Peko folder;
/// `was_open` the folder the app used last; `others` the folders the
/// pointer listed (`~/.peko-miz`); `system` the system folders the
/// engine used when it ran with no `PEKO_HOME` (only for `folder`).
/// `None` when there is nothing to move (places already, or a new
/// computer). Refused while an engine runs in any of them.
pub fn upgrade(
    folder: &Path,
    was_open: &Path,
    others: &[PathBuf],
    system: &SystemDirs,
    engine_running: impl Fn(&Path) -> bool,
) -> Result<Option<Upgraded>, String> {
    if has_people(folder) {
        return Ok(None);
    }
    let others: Vec<&PathBuf> = others
        .iter()
        .filter(|o| o.as_path() != folder && o.is_dir() && crate::home::looks_like_peko(o))
        .collect();
    let root_is_peko = crate::home::looks_like_peko(folder);
    if !root_is_peko && others.is_empty() {
        return Ok(None);
    }
    if engine_running(folder) || others.iter().any(|o| engine_running(o)) {
        return Err("an engine is running in the Peko folder; it moves once that stops".into());
    }

    std::fs::create_dir_all(folder.join(PEOPLE)).map_err(|e| e.to_string())?;
    let mut done = Upgraded::default();
    let mut open = None;

    if root_is_peko {
        let name = place_account(folder).unwrap_or_else(|| LOCAL.to_string());
        let place = folder.join(PEOPLE).join(&name);
        move_contents_into(folder, &place).map_err(|e| {
            let _ = std::fs::remove_dir(folder.join(PEOPLE));
            format!("could not move {} into its place: {e}", folder.display())
        })?;
        bring_system_dirs(&place, system, &mut done.left);
        if was_open == folder {
            open = Some(name.clone());
        }
        done.open = name;
    }

    for other in others {
        let name = free_name(
            folder,
            &place_account(other).unwrap_or_else(|| LOCAL.to_string()),
        );
        let place = folder.join(PEOPLE).join(&name);
        match move_dir(other, &place) {
            Ok(()) => {
                if was_open == other.as_path() {
                    open = Some(name.clone());
                }
                if done.open.is_empty() {
                    done.open = name;
                }
            }
            Err(e) => done.left.push(format!("{}: {e}", other.display())),
        }
    }

    if let Some(open) = open {
        done.open = open;
    }
    if done.open.is_empty() {
        return Ok(None);
    }
    write_open(folder, &done.open, false).map_err(|e| e.to_string())?;
    Ok(Some(done))
}

/// Move everything in `folder` but its places into `place`. Undone on
/// failure, so the folder is either moved or as it was.
fn move_contents_into(folder: &Path, place: &Path) -> std::io::Result<()> {
    make_private_dir(place)?;
    let entries: Vec<_> = std::fs::read_dir(folder)?
        .filter_map(Result::ok)
        .map(|e| e.file_name())
        .filter(|n| n != PEOPLE && n != PEOPLE_FILE)
        .collect();
    let mut moved = Vec::new();
    for name in entries {
        if let Err(e) = std::fs::rename(folder.join(&name), place.join(&name)) {
            for back in moved.iter().rev() {
                let _ = std::fs::rename(place.join(back), folder.join(back));
            }
            let _ = std::fs::remove_dir(place);
            return Err(e);
        }
        moved.push(name);
    }
    Ok(())
}

/// The engine kept its data and cache in the system's folders when it ran
/// with no `PEKO_HOME`; a place keeps them as `data/` and `cache/`. Data
/// already in `data/` from an earlier `PEKO_HOME` run is kept aside.
fn bring_system_dirs(place: &Path, system: &SystemDirs, left: &mut Vec<String>) {
    for (from, to) in [(&system.data, "data"), (&system.cache, "cache")] {
        let Some(from) = from.as_ref().filter(|f| f.is_dir()) else {
            continue;
        };
        let dest = place.join(to);
        if dest.exists() {
            let aside = place.join(format!("{to}-before-upgrade"));
            if let Err(e) = std::fs::rename(&dest, &aside) {
                left.push(format!("{}: {e}", from.display()));
                continue;
            }
        }
        if let Err(e) = move_dir(from, &dest) {
            left.push(format!("{}: {e}", from.display()));
        }
    }
}

/// Move a folder: a rename, else (another drive) a copy, then removing
/// the original.
fn move_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    if to.exists() {
        return Err(std::io::Error::other(format!(
            "{} is there already",
            to.display()
        )));
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    if let Err(e) = copy_dir(from, to) {
        let _ = std::fs::remove_dir_all(to);
        return Err(e);
    }
    std::fs::remove_dir_all(from)
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let dest = to.join(entry.file_name());
        if kind.is_dir() {
            copy_dir(&entry.path(), &dest)?;
        } else if kind.is_symlink() {
            let target = std::fs::read_link(entry.path())?;
            #[cfg(unix)]
            std::os::unix::fs::symlink(target, &dest)?;
            #[cfg(windows)]
            {
                let _ = target;
                std::fs::copy(entry.path(), &dest)?;
            }
        } else {
            std::fs::copy(entry.path(), &dest)?;
        }
    }
    Ok(())
}

/// Whether an engine answers in `folder`.
#[cfg(unix)]
pub fn engine_running(folder: &Path) -> bool {
    let socket = folder.join("run").join("daemon.sock");
    socket.exists()
        && std::os::unix::net::UnixDatagram::unbound()
            .and_then(|s| s.connect(&socket))
            .is_ok()
}

/// Whether an engine answers: on Windows its pipe is per user, not per
/// folder, so any engine counts.
#[cfg(windows)]
pub fn engine_running(_folder: &Path) -> bool {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(crate::ipc::transport::pipe_name())
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(place: &Path, hub_id: Option<&str>) {
        std::fs::create_dir_all(place.join("runtime")).unwrap();
        let hub = hub_id.map_or("null".to_string(), |h| format!("{h:?}"));
        std::fs::write(
            place.join("runtime/actors.json"),
            format!(
                r#"[{{"info":{{"local_id":"prin_1","kind":"principal","hub_id":"x"}}}},
                   {{"info":{{"local_id":"local","kind":"user","hub_id":{hub}}}}}]"#
            ),
        )
        .unwrap();
        std::fs::write(place.join("models.toml"), "").unwrap();
    }

    #[test]
    fn people_toml_names_a_place_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        assert_eq!(read_open(folder), Open::default());
        std::fs::create_dir_all(folder.join("people/local")).unwrap();
        // Another write's temporary file, left behind, is not in the way.
        std::fs::create_dir(folder.join("people.toml.tmp")).unwrap();
        write_open(folder, "local", false).unwrap();
        assert_eq!(open_place(folder), Some(folder.join("people/local")));
        write_open(folder, "local", true).unwrap();
        assert!(read_open(folder).logged_out);
        for bad in ["../x", "/etc", "", "a/b"] {
            assert!(write_open(folder, bad, false).is_err(), "{bad:?}");
        }
        std::fs::write(folder.join(PEOPLE_FILE), "open = \"../../etc\"\n").unwrap();
        assert_eq!(open_place(folder), None);
    }

    #[test]
    fn an_account_lands_on_its_own_place_else_the_no_account_one() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        assert_eq!(landing(folder, "acct-miz", None), Landing::New);

        person(&folder.join("people/local"), None);
        match landing(folder, "acct-miz", Some("local")) {
            Landing::Local(p) => assert_eq!(p.name, "local"),
            other => panic!("{other:?}"),
        }

        person(&folder.join("people/rlsn"), Some("acct-rlsn"));
        person(&folder.join("people/miz"), Some("acct-miz"));
        match landing(folder, "acct-miz", Some("rlsn")) {
            Landing::Own(p) => assert_eq!(p.name, "miz"),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            local_place(folder).map(|p| p.name).as_deref(),
            Some("local")
        );

        // The no-account place that brought its pekos is the account's now.
        person(&folder.join("people/local"), Some("acct-ada"));
        assert_eq!(landing(folder, "acct-new", Some("rlsn")), Landing::New);
        assert_eq!(local_place(folder), None);
        assert_eq!(new_place(folder, LOCAL).unwrap().name, "local-2");
    }

    #[test]
    fn a_place_a_stopped_sign_in_made_goes_only_while_empty() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path();
        let empty = new_place(folder, "acct-miz").unwrap();
        assert!(discard_if_empty(folder, &empty.name));
        assert!(!folder.join("people/acct-miz").exists());
        // Signed in meanwhile, or given a peko: it stays.
        person(&folder.join("people/acct-ada"), Some("acct-ada"));
        assert!(!discard_if_empty(folder, "acct-ada"));
        let with_peko = new_place(folder, "local").unwrap();
        std::fs::create_dir_all(with_peko.dir.join("pekos/kit")).unwrap();
        assert!(!discard_if_empty(folder, "local"));
        assert!(!discard_if_empty(folder, "../people"));
    }

    #[test]
    fn an_old_folder_moves_into_places() {
        let tmp = tempfile::tempdir().unwrap();
        let folder = tmp.path().join(".peko");
        person(&folder, Some("acct-rlsn"));
        std::fs::create_dir_all(folder.join("data/sessions")).unwrap();
        let miz = tmp.path().join(".peko-miz");
        person(&miz, Some("acct-miz"));
        let empty = tmp.path().join(".peko-empty");
        std::fs::create_dir_all(&empty).unwrap();
        let data = tmp.path().join("AppSupport/peko");
        std::fs::create_dir_all(data.join("pekos/ada")).unwrap();
        let system = SystemDirs {
            data: Some(data.clone()),
            cache: None,
        };

        assert!(
            upgrade(&folder, &folder, &[], &system, |_| true).is_err(),
            "engine runs"
        );
        assert!(!has_people(&folder), "nothing moved");

        let done = upgrade(
            &folder,
            &miz,
            &[folder.clone(), miz.clone(), empty.clone()],
            &system,
            |_| false,
        )
        .unwrap()
        .unwrap();
        assert_eq!(done.open, "acct-miz");
        assert!(done.left.is_empty(), "{:?}", done.left);
        let rlsn = folder.join("people/acct-rlsn");
        assert!(rlsn.join("models.toml").exists());
        assert!(
            rlsn.join("data/pekos/ada").is_dir(),
            "the system data came along"
        );
        assert!(
            rlsn.join("data-before-upgrade/sessions").is_dir(),
            "kept aside"
        );
        assert!(!data.exists());
        assert!(folder.join("people/acct-miz/models.toml").exists());
        assert!(!miz.exists());
        assert!(empty.exists(), "not a Peko folder: left alone");
        assert_eq!(read_open(&folder).name.as_deref(), Some("acct-miz"));
        assert_eq!(
            std::fs::read_dir(&folder)
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect::<std::collections::BTreeSet<_>>(),
            ["people", "people.toml"]
                .into_iter()
                .map(String::from)
                .collect()
        );

        assert_eq!(
            upgrade(&folder, &folder, &[], &system, |_| false),
            Ok(None),
            "once"
        );
    }

    #[test]
    fn a_new_computer_has_nothing_to_move() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            upgrade(tmp.path(), tmp.path(), &[], &SystemDirs::default(), |_| {
                false
            }),
            Ok(None)
        );
        assert!(!has_people(tmp.path()));
    }
}
