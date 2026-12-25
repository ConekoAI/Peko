//! Workspace-backed `SkillRuntime` (ADR-047 §2.4).
//!
//! Replaces the old `SkillCatalogRuntime` (which wrapped the global
//! `SkillCatalog` populated by the extension framework) with a
//! runtime that reads directly from the principal's workspace at
//! `<workspace>/skills/<name>/SKILL.md`. No registry, no adapter,
//! no catalog mutation — every `resolve_skill(name)` is a direct
//! filesystem check against the principal's own skills directory.
//!
//! ADR-047 §2.4 deletes the extension framework as a registration
//! discipline. Skills are files inside the principal's workspace;
//! the runtime's job is to point the `SkillTool` at them. The
//! principal is responsible for installation.
//!
//! **v1 limitation:** the runtime does not enumerate skills
//! eagerly — every `list_skills()` call walks the directory. That's
//! the correct trade-off for a workspace-resident registry: the
//! directory is the source of truth, and caching adds a layer that
//! has to be invalidated on every install / uninstall. Add a
//! `notify`-backed cache in a follow-up if list-time disk I/O
//! becomes hot.

use std::path::PathBuf;

use async_trait::async_trait;

use super::bundled::{bundled_skill, BUNDLED_SKILLS};
use crate::tools::builtin::paths::is_name_on_disk;
use crate::tools::builtin::skill::{
    is_page_name, PageSource, SkillEntry, SkillPage, SkillRuntime, SkillSource,
};

/// Skill definitions must be ordinary workspace files. Linked roots or
/// definitions make discovery depend on another workspace and cannot be
/// transported faithfully in a principal snapshot.
pub(crate) fn is_skill_directory(path: &std::path::Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

/// Per-principal skill lookup backed by `<workspace>/skills/`, and,
/// when built with [`WorkspaceSkillRuntime::with_bundled`], the skills
/// that ship with the runtime beneath it.
pub struct WorkspaceSkillRuntime {
    skills_dir: PathBuf,
    bundled: bool,
}

impl WorkspaceSkillRuntime {
    /// Build a runtime that resolves skills from `skills_dir`.
    ///
    /// Production callers pass `<principal_shared>/skills/`. The
    /// runtime does not require the directory to exist; a missing
    /// directory resolves to no skills.
    #[must_use]
    pub fn new(skills_dir: PathBuf) -> Self {
        Self {
            skills_dir,
            bundled: false,
        }
    }

    /// Like [`WorkspaceSkillRuntime::new`], with the runtime's bundled
    /// skills beneath the workspace: a workspace skill of the same name
    /// wins. This is what a peko's `Skill` tool uses; snapshot and seed
    /// code keeps [`WorkspaceSkillRuntime::new`], which sees the
    /// workspace alone.
    #[must_use]
    pub fn with_bundled(skills_dir: PathBuf) -> Self {
        Self {
            skills_dir,
            bundled: true,
        }
    }

    /// The directory the runtime reads from.
    #[must_use]
    pub fn skills_dir(&self) -> &std::path::Path {
        &self.skills_dir
    }

    fn has_ordinary_root(&self) -> bool {
        is_skill_directory(&self.skills_dir)
            && self
                .skills_dir
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .is_none_or(is_skill_directory)
    }
}

impl WorkspaceSkillRuntime {
    /// `skills/<name>/` in the workspace, when it is an ordinary folder of
    /// exactly that name. `name` is joined onto `skills_dir`, so it must be
    /// one plain path component: anything else (`..`, `a/b`, an absolute
    /// path, empty) would leave the skills directory, and is no skill.
    fn workspace_skill_dir(&self, name: &str) -> Option<PathBuf> {
        let skill_dir = self.skills_dir.join(name);
        (Self::is_plain_name(name)
            && self.has_ordinary_root()
            && is_name_on_disk(&skill_dir)
            && is_skill_directory(&skill_dir))
        .then_some(skill_dir)
    }

    fn resolve_workspace(&self, name: &str) -> Option<SkillEntry> {
        let skill_md = self.workspace_skill_dir(name)?.join("SKILL.md");
        if !std::fs::symlink_metadata(&skill_md).is_ok_and(|meta| meta.is_file()) {
            return None;
        }
        Some(SkillEntry {
            name: name.to_string(),
            source: SkillSource::File(skill_md),
        })
    }

    /// `skills/<name>/pages/` in the workspace, when it is an ordinary
    /// folder.
    fn workspace_pages_dir(&self, name: &str) -> Option<PathBuf> {
        let pages = self.workspace_skill_dir(name)?.join("pages");
        is_skill_directory(&pages).then_some(pages)
    }

    /// The workspace's page file `skills/<name>/pages/<page>.md`.
    fn workspace_page(&self, name: &str, page: &str) -> Option<SkillPage> {
        if !is_page_name(page) {
            return None;
        }
        let path = self.workspace_pages_dir(name)?.join(format!("{page}.md"));
        std::fs::symlink_metadata(&path)
            .is_ok_and(|meta| meta.is_file())
            .then(|| SkillPage {
                name: page.to_string(),
                source: PageSource::File(path),
            })
    }

    /// The names of the workspace's pages for skill `name`.
    fn workspace_page_names(&self, name: &str) -> Vec<String> {
        let Some(dir) = self.workspace_pages_dir(name) else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .filter_map(|entry| {
                let file = entry.file_name().to_str()?.to_string();
                let page = file.strip_suffix(".md")?;
                self.workspace_page(name, page).map(|_| page.to_string())
            })
            .collect()
    }

    /// Whether `name` is one plain path component.
    fn is_plain_name(name: &str) -> bool {
        let mut components = std::path::Path::new(name).components();
        matches!(
            (components.next(), components.next()),
            (Some(std::path::Component::Normal(_)), None)
        ) && !name.contains(['/', '\\'])
    }

    fn list_workspace(&self) -> Vec<String> {
        if !self.has_ordinary_root() {
            return Vec::new();
        }
        let read = match std::fs::read_dir(&self.skills_dir) {
            Ok(it) => it,
            Err(_) => return Vec::new(),
        };
        let mut names: Vec<String> = read
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_str()?.to_string();
                self.resolve_workspace(&name).map(|_| name)
            })
            .collect();
        names.sort();
        names
    }
}

