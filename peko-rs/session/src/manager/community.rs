//! ADR-159. Community bindings live in the principal's session index.
//! The maintenance parent has no conversation or peer routing entry.

use super::{SessionEntry, SessionId, SessionManager, SessionStorage};
use crate::events::SessionTrigger;
use crate::path::MAX_SLUG_LEN;
use anyhow::{ensure, Result};
use peko_tools_core::Compartment;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CommunityBinding {
    pub hub: String,
    pub peko_id: Uuid,
    pub community_id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_id: Option<Uuid>,
}

impl CommunityBinding {
    pub fn compartment(&self) -> Compartment {
        match self.channel_id {
            None => Compartment::Internal,
            Some(id) => Compartment::Conversation {
                channel: format!(
                    "community:{}:{}:{}:{id}",
                    Uuid::new_v5(&Uuid::NAMESPACE_URL, self.hub.as_bytes()),
                    self.peko_id,
                    self.community_id
                ),
            },
        }
    }
}

impl SessionManager {
    /// Hold the principal's manager write lock across lookup and insertion.
    /// Publish the binding, path and compartment together in one index write.
    /// A channel may only be created under its existing maintenance session.
    pub async fn ensure_community_session(
        &mut self,
        agent: &str,
        binding: &CommunityBinding,
        slug: &str,
    ) -> Result<SessionId> {
        let dir = self
            .sessions_dir
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Missing sessions directory"))?;
        let mut controller = self.metadata_controller.write().await;
        let rows = controller.list_metadata(false).await?;
        let trunk = SessionId::from(crate::TRUNK_SESSION_LITERAL);
        let (parent, trigger, label, prefix) = if binding.channel_id.is_some() {
            let root = CommunityBinding {
                channel_id: None,
                ..binding.clone()
            };
            let parent = rows
                .iter()
                .find(|r| {
                    r.community.as_ref() == Some(&root)
                        && r.parent_session_id == Some(trunk)
                        && r.channel_id.is_none()
                        && r.compartment == Some(Compartment::Internal)
                })
                .ok_or_else(|| anyhow::anyhow!("Community maintenance session missing"))?;
            (parent.session_id, SessionTrigger::Event, "event", "")
        } else {
            (trunk, SessionTrigger::Cron, "cron", "community-")
        };
        let compartment = binding.compartment();
        if let Some(entry) = rows.iter().find(|r| r.community.as_ref() == Some(binding)) {
            ensure!(
                entry.parent_session_id == Some(parent)
                    && entry.compartment.as_ref() == Some(&compartment)
                    && entry.channel_id.is_none()
                    && entry.trigger == label
                    && entry.slug.is_some(),
                "Invalid community session metadata"
            );
            return Ok(entry.session_id);
        }
        ensure!(
            !slug.is_empty()
                && slug.len() <= 64
                && slug.split('-').all(|part| !part.is_empty()
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())),
            "Invalid community or channel slug"
        );
        let base = format!("{prefix}{slug}");
        let siblings: std::collections::HashSet<_> = rows
            .iter()
            .filter(|row| row.parent_session_id == Some(parent))
            .filter_map(|row| row.slug.as_deref())
            .collect();
        let path = (1..)
            .find_map(|i| {
                let suffix = if i == 1 {
                    String::new()
                } else {
                    format!("-{i}")
                };
                let stem = &base[..base.len().min(MAX_SLUG_LEN - suffix.len())];
                let candidate = format!("{}{suffix}", stem.trim_end_matches('-'));
                (!siblings.contains(candidate.as_str()) && Uuid::parse_str(&candidate).is_err())
                    .then_some(candidate)
            })
            .expect("finite sibling list");
        let id = SessionId::new();
        let mut entry = SessionEntry::new(id, agent, format!("{id}.jsonl"));
        entry.parent_session_id = Some(parent);
        entry.trigger = label.into();
        entry.slug = Some(path);
        entry.compartment = Some(compartment);
        entry.community = Some(binding.clone());
        tokio::fs::create_dir_all(dir).await?;
        SessionStorage::new(dir.clone())
            .create_session_with_header(&id.as_str(), None, trigger, Some(parent.as_str()))
            .await?;
        controller.create_entry(entry).await?;
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{path::compute_path, SessionCreateOptions};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    #[tokio::test]
    async fn stable_lazy_scoped_children_and_engine_managed_parent() {
        let temp = tempfile::tempdir().unwrap();
        let open = || SessionManager::new().with_sessions_dir_internal(temp.path());
        let mut manager = open();
        manager
            .create_session(
                "root",
                &peko_subject::ActorRef::Public,
                SessionCreateOptions::new()
                    .with_session_id(crate::TRUNK_SESSION_LITERAL)
                    .with_trigger("cron"),
            )
            .await
            .unwrap();
        let a = CommunityBinding {
            hub: "https://api.pekohub.ai".into(),
            peko_id: Uuid::new_v4(),
            community_id: Uuid::new_v4(),
            channel_id: None,
        };
        let b = CommunityBinding {
            community_id: Uuid::new_v4(),
            ..a.clone()
        };
        let help = CommunityBinding {
            channel_id: Some(Uuid::new_v4()),
            ..a.clone()
        };
        assert!(manager
            .ensure_community_session("root", &help, "help")
            .await
            .is_err());
        let root = manager
            .ensure_community_session("root", &a, "peko")
            .await
            .unwrap();
        let rows = manager.list_all_sessions(false).await.unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(compute_path(&rows, root), "sess:/community-peko");
        let meta = manager.get_session_metadata(&root.as_str()).await.unwrap();
        assert!(meta.channel_id.is_none() && meta.community.unwrap().channel_id.is_none());
        assert_eq!(meta.trigger, "cron");
        assert!(manager
            .set_session_slug(&root.as_str(), Some("other".into()))
            .await
            .is_err());
        assert!(manager.delete_session_by_id(&root.as_str()).await.is_err());
        manager
            .ensure_community_session("root", &b, "peko")
            .await
            .unwrap();
        let shared = Arc::new(RwLock::new(manager));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..20 {
            let shared = shared.clone();
            let help = help.clone();
            tasks.spawn(async move {
                shared
                    .write()
                    .await
                    .ensure_community_session("root", &help, "help")
                    .await
                    .unwrap()
            });
        }
        let ids = tasks.join_all().await;
        assert!(ids.iter().all(|id| *id == ids[0]));
        let mut manager = open();
        assert_eq!(
            manager
                .ensure_community_session("root", &help, "renamed")
                .await
                .unwrap(),
            ids[0]
        );
        let other = CommunityBinding {
            channel_id: help.channel_id,
            ..b
        };
        let second = manager
            .ensure_community_session("root", &other, "help")
            .await
            .unwrap();
        let rows = manager.list_all_sessions(false).await.unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(compute_path(&rows, ids[0]), "sess:/community-peko/help");
        assert_eq!(compute_path(&rows, second), "sess:/community-peko-2/help");
        assert_ne!(help.compartment(), other.compartment());
        assert!(manager
            .set_session_compartment(&ids[0].as_str(), Compartment::Internal)
            .await
            .is_err());
        assert!(manager.move_session(&ids[0].as_str(), None).await.is_err());
        let long = "x".repeat(64);
        for _ in 0..13 {
            let child = CommunityBinding {
                channel_id: Some(Uuid::new_v4()),
                ..a.clone()
            };
            manager
                .ensure_community_session("root", &child, &long)
                .await
                .unwrap();
        }
        let rows = manager.list_all_sessions(false).await.unwrap();
        let slugs: std::collections::HashSet<_> = rows
            .iter()
            .filter(|r| r.parent_session_id == Some(root))
            .map(|r| r.slug.as_deref().unwrap())
            .collect();
        assert_eq!(slugs.len(), 14);
        assert!(slugs.iter().all(|s| s.len() <= MAX_SLUG_LEN));
    }
}
