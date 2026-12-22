//! Built-in domain tools and runtime contracts. Cron lives in peko-cron.

pub mod access;
pub mod async_control;
pub mod bash;
pub mod browser;
pub mod changes;
pub mod channel;
pub mod computer;
pub mod fetch;
pub mod fs;
pub mod hub;
pub(crate) mod page;
pub use page::PageTool;
pub mod messaging;
pub mod paths;
pub mod plan;
pub(crate) mod process;
pub mod secret;
pub mod session;
pub mod skill;
pub mod tasks;

#[cfg(test)]
mod schema_tests;
#[cfg(test)]
pub(crate) mod test_harness;

pub mod machines;
pub mod model_call;
pub mod model_list;
pub mod role_catalog;
pub mod tool_log;
pub mod workflow;

// Public domain tools and runtime ports.
pub use access::{AccessTool, ACCESS_TOOL_NAME};
pub use async_control::{AsyncRuntime, AsyncTool, SharedAsyncRuntime};
pub use bash::BashTool;
pub use browser::BrowserTool;
pub use changes::ChangesTool;
pub use channel::{
    AnnotateTool, AskTool, AttachTool, ChannelReadTool, ChannelSendTool, SuggestTool,
};
pub use computer::ComputerTool;
pub use fetch::{FetchTool, FETCH_TOOL_NAME};
pub use fs::{EditTool, GlobTool, GrepTool, ReadTool, WriteTool};
pub use hub::{HubTool, HUB_TOOL_NAME};
pub use machines::{MachinesTool, MACHINES_TOOL_NAME};
pub use messaging::{
    AgentTool, SharedSubagentRuntime, SpawnAuditEvent, SpawnRequest, SubagentRuntime,
};
pub use model_call::{ModelCallTool, MODEL_CALL_TOOL_NAME};
pub use model_list::{ModelListTool, MODEL_LIST_TOOL_NAME};
pub use plan::PlanTool;
pub use role_catalog::AgentCatalogTool;
pub use secret::SecretTool;
pub use session::caller_aware::CallerAwareSessionTool;
pub use session::{SessionInfo, SessionTool, SharedSessionRuntime};
pub use skill::{SharedSkillRuntime, SkillEntry, SkillFrontmatter, SkillSource, SkillTool};
pub use tasks::{TaskTool, Todo, TodoStatus};
pub use tool_log::{ToolLogTool, TOOL_LOG_TOOL_NAME};
pub use workflow::{
    WorkflowTool, WorkspaceWorkflowsPromptHandler, MAX_WORKFLOW_DEPTH,
    WORKFLOW_CATALOG_HOOK_PRIORITY, WORKFLOW_TOOL_NAME,
};

// Phase F4: thin re-exports of items that stay in the sat so root
// callers can keep importing them through `crate::tools::builtin::*`
// without caring which side of the fold line they're on.
pub use paths as paths_reexport;
pub mod mcp;
