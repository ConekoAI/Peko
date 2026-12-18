//! Annotations on a conversation's messages (ADR-155 D1), kept on this
//! computer.
//!
//! One `annotations.json` per channel, beside `read_marks.json` at
//! `<runtime_dir>/channels/<channel_id>/annotations.json`. An annotation
//! is a short text on one message, written by one of the owner's pekos
//! or by the owner, for the owner alone.
//!
//! It is **not a post**: it is never written to the conversation's log,
//! never signed, never sent to the conversation's other computers, wakes
//! no one and is never unread. Nothing in the tunnel reads this file.
//!
//! - **One author, one label, one message** holds one annotation; writing
//!   it again replaces it (same `id`).
//! - Text is at most [`MAX_TEXT_CHARS`] characters, a label at most
//!   [`MAX_LABEL_CHARS`], and one author keeps at most
//!   [`MAX_PER_AUTHOR_PER_MESSAGE`] annotations on one message.
//! - `rev` goes up by one with every change, so a client that polls can
//!   tell when to read again.
//!
//! Writes go through [`crate::ChannelStore::annotate`] and
//! [`crate::ChannelStore::remove_annotation`], which hold a file lock
//! across load → change → save (the `read_marks.rs` convention).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncWriteExt;

use crate::port::{ChannelError, Result};

/// Longest annotation text, in characters.
pub const MAX_TEXT_CHARS: usize = 2_000;
/// Longest label, in characters.
pub const MAX_LABEL_CHARS: usize = 24;
/// Most annotations one author keeps on one message.
pub const MAX_PER_AUTHOR_PER_MESSAGE: usize = 8;

/// One annotation: a note on the message `on`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Annotation {
    /// Stable id (`ann_…`), kept when the annotation is replaced.
    pub id: String,
    /// The `msg_id` of the message it is on.
    pub on: String,
    /// A few words saying what the text is ("English", "Note"); empty
    /// when none was given.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    pub text: String,
    /// Its author's address on this computer (`principal:local:<id>` for
    /// a peko, `user:local:local` for the owner).
    pub by: String,
    /// Its author's name when it was written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_name: Option<String>,
    /// When it was written or last replaced (RFC 3339).
    pub at: String,
}

/// What an author asks to be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnotationWrite {
    pub on: String,
    pub label: Option<String>,
    pub text: String,
    pub by: String,
    pub by_name: Option<String>,
}

/// Which annotation to remove.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AnnotationRef {
    /// By its id, whoever wrote it.
    Id(String),
    /// `by`'s annotation on `on` under `label` (`None`: the unlabelled one).
    Own {
        on: String,
        by: String,
        label: Option<String>,
    },
}

/// A channel's annotations with their revision.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelAnnotations {
    /// Goes up by one with every change; `0` when nothing was ever written.
    #[serde(default)]
    pub rev: u64,
    /// Oldest first.
    #[serde(default)]
    pub annotations: Vec<Annotation>,
}

/// A label as stored: trimmed, inner whitespace collapsed.
fn clean_label(label: Option<&str>) -> std::result::Result<String, String> {
    let label = label
        .unwrap_or_default()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if label.chars().count() > MAX_LABEL_CHARS {
        return Err(format!(
            "a label is at most {MAX_LABEL_CHARS} characters; this one has {}",
            label.chars().count()
        ));
    }
    Ok(label)
}

impl ChannelAnnotations {
    /// The annotations on message `msg_id`, oldest first.
    pub fn on(&self, msg_id: &str) -> Vec<&Annotation> {
        self.annotations.iter().filter(|a| a.on == msg_id).collect()
    }

