//! Which peko sits in on a conversation (ADR-155 D4), kept on this
//! computer.
//!
//! One `sit_in.json` per channel, beside `read_marks.json`. The owner of
//! this computer may have one of their pekos sit in on a conversation
//! they are a member of: each message there starts a turn of that peko,
//! which is **not a member**. So this is not part of the roster, the
//! roster chain, `members.json` or `meta.json`, and nothing in the tunnel
//! reads it: the conversation's other computers are told nothing.
//!
//! The file holds who sits in, which messages start a turn, the owner's
//! words for it, the peko's session there, and how far into the log its
//! turns have been started (`cursor`, a count of log lines, so a restart
//! starts no turn twice and none for history).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tokio::fs;
use tokio::io::AsyncWriteExt;

use crate::port::{ChannelError, Result};

/// Longest brief, in characters.
pub const MAX_BRIEF_CHARS: usize = 4_000;

/// Whose messages start a turn of the peko sitting in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SitInOn {
    /// Everyone's but the owner's own (the default).
    #[default]
    Others,
    /// Everyone's, the owner's included.
    All,
}

impl SitInOn {
    /// `others` or `all`; `None` for anything else (`off` ends sitting in
    /// and is not a value of this).
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "others" => Some(Self::Others),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Others => "others",
            Self::All => "all",
        }
    }
}

/// One peko sitting in on one conversation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitIn {
    /// The peko's local id.
    pub principal: String,
    #[serde(default)]
    pub on: SitInOn,
    /// The owner's words for what the peko does here; empty when none.
    #[serde(default)]
    pub brief: String,
    /// The peko's session in this conversation's compartment, once made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// How many lines of the log its turns have been started for.
    #[serde(default)]
    pub cursor: u64,
    /// When the owner set it (RFC 3339).
    pub since: String,
}

impl SitIn {
    /// Standard location of the file inside a channel directory.
    pub fn path_in(channel_dir: &Path) -> PathBuf {
        channel_dir.join("sit_in.json")
    }

    /// Load from `<channel_dir>/sit_in.json`; `None` when no peko sits in.
    pub async fn load(channel_dir: &Path) -> Result<Option<Self>> {
        let path = Self::path_in(channel_dir);
        match fs::read(&path).await {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| ChannelError::Cursor(format!("decode {}: {e}", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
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
        let tmp = channel_dir.join(format!(".sit_in.json.{}.tmp", std::process::id()));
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

    /// Remove the file; fine when there is none.
    pub async fn clear(channel_dir: &Path) -> Result<()> {
        match fs::remove_file(Self::path_in(channel_dir)).await {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(ChannelError::Cursor(format!("remove sit_in.json: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn round_trips_and_clears() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(SitIn::load(dir.path()).await.unwrap(), None);
        let state = SitIn {
            principal: "prin_ada".into(),
            on: SitInOn::Others,
            brief: "Translate what Jun writes.".into(),
            session: None,
            cursor: 7,
            since: "2026-12-16T10:00:00Z".into(),
        };
        state.save(dir.path()).await.unwrap();
        assert_eq!(SitIn::load(dir.path()).await.unwrap(), Some(state));
        SitIn::clear(dir.path()).await.unwrap();
        SitIn::clear(dir.path()).await.unwrap();
        assert_eq!(SitIn::load(dir.path()).await.unwrap(), None);
    }

    #[test]
    fn on_parses_its_two_values() {
        assert_eq!(SitInOn::parse("Others"), Some(SitInOn::Others));
        assert_eq!(SitInOn::parse(" all "), Some(SitInOn::All));
        assert_eq!(SitInOn::parse("off"), None);
        assert_eq!(SitInOn::default().as_str(), "others");
        // An older file without `on` reads as the default.
        let state: SitIn =
            serde_json::from_str(r#"{"principal":"p","since":"2026-12-16T10:00:00Z"}"#).unwrap();
        assert_eq!(
            (state.on, state.cursor, state.brief.as_str()),
            (SitInOn::Others, 0, "")
        );
    }
}