#[async_trait]
impl SkillRuntime for WorkspaceSkillRuntime {
    fn resolve_skill(&self, name: &str) -> Option<SkillEntry> {
        self.resolve_workspace(name).or_else(|| {
            let skill = bundled_skill(name).filter(|_| self.bundled)?;
            Some(SkillEntry {
                name: skill.name.to_string(),
                source: SkillSource::Bundled(skill.text),
            })
        })
    }

    fn list_skills(&self) -> Vec<String> {
        let mut names = self.list_workspace();
        if self.bundled {
            names.extend(BUNDLED_SKILLS.iter().map(|skill| skill.name.to_string()));
            names.sort();
            names.dedup();
        }
        names
    }

    /// ADR-127 D2. A workspace skill (its own `SKILL.md`) has only its
    /// own pages. A bundled skill has its compiled pages, and a file at
    /// `skills/<name>/pages/<page>.md` adds a page or replaces the one of
    /// its name, so an owner or a seed can change one page by file.
    fn resolve_page(&self, skill: &str, page: &str) -> Option<SkillPage> {
        let entry = self.resolve_skill(skill)?;
        if let Some(found) = self.workspace_page(skill, page) {
            return Some(found);
        }
        match entry.source {
            SkillSource::File(_) => None,
            SkillSource::Bundled(_) => {
                let bundled = bundled_skill(skill)?.page(page)?;
                Some(SkillPage {
                    name: bundled.name.to_string(),
                    source: PageSource::Bundled(bundled.text),
                })
            }
        }
    }