    /// Write `write`: replaces its author's annotation with the same
    /// label on the same message, else adds one. `now` is RFC 3339.
    ///
    /// # Errors
    ///
    /// A sentence naming the limit that was passed.
    pub fn put(
        &mut self,
        write: AnnotationWrite,
        now: &str,
    ) -> std::result::Result<Annotation, String> {
        let text = write.text.trim();
        if text.is_empty() {
            return Err("an annotation needs text".into());
        }
        let length = text.chars().count();
        if length > MAX_TEXT_CHARS {
            return Err(format!(
                "an annotation is at most {MAX_TEXT_CHARS} characters; this one has {length}"
            ));
        }
        let label = clean_label(write.label.as_deref())?;
        let existing = self
            .annotations
            .iter()
            .position(|a| a.on == write.on && a.by == write.by && a.label == label);
        let stored = match existing {
            Some(i) => {
                let a = &mut self.annotations[i];
                a.text = text.to_string();
                a.by_name = write.by_name;
                a.at = now.to_string();
                a.clone()
            }
            None => {
                let held = self
                    .annotations
                    .iter()
                    .filter(|a| a.on == write.on && a.by == write.by)
                    .count();
                if held >= MAX_PER_AUTHOR_PER_MESSAGE {
                    return Err(format!(
                        "one author keeps at most {MAX_PER_AUTHOR_PER_MESSAGE} annotations on \
                         one message; replace one (same label) or remove one first"
                    ));
                }
                let a = Annotation {
                    id: format!("ann_{}", uuid::Uuid::new_v4().simple()),
                    on: write.on,
                    label,
                    text: text.to_string(),
                    by: write.by,
                    by_name: write.by_name,
                    at: now.to_string(),
                };
                self.annotations.push(a.clone());
                a
            }
        };
        self.rev += 1;
        Ok(stored)
    }

    /// Remove the annotation `which` names; the one removed, if any.
    ///
    /// # Errors
    ///
    /// A label longer than the limit.
    pub fn remove(
        &mut self,
        which: &AnnotationRef,
    ) -> std::result::Result<Option<Annotation>, String> {
        let position = match which {
            AnnotationRef::Id(id) => self.annotations.iter().position(|a| a.id == *id),
            AnnotationRef::Own { on, by, label } => {
                let label = clean_label(label.as_deref())?;
                self.annotations
                    .iter()
                    .position(|a| a.on == *on && a.by == *by && a.label == label)
            }
        };
        Ok(position.map(|i| {
            self.rev += 1;
            self.annotations.remove(i)
        }))
    }

    // -----------------------------------------------------------------
    // Persistence
    // -----------------------------------------------------------------

    /// Standard location of the annotations file inside a channel directory.
    pub fn path_in(channel_dir: &Path) -> PathBuf {
        channel_dir.join("annotations.json")
    }

