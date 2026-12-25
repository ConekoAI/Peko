//! What is open in a conversation, in its own turns.
//!
//! A turn in a conversation's session gets a `{{session_context}}` section
//! listing the `Task` todos of that session that are not done, with the
//! time each comes back, so that a long or summarized conversation does not
//! lose track of what it said it would do. The oldest [`TASKS_MAX`], then a
//! count; nothing renders when nothing is open. Todos belong to one
//! session, so nothing of another conversation can show here.

use chrono::{DateTime, Utc};
use peko_session::{Todo, TodoStatus};

/// Priority in the `SessionContextBuild` aggregation: just below the
/// reactions (88).
pub const TASKS_HOOK_PRIORITY: i32 = 86;

/// Most todos listed.
pub const TASKS_MAX: usize = 10;

/// Characters of a todo's subject shown.
const SUBJECT_CHARS: usize = 160;

/// Renders the conversation's open todos into `{{session_context}}`.
#[derive(Debug)]
pub(crate) struct TasksSessionContextHandler;

#[async_trait::async_trait]
impl crate::tools::prompt_sections::PromptSectionProvider for TasksSessionContextHandler {
    fn section(&self) -> &'static str {
        "session_context"
    }

    fn priority(&self) -> i32 {
        TASKS_HOOK_PRIORITY
    }

    async fn render(
        &self,
        input: &crate::tools::prompt_sections::PromptSectionInput,
    ) -> Option<String> {
        let session_id = peko_session::id::SessionId::parse(&input.session_id)?;
        let workspace = input.workspace.to_string_lossy().to_string();
        if workspace.is_empty() {
            return None;
        }
        let sessions_dir = crate::principal::child_turns::sessions_dir_for_workspace(&workspace)?;
        let todos = peko_session::TodoStorage::new(sessions_dir.clone())
            .load_todos(&input.session_id)
            .await
            .ok()?;
        let text = render_open_todos(&todos, Utc::now())?;
        // Read only when something is open: most turns have nothing.
        peko_session::manager::SessionManager::new()
            .with_sessions_dir_internal(sessions_dir)
            .list_all_sessions(false)
            .await
            .ok()?
            .iter()
            .any(|m| m.session_id == session_id && m.channel_id.is_some())
            .then_some(text)
    }
}

fn render_open_todos(todos: &[Todo], now: DateTime<Utc>) -> Option<String> {
    let open: Vec<&Todo> = todos
        .iter()
        .filter(|t| t.status != TodoStatus::Completed)
        .collect();
    if open.is_empty() {
        return None;
    }
    let mut out = String::from(
        "Open tasks in this conversation (`Task` `update` marks one completed once it is done or \
no longer wanted):\n",
    );
    for todo in open.iter().take(TASKS_MAX) {
        let subject = todo
            .subject
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let mut short: String = subject.chars().take(SUBJECT_CHARS).collect();
        if short.len() < subject.len() {
            short.push('…');
        }
        let doing = if todo.status == TodoStatus::InProgress {
            ", in progress"
        } else {
            ""
        };
        let back = match todo.check_at {
            Some(at) if at > now => {
                format!(", comes back {}", at.format("%Y-%m-%d %H:%M UTC"))
            }
            Some(_) => ", its time has come".to_string(),
            None => String::new(),
        };
        out.push_str(&format!("- {short} ({}{doing}{back})\n", todo.task_id));
    }
    if open.len() > TASKS_MAX {
        out.push_str(&format!(
            "- … and {} more: `Task` `list` shows them\n",
            open.len() - TASKS_MAX
        ));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn open_todos_are_listed_until_they_are_done() {
        let dir = tempfile::tempdir().unwrap();
        let storage = peko_session::TodoStorage::new(dir.path().to_path_buf());
        let now = Utc::now();
        assert_eq!(render_open_todos(&[], now), None);
        let mut ids = Vec::new();
        for n in 0..=TASKS_MAX {
            let subject = format!("step {n}\nof it");
            let todo = storage.create_todo("s", subject, None, None).await.unwrap();
            ids.push(todo.task_id);
        }
        let at = Some(now + chrono::Duration::hours(3));
        storage.set_check_at("s", &ids[0], at).await.unwrap();
        let text = render_open_todos(&storage.load_todos("s").await.unwrap(), now).unwrap();
        assert!(text.contains("- step 0 of it (todo:"), "{text}");
        assert_eq!(text.matches("comes back").count(), 1, "{text}");
        assert!(text.contains("and 1 more"), "{text}");

        for id in &ids {
            storage
                .update_todo("s", id, Some(TodoStatus::Completed), None)
                .await
                .unwrap();
        }
        let done = storage.load_todos("s").await.unwrap();
        assert_eq!(render_open_todos(&done, now), None);
    }
}