    fn list_pages(&self, skill: &str) -> Vec<String> {
        let Some(entry) = self.resolve_skill(skill) else {
            return Vec::new();
        };
        let mut names = self.workspace_page_names(skill);
        if matches!(entry.source, SkillSource::Bundled(_)) {
            if let Some(bundled) = bundled_skill(skill) {
                names.extend(bundled.pages.iter().map(|page| page.name.to_string()));
            }
        }
        names.sort();
        names.dedup();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn linked_roots_directories_and_definitions_are_not_skills() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        make_skill(outside.path(), "external", "Other principal");
        let external = outside.path().join("external");
        std::os::unix::fs::symlink(&external, tmp.path().join("linked")).unwrap();
        std::fs::create_dir(tmp.path().join("definition")).unwrap();
        std::os::unix::fs::symlink(
            external.join("SKILL.md"),
            tmp.path().join("definition/SKILL.md"),
        )
        .unwrap();
        let runtime = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        assert!(runtime.list_skills().is_empty());
        assert!(runtime.resolve_skill("linked").is_none());
        assert!(runtime.resolve_skill("definition").is_none());
        let linked_root = tmp.path().join("skills");
        std::os::unix::fs::symlink(outside.path(), &linked_root).unwrap();
        let runtime = WorkspaceSkillRuntime::new(linked_root);
        assert!(runtime.list_skills().is_empty());
        assert!(runtime.resolve_skill("external").is_none());
    }