    /// Load from `<channel_dir>/annotations.json`; empty when absent.
    pub async fn load(channel_dir: &Path) -> Result<Self> {
        let path = Self::path_in(channel_dir);
        match fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| ChannelError::Cursor(format!("decode {}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(ChannelError::Cursor(format!(
                "read {}: {e}",
                path.display()
            ))),
        }
    }

    /// Persist atomically: pid-suffixed tmp file, fsync, rename (the
    /// `read_marks.rs` convention).
    pub async fn save(&self, channel_dir: &Path) -> Result<()> {
        let path = Self::path_in(channel_dir);
        fs::create_dir_all(channel_dir).await?;
        let tmp = channel_dir.join(format!(".annotations.json.{}.tmp", std::process::id()));
        let bytes = serde_json::to_vec_pretty(self)?;
        {
            let mut f = fs::File::create(&tmp)
                .await
                .map_err(|e| ChannelError::Cursor(format!("create {}: {e}", tmp.display())))?;
            f.write_all(&bytes)
                .await
                .map_err(|e| ChannelError::Cursor(format!("write {}: {e}", tmp.display())))?;
            f.sync_all()
                .await
                .map_err(|e| ChannelError::Cursor(format!("fsync {}: {e}", tmp.display())))?;
        }
        fs::rename(&tmp, &path).await.map_err(|e| {
            ChannelError::Cursor(format!(
                "rename {} -> {}: {e}",
                tmp.display(),
                path.display()
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-12-16T10:00:00Z";

    fn write(on: &str, by: &str, label: Option<&str>, text: &str) -> AnnotationWrite {
        AnnotationWrite {
            on: on.into(),
            label: label.map(str::to_string),
            text: text.into(),
            by: by.into(),
            by_name: Some("Ada".into()),
        }
    }

    #[test]
    fn same_author_and_label_replaces_and_keeps_the_id() {
        let mut all = ChannelAnnotations::default();
        let first = all
            .put(
                write("msg_a", "principal:local:p1", Some("English"), "Hello"),
                NOW,
            )
            .unwrap();
        assert_eq!(all.rev, 1);
        let again = all
            .put(
                write(
                    "msg_a",
                    "principal:local:p1",
                    Some(" English "),
                    "Hello there",
                ),
                "2026-12-16T10:01:00Z",
            )
            .unwrap();
        assert_eq!(again.id, first.id);
        assert_eq!(again.text, "Hello there");
        assert_eq!(again.at, "2026-12-16T10:01:00Z");
        assert_eq!(all.annotations.len(), 1);
        assert_eq!(all.rev, 2);
        // Another label, another author and another message each add one.
        all.put(write("msg_a", "principal:local:p1", Some("Note"), "n"), NOW)
            .unwrap();
        all.put(
            write("msg_a", "user:local:local", Some("English"), "mine"),
            NOW,
        )
        .unwrap();
        all.put(
            write("msg_b", "principal:local:p1", Some("English"), "b"),
            NOW,
        )
        .unwrap();
        all.put(write("msg_a", "principal:local:p1", None, "bare"), NOW)
            .unwrap();
        assert_eq!(all.annotations.len(), 5);
        assert_eq!(all.on("msg_a").len(), 4);
        assert_eq!(all.on("msg_b").len(), 1);
        assert!(all.on("msg_c").is_empty());
    }

    #[test]
    fn limits_are_named_in_the_refusal() {
        let mut all = ChannelAnnotations::default();
        let long = "x".repeat(MAX_TEXT_CHARS + 1);
        assert!(all
            .put(write("msg_a", "p", None, &long), NOW)
            .unwrap_err()
            .contains("2000"));
        assert!(all
            .put(write("msg_a", "p", None, &"é".repeat(MAX_TEXT_CHARS)), NOW)
            .is_ok());
        assert!(all
            .put(write("msg_a", "p", Some(&"l".repeat(25)), "t"), NOW)
            .unwrap_err()
            .contains("24"));
        assert!(all.put(write("msg_a", "p", None, "   "), NOW).is_err());
        let mut all = ChannelAnnotations::default();
        for i in 0..MAX_PER_AUTHOR_PER_MESSAGE {
            all.put(write("msg_a", "p", Some(&format!("l{i}")), "t"), NOW)
                .unwrap();
        }
        assert!(all
            .put(write("msg_a", "p", Some("one more"), "t"), NOW)
            .unwrap_err()
            .contains("at most 8"));
        // Replacing one of the eight still works, as does another author.
        assert!(all.put(write("msg_a", "p", Some("l0"), "new"), NOW).is_ok());
        assert!(all.put(write("msg_a", "q", Some("x"), "t"), NOW).is_ok());
        assert!(all.put(write("msg_b", "p", Some("x"), "t"), NOW).is_ok());
    }

    #[test]
    fn remove_by_id_or_by_author_and_label() {
        let mut all = ChannelAnnotations::default();
        let a = all
            .put(write("msg_a", "p", Some("English"), "t"), NOW)
            .unwrap();
        all.put(write("msg_a", "p", None, "bare"), NOW).unwrap();
        let rev = all.rev;
        assert_eq!(
            all.remove(&AnnotationRef::Id("ann_missing".into()))
                .unwrap(),
            None
        );
        assert_eq!(all.rev, rev, "nothing changed");
        assert_eq!(
            all.remove(&AnnotationRef::Own {
                on: "msg_a".into(),
                by: "someone-else".into(),
                label: Some("English".into()),
            })
            .unwrap(),
            None
        );
        let removed = all
            .remove(&AnnotationRef::Id(a.id.clone()))
            .unwrap()
            .unwrap();
        assert_eq!(removed.id, a.id);
        assert_eq!(all.rev, rev + 1);
        let bare = all
            .remove(&AnnotationRef::Own {
                on: "msg_a".into(),
                by: "p".into(),
                label: None,
            })
            .unwrap()
            .unwrap();
        assert_eq!(bare.text, "bare");
        assert!(all.annotations.is_empty());
    }

    #[tokio::test]
    async fn round_trips_via_disk_and_loads_missing_as_empty() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            ChannelAnnotations::load(dir.path()).await.unwrap(),
            ChannelAnnotations::default()
        );
        let mut all = ChannelAnnotations::default();
        all.put(write("msg_a", "p", Some("Note"), "t"), NOW)
            .unwrap();
        all.save(dir.path()).await.unwrap();
        assert_eq!(ChannelAnnotations::load(dir.path()).await.unwrap(), all);
        let raw = std::fs::read_to_string(ChannelAnnotations::path_in(dir.path())).unwrap();
        assert!(raw.contains("\"rev\": 1"), "{raw}");
    }
}