    fn make_skill(dir: &std::path::Path, id: &str, body: &str) {
        let skill_dir = dir.join(id);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {id}\ndescription: {body}\n---\n\n# {id}\n\nbody\n"),
        )
        .unwrap();
    }

    #[test]
    fn resolve_existing_skill() {
        let tmp = tempfile::tempdir().unwrap();
        make_skill(tmp.path(), "docker", "Docker ops");
        let rt = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        let entry = rt.resolve_skill("docker").expect("docker should resolve");
        assert_eq!(entry.name, "docker");
        assert!(
            matches!(&entry.source, SkillSource::File(path) if path.ends_with("docker/SKILL.md"))
        );
    }

    #[test]
    fn resolve_missing_skill_returns_none() {
        let tmp = tempfile::tempdir().unwrap();
        let rt = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        assert!(rt.resolve_skill("nope").is_none());
    }

    #[test]
    fn resolve_non_directory_entry_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        // Stray file at the top level — must not resolve as a skill.
        std::fs::write(tmp.path().join("stray"), b"x").unwrap();
        let rt = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        assert!(rt.resolve_skill("stray").is_none());
    }

    #[test]
    fn list_skills_returns_sorted_skills_only() {
        let tmp = tempfile::tempdir().unwrap();
        make_skill(tmp.path(), "docker", "Docker ops");
        make_skill(tmp.path(), "git", "Git workflow");
        // Stray directory without SKILL.md — excluded.
        std::fs::create_dir_all(tmp.path().join("incomplete")).unwrap();
        // Stray file — excluded.
        std::fs::write(tmp.path().join("readme.md"), b"x").unwrap();

        let rt = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        assert_eq!(rt.list_skills(), vec!["docker", "git"]);
    }

    #[test]
    fn missing_skills_dir_returns_empty() {
        let rt = WorkspaceSkillRuntime::new(std::path::PathBuf::from("/no/such/path/here"));
        assert!(rt.list_skills().is_empty());
        assert!(rt.resolve_skill("anything").is_none());
    }

    #[test]
    fn resolve_rejects_path_traversal_names() {
        let tmp = tempfile::tempdir().unwrap();
        let skills_dir = tmp.path().join("skills");
        std::fs::create_dir_all(&skills_dir).unwrap();
        // A real SKILL.md OUTSIDE the skills dir — the traversal target.
        make_skill(tmp.path(), "secret", "should never resolve");
        // A legit skill inside the skills dir.
        make_skill(&skills_dir, "docker", "Docker ops");

        let rt = WorkspaceSkillRuntime::new(skills_dir);

        // The traversal target exists on disk; it must still not resolve.
        assert!(rt.resolve_skill("../secret").is_none());
        // Other multi-component / non-plain-component shapes.
        for bad in [
            "..",
            ".",
            "",
            "nested/skill",
            "nested\\skill",
            "/etc",
            "./docker",
            "docker/",
            "docker/../secret",
        ] {
            assert!(rt.resolve_skill(bad).is_none(), "should reject {bad:?}");
        }

        // Normal single-component names still resolve.
        assert!(rt.resolve_skill("docker").is_some());
    }

    /// A skill answers only to its folder's own name, not to another
    /// spelling the disk opens the same folder under.
    #[test]
    fn a_skill_is_named_exactly_as_its_folder() {
        let tmp = tempfile::tempdir().unwrap();
        make_skill(tmp.path(), "refund", "Refunds");
        make_skill(tmp.path(), "caf\u{e9}", "Orders");
        make_skill(tmp.path(), "Peko", "Workspace's own");
        std::fs::create_dir(tmp.path().join("refund/pages")).unwrap();
        std::fs::write(tmp.path().join("refund/pages/terms.md"), "x").unwrap();
        let rt = WorkspaceSkillRuntime::with_bundled(tmp.path().to_path_buf());
        for name in ["refund", "caf\u{e9}", "Peko"] {
            assert!(rt.resolve_skill(name).is_some(), "{name}");
        }
        assert!(rt.resolve_page("refund", "terms").is_some());
        for name in ["Refund", "REFUND", "refund.", "refund ", "cafe\u{301}"] {
            assert!(rt.resolve_skill(name).is_none(), "{name}");
            assert!(rt.resolve_page(name, "terms").is_none(), "{name}");
        }
        let bundled = rt.resolve_skill("peko").unwrap();
        assert!(matches!(bundled.source, SkillSource::Bundled(_)));
    }

    #[test]
    fn list_skills_never_produces_rejected_names() {
        // Every name `list_skills` can return is a real directory entry,
        // hence a single plain component — so it always round-trips
        // through `resolve_skill`'s traversal guard.
        let tmp = tempfile::tempdir().unwrap();
        make_skill(tmp.path(), "docker", "Docker ops");
        let rt = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        for name in rt.list_skills() {
            assert!(rt.resolve_skill(&name).is_some(), "{name} should resolve");
        }
    }

    #[test]
    fn bundled_skills_sit_beneath_the_workspace_only_when_asked_for() {
        let tmp = tempfile::tempdir().unwrap();
        make_skill(tmp.path(), "docker", "Docker ops");
        let plain = WorkspaceSkillRuntime::new(tmp.path().to_path_buf());
        assert_eq!(plain.list_skills(), vec!["docker"]);
        assert!(plain.resolve_skill("coding-agents").is_none());

        let layered = WorkspaceSkillRuntime::with_bundled(tmp.path().to_path_buf());
        assert_eq!(
            layered.list_skills(),
            vec![
                "coding-agents",
                "computer-use",
                "cross-check",
                "docker",
                "peko",
                "triage"
            ]
        );
        let entry = layered.resolve_skill("coding-agents").unwrap();
        assert!(matches!(entry.source, SkillSource::Bundled(_)));
        assert!(entry.dir().is_none());
        assert!(entry.read().unwrap().contains("name: coding-agents"));

        // A missing workspace still lists the bundled skills.
        let empty = WorkspaceSkillRuntime::with_bundled(PathBuf::from("/no/such/path/here"));
        assert_eq!(
            empty.list_skills(),
            vec![
                "coding-agents",
                "computer-use",
                "cross-check",
                "peko",
                "triage"
            ]
        );
    }

    #[test]
    fn a_workspace_skill_replaces_the_bundled_one_of_its_name() {
        let tmp = tempfile::tempdir().unwrap();
        make_skill(tmp.path(), "coding-agents", "Owner's own version");
        let rt = WorkspaceSkillRuntime::with_bundled(tmp.path().to_path_buf());
        assert_eq!(
            rt.list_skills(),
            vec![
                "coding-agents",
                "computer-use",
                "cross-check",
                "peko",
                "triage"
            ]
        );
        let entry = rt.resolve_skill("coding-agents").unwrap();
        assert!(matches!(entry.source, SkillSource::File(_)));
        assert!(entry.read().unwrap().contains("Owner's own version"));
    }
}
