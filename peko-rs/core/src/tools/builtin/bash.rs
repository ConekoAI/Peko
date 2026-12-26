//! `Bash` tool - Execute system shell commands
//!
//! Implements ADR-014: All-or-nothing permission model
//! - Full shell access via system shell (sh/bash on Unix, cmd on Windows)
//! - No sandboxing, no command blocking, no env filtering
//! - Security boundary is tool enablement (enabled = full access)
//!
//! Supports both blocking execution and `run_in_background` for parity with
//! Claude Code's `Bash` tool. `run_in_background` spawns the command through
//! the caller principal's background spawner — the same path as
//! `Async action=spawn tool=Bash` — and the task body then streams its output
//! into the task's live buffer. Poll with the Async family (output, status,
//! stop, list). A blocking call stops at `timeout` (none by default); one
//! still running after the framework's 10-minute wait detaches to the
//! background and keeps running. A call ends when its shell does: a process
//! left behind with `&` runs on.

use crate::tools::builtin::process::spawn_in_own_group;
use anyhow::{Context, Result};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::process::Command;

use crate::principal::secret_requests::SecretDesk;
use peko_tools_core::{BackgroundSpawn, Tool, ToolContext};

/// Platform-specific shell configuration
#[cfg(unix)]
const SHELL: &str = "/bin/sh";
#[cfg(unix)]
const SHELL_ARGS: &[&str] = &["-c"];

#[cfg(windows)]
const SHELL: &str = "powershell";
/// `-NoProfile`: the user's PowerShell profile would run before every
/// command; one that changes directory overrode the workspace `cwd`, and
/// any profile slows each call and can print into its output.
/// `-NonInteractive`: a command that prompts fails instead of hanging.
#[cfg(windows)]
const SHELL_ARGS: &[&str] = &["-NoProfile", "-NonInteractive", "-Command"];

/// Platform-specific shell name for display
#[cfg(unix)]
const SHELL_DISPLAY: &str = "/bin/sh";
#[cfg(windows)]
const SHELL_DISPLAY: &str = "PowerShell";

/// Platform name for display. The macOS tools take other flags than the GNU
/// ones models know best.
const OS_DISPLAY: &str = if cfg!(windows) {
    "Windows"
} else if cfg!(target_os = "macos") {
    "macOS, BSD tools: `sed -i ''`"
} else if cfg!(target_os = "linux") {
    "Linux"
} else {
    "Unix"
};

/// Default cap for stdout/stderr returned in a single blocking call.
/// Per-call override via `BashArgs::max_output_bytes`.
const DEFAULT_MAX_OUTPUT_BYTES: usize = 100_000;

/// How long the output is still waited for once the command is over. It
/// normally ends with the command; a process the command left running keeps
/// it open for as long as that process lives.
const OUTPUT_GRACE: Duration = Duration::from_millis(500);

/// `Bash` tool arguments
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BashArgs {
    /// Shell command to execute (passed directly to system shell)
    pub command: String,
    /// Optional human-readable description of the command (ignored by the tool,
    /// but useful for model reasoning and audit logs)
    #[serde(default)]
    pub description: Option<String>,
    /// Working directory (defaults to workspace if set)
    #[serde(default)]
    pub cwd: Option<String>,
    /// When true, run the command in the background and return a task receipt
    #[serde(default)]
    pub run_in_background: bool,
    /// Optional time limit in milliseconds, wherever the command runs.
    /// With `run_in_background` it is the background task's own limit.
    #[serde(default)]
    pub timeout: Option<u64>,
    /// Optional cap (in bytes) for stdout and stderr returned to the
    /// caller. Applies independently to each stream, which keeps its end:
    /// a cut one starts with `(truncated)...` and `stdout_truncated` /
    /// `stderr_truncated` are set to `true` in the response. Defaults to
    /// [`DEFAULT_MAX_OUTPUT_BYTES`]. Ignored for
    /// `run_in_background: true` (use `Async action output` with `tail_lines`
    /// to read slices of large outputs).
    #[serde(default)]
    pub max_output_bytes: Option<usize>,
    /// Peko secrets (ADR-116) set as environment variables of these
    /// names for this command only; their values are taken out of what
    /// it prints.
    #[serde(default)]
    pub secrets: Vec<String>,
}

/// The values of the peko secrets a call names, as `(name, value)`.
fn resolve_secrets(
    names: &[String],
    ctx: Option<&ToolContext>,
    desk: Option<Arc<SecretDesk>>,
) -> Result<Vec<(String, String)>> {
    use secrecy::ExposeSecret;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let principal = ctx
        .and_then(|c| c.principal_id.as_deref())
        .filter(|p| !p.is_empty())
        .context("Bash `secrets` needs a peko to read them from")?;
    let desk = desk
        .or_else(crate::principal::secret_requests::secret_desk)
        .context("secrets are not available in this runtime")?;
    let mut out = Vec::with_capacity(names.len());
    for name in names {
        let value = desk.peko_secret(principal, name)?.with_context(|| {
            format!(
                "no secret {name}: ask the owner for it with `Secret` action `request` \
                 (name \"{name}\"), then try again once it is saved"
            )
        })?;
        out.push((name.clone(), value.expose_secret().to_string()));
    }
    Ok(out)
}

/// `Bash` tool - Execute system shell commands
pub struct BashTool {
    /// Workspace directory (default cwd)
    workspace_dir: Option<std::path::PathBuf>,
    /// Where `secrets` are read; the daemon's desk when unset.
    secret_desk: Option<Arc<SecretDesk>>,
}

impl BashTool {
    /// Create a new `Bash` tool with default settings
    #[must_use]
    pub fn new() -> Self {
        Self {
            workspace_dir: None,
            secret_desk: None,
        }
    }

    /// Configure workspace directory (default working directory)
    #[must_use]
    pub fn with_workspace(mut self, workspace: impl Into<std::path::PathBuf>) -> Self {
        self.workspace_dir = Some(workspace.into());
        self
    }

    /// Read `secrets` from `desk` instead of the daemon's.
    #[must_use]
    pub fn with_secret_desk(mut self, desk: Arc<SecretDesk>) -> Self {
        self.secret_desk = Some(desk);
        self
    }

    /// Resolve working directory
    fn resolve_cwd(&self, cwd: Option<&str>) -> Option<std::path::PathBuf> {
        cwd.map(std::path::PathBuf::from)
            .or_else(|| self.workspace_dir.clone())
    }

    /// Run a command to its end.
    ///
    /// `abort_rx` is observed for soft-interrupt: a cancel during a
    /// long-running command kills it and returns `Err`. Without one the
    /// call is uninterruptible.
    ///
    /// Each stream is read as it is printed and keeps its newest `cap`
    /// bytes. With `progress` (the body of a background task) what is read
    /// is mirrored there too, so `Async action output` on a running task
    /// shows live output and a stopped task has something to deliver.
    async fn run_command(
        command: &str,
        working_dir: Option<std::path::PathBuf>,
        timeout_ms: Option<u64>,
        cap: usize,
        mut abort_rx: Option<tokio::sync::watch::Receiver<bool>>,
        progress: Option<Arc<Mutex<String>>>,
        secrets: Vec<(String, String)>,
    ) -> Result<serde_json::Value> {
        const CANNOT_RUN: &str = "Failed to execute Bash command";
        let mut cmd = Command::new(SHELL);
        cmd.args(SHELL_ARGS).arg(command);
        cmd.envs(secrets.iter().map(|(k, v)| (k, v)));
        if let Some(dir) = working_dir {
            cmd.current_dir(dir);
        }
        let (stdout, stdout_end) = std::io::pipe().context(CANNOT_RUN)?;
        let (stderr, stderr_end) = std::io::pipe().context(CANNOT_RUN)?;
        cmd.stdout(stdout_end).stderr(stderr_end);

        // Timeout, abort, and a dropped call (executor shutdown) all drop
        // `tree`, killing everything the command started.
        let (mut child, tree) = spawn_in_own_group(&mut cmd).context(CANNOT_RUN)?;
        // Only the command's own processes hold the writing ends now.
        drop(cmd);
        let secrets = Arc::new(secrets);
        let stdout = StreamReader::start(stdout, cap, progress.clone(), Arc::clone(&secrets))?;
        let stderr = StreamReader::start(stderr, cap, progress, Arc::clone(&secrets))?;

        let timeout = async {
            match timeout_ms {
                Some(ms) if ms > 0 => {
                    tokio::time::sleep(Duration::from_millis(ms)).await;
                    ms
                }
                _ => std::future::pending().await,
            }
        };
        let ended = tokio::select! {
            status = child.wait() => Ok(status.context(CANNOT_RUN)?),
            ms = timeout => Err(ms),
            () = wait_for_abort(&mut abort_rx) => {
                return Err(anyhow::anyhow!("Bash command aborted"));
            }
        };
        if ended.is_ok() {
            tree.disarm();
        } else {
            drop(tree);
            let _ = child.start_kill();
        }

        let deadline = tokio::time::Instant::now() + OUTPUT_GRACE;
        let redact = |(text, truncated): (String, bool)| {
            let text = crate::principal::secret_requests::redact(&text, &secrets);
            (text, truncated)
        };
        let (stdout, stdout_truncated) = redact(tail_text(&stdout.finish(deadline).await));
        let (stderr, stderr_truncated) = redact(tail_text(&stderr.finish(deadline).await));
        match ended {
            Ok(status) => Ok(json!({
                "exit_code": status.code().unwrap_or(-1),
                "stdout": stdout,
                "stderr": stderr,
                "stdout_truncated": stdout_truncated,
                "stderr_truncated": stderr_truncated,
                "success": status.success(),
            })),
            Err(ms) => {
                let mut error = format!("Bash command timed out after {ms} ms and was stopped.");
                if stdout.is_empty() && stderr.is_empty() {
                    error.push_str(" It had printed nothing.");
                } else {
                    error.push_str(" Output so far:\n");
                    error.push_str(&stdout);
                }
                if !stderr.is_empty() {
                    error.push_str("\n[stderr]\n");
                    error.push_str(&stderr);
                }
                Err(anyhow::anyhow!(error))
            }
        }
    }

    /// Start the command as a background task owned by the caller's
    /// principal: the call re-enters this tool as the task body (see
    /// [`ToolContext::background`]), exactly like `Async action=spawn`.
    async fn spawn_background(
        params: serde_json::Value,
        timeout_ms: Option<u64>,
        ctx: Option<&ToolContext>,
    ) -> Result<serde_json::Value> {
        let (Some(ctx), Some(spawner)) = (ctx, ctx.and_then(|c| c.background.spawner.clone()))
        else {
            anyhow::bail!(
                "Bash run_in_background needs the calling peko's Async runtime; \
                 none is available for this call"
            );
        };
        let mut params = params;
        if let Some(object) = params.as_object_mut() {
            object.remove("run_in_background");
            object.remove("timeout");
        }
        let task_id = spawner
            .spawn(
                BackgroundSpawn {
                    tool: "Bash".to_string(),
                    params,
                    timeout_millis: timeout_ms,
                    label: None,
                },
                ctx,
            )
            .await?;
        Ok(json!({
            "task_id": task_id,
            "status": "running",
            "tool_name": "Bash",
        }))
    }

    /// Core execution dispatcher.
    async fn execute_with_maybe_context(
        &self,
        params: serde_json::Value,
        ctx: Option<&ToolContext>,
    ) -> Result<serde_json::Value> {
        let args: BashArgs = serde_json::from_value(params.clone())
            .map_err(|e| anyhow::anyhow!("Invalid arguments: {e}"))?;

        let cwd = self.resolve_cwd(args.cwd.as_deref());
        if let Some(dir) = cwd.as_ref().filter(|dir| !dir.is_dir()) {
            let why = if dir.exists() {
                "is not a folder"
            } else {
                "does not exist"
            };
            anyhow::bail!("`cwd` {} {why}; the command was not run", dir.display());
        }
        // A background spawn re-enters this tool as its task body, which
        // reads the secrets itself: none are read here for it.
        let secrets = if args.run_in_background
            && ctx.and_then(|c| c.background.progress.as_ref()).is_none()
        {
            Vec::new()
        } else {
            resolve_secrets(&args.secrets, ctx, self.secret_desk.clone())?
        };

        // A background-task body streams into the task's live buffer under
        // the task's cancellation and limit, and its own `timeout` when it
        // has one; `run_in_background` inside a task is moot (it is already
        // background).
        if let Some((ctx, progress)) = ctx.and_then(|c| Some((c, c.background.progress.clone()?))) {
            Self::run_command(
                &args.command,
                cwd,
                args.timeout,
                DEFAULT_MAX_OUTPUT_BYTES,
                Some(ctx.abort_signal()),
                Some(progress),
                secrets,
            )
            .await
        } else if args.run_in_background {
            Self::spawn_background(params, args.timeout, ctx).await
        } else {
            Self::run_command(
                &args.command,
                cwd,
                args.timeout,
                args.max_output_bytes.unwrap_or(DEFAULT_MAX_OUTPUT_BYTES),
                ctx.map(ToolContext::abort_signal),
                None,
                secrets,
            )
            .await
        }
    }
}

impl Default for BashTool {
    fn default() -> Self {
        Self::new()
    }
}

/// Resolve to `()` when the abort receiver flips to `true`; never
/// resolves when the receiver is `None` (no context supplied) or its
/// sender is gone. Used as one branch of the `tokio::select!`s that
/// race the command.
///
/// A closed channel is not an abort: the call detached to the
/// background (the foreground wait ran out, or a message arrived) and
/// the run that started it moved on, dropping its side of the channel.
/// The command keeps running; `Async action stop` ends it.
async fn wait_for_abort(rx: &mut Option<tokio::sync::watch::Receiver<bool>>) {
    if let Some(rx) = rx.as_mut() {
        if rx.wait_for(|aborted| *aborted).await.is_ok() {
            return;
        }
    }
    // The other select branches (timeout, command output) still race.
    std::future::pending::<()>().await;
}

/// A stream's newest bytes, and whether earlier output was dropped to keep
/// them.
#[derive(Default)]
struct StreamTail {
    bytes: Vec<u8>,
    dropped: bool,
}

/// Reads one of a command's streams on a thread of its own, keeping only
/// the last `cap` bytes: memory stays bounded however long the command
/// runs, and the end of the output (where a build's errors and summary are)
/// survives.
///
/// The thread reads until every process holding the stream has closed it,
/// after the result was taken too: a process the command left running would
/// fail on its next print if nobody read. It is not a task of the async
/// runtime because on Windows such a read blocks, and the runtime waits for
/// blocked reads when the engine stops.
struct StreamReader {
    /// `None` once the result was taken; what comes later is thrown away.
    tail: Arc<Mutex<Option<StreamTail>>>,
    /// Closed at the end of the stream.
    end: tokio::sync::oneshot::Receiver<()>,
}

impl StreamReader {
    fn start(
        mut pipe: std::io::PipeReader,
        cap: usize,
        progress: Option<Arc<Mutex<String>>>,
        secrets: Arc<Vec<(String, String)>>,
    ) -> Result<Self> {
        use std::io::Read;
        let tail = Arc::new(Mutex::new(Some(StreamTail::default())));
        let kept = Arc::clone(&tail);
        let (at_end, end) = tokio::sync::oneshot::channel::<()>();
        std::thread::Builder::new()
            .name("bash-output".into())
            .spawn(move || {
                let _at_end = at_end;
                let mut chunk = [0u8; 8192];
                loop {
                    let n = match pipe.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    };
                    let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                    let Some(tail) = kept.as_mut() else { continue };
                    tail.bytes.extend_from_slice(&chunk[..n]);
                    if tail.bytes.len() > cap {
                        let excess = tail.bytes.len() - cap;
                        tail.bytes.drain(..excess);
                        tail.dropped = true;
                    }
                    if let Some(progress) = &progress {
                        // `from_utf8_lossy` per chunk can emit a replacement
                        // char where a chunk splits a character — fine for a
                        // progress display; the result is built from the
                        // kept bytes.
                        let text = String::from_utf8_lossy(&chunk[..n]);
                        let text = crate::principal::secret_requests::redact(&text, &secrets);
                        peko_tools_core::background::append_progress(progress, &text);
                    }
                }
            })
            .context("Failed to read the command's output")?;
        Ok(Self { tail, end })
    }

    /// What the stream holds at its end, or at `deadline` when a process
    /// still has it open then.
    async fn finish(self, deadline: tokio::time::Instant) -> StreamTail {
        let _ = tokio::time::timeout_at(deadline, self.end).await;
        self.tail
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
            .unwrap_or_default()
    }
}

/// Render a stream tail, prefixed with `(truncated)...` when its start was
/// dropped. A cut inside a multi-byte character skips to the next one.
fn tail_text(tail: &StreamTail) -> (String, bool) {
    let mut bytes = tail.bytes.as_slice();
    if tail.dropped {
        while bytes
            .first()
            .is_some_and(|b| b & 0b1100_0000 == 0b1000_0000)
        {
            bytes = &bytes[1..];
        }
        return (
            format!("(truncated)...{}", String::from_utf8_lossy(bytes)),
            true,
        );
    }
    (String::from_utf8_lossy(bytes).to_string(), false)
}

#[async_trait]
impl Tool for BashTool {
    fn name(&self) -> &'static str {
        "Bash"
    }

    fn description(&self) -> String {
        // PowerShell syntax differs from what models default to.
        let syntax = if cfg!(windows) {
            " Write PowerShell, e.g. `Get-Content file.txt | Select-String error`."
        } else {
            ""
        };

        format!(
            r#"Run a shell command with {SHELL_DISPLAY} ({OS_DISPLAY}), as the OS user: it can read and write anything that user can.{syntax}

Returns stdout, stderr and the exit code when the shell exits; a non-zero exit is a result, not an error. A process left running with `&` lives on, and what it prints later is not kept.

A call still running after 10 minutes returns a receipt with a `task_id` and goes on in the background; its result is delivered to your session when it finishes. `Async` follows a background command: `output`, `status`, `stop`, `list`."#
        )
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "command": {
                    "type": "string",
                    "description": "Shell command to run"
                },
                "description": {
                    "type": "string",
                    "description": "What the command does, in a few words"
                },
                "cwd": {
                    "type": "string",
                    "description": "Folder to run it in (default: the workspace)"
                },
                "run_in_background": {
                    "type": "boolean",
                    "description": "Return a receipt with a `task_id` at once and run the command in the background",
                    "default": false
                },
                "secrets": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Names of your saved secrets (see `Secret`) to set as environment variables for this command only, e.g. [\"GITHUB_TOKEN\"]; the output shows `[secret GITHUB_TOKEN]` in place of a value of 8 or more characters"
                },
                "timeout": {
                    "type": "integer",
                    "description": "Milliseconds until the command and everything it started are killed (default: never); the error has the output so far",
                    "minimum": 1
                },
                "max_output_bytes": {
                    "type": "integer",
                    "description": "Bytes kept of the end of stdout and of stderr (default 100000, and always that in the background); a cut one starts with `(truncated)...`",
                    "minimum": 1
                }
            },
            "required": ["command"]
        })
    }

    /// F33: shell tool — opt out of parallel dispatch. Concurrent
    /// `Bash` calls share cwd, env, and child-process state; `cat x |
    /// tee x` style commands race on file handles; two `cd` commands
    /// step on each other. Serializing keeps each command's view of
    /// the world coherent.
    fn parallelizable(&self) -> bool {
        false
    }

    async fn execute(&self, params: serde_json::Value) -> Result<serde_json::Value> {
        self.execute_with_maybe_context(params, None).await
    }

    async fn execute_with_context(
        &self,
        params: serde_json::Value,
        ctx: &ToolContext,
    ) -> Result<serde_json::Value> {
        self.execute_with_maybe_context(params, Some(ctx)).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::TempDir;

    fn desk_with(name: &str, value: &str) -> (TempDir, Arc<SecretDesk>) {
        let dir = TempDir::new().unwrap();
        let vault = Arc::new(crate::common::vault::Vault::for_test(
            dir.path(),
            "pass-phrase",
        ));
        let desk = Arc::new(SecretDesk::new(
            vault,
            Arc::new(peko_session::InboxRegistry::new(
                crate::async_exec::executor::executor::default_inbox_factory(),
            )),
            std::sync::Weak::new(),
        ));
        desk.store_peko_secret("prin_a", name, value);
        (dir, desk)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn named_secrets_are_set_for_the_command_and_kept_out_of_its_output() {
        let (_dir, desk) = desk_with("DEMO_TOKEN", "tok-1234567890");
        let tool = BashTool::new().with_secret_desk(desk);
        let ctx = ToolContext::default_for_tool("Bash").with_principal_id("prin_a");
        let out = tool
            .execute_with_context(
                json!({
                    "command": "echo \"len=${#DEMO_TOKEN} $DEMO_TOKEN\"; echo \"$DEMO_TOKEN\" >&2",
                    "secrets": ["DEMO_TOKEN"]
                }),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(out["stdout"], "len=14 [secret DEMO_TOKEN]\n");
        assert_eq!(out["stderr"], "[secret DEMO_TOKEN]\n");

        // Not set for a call that does not name it.
        let out = tool
            .execute_with_context(json!({"command": "echo \"[${DEMO_TOKEN:-}]\""}), &ctx)
            .await
            .unwrap();
        assert_eq!(out["stdout"], "[]\n");

        // Background bodies redact their live output and result too.
        let mut bg = ToolContext::default_for_tool("Bash").with_principal_id("prin_a");
        let progress: Arc<std::sync::Mutex<String>> = Arc::default();
        bg.background.progress = Some(Arc::clone(&progress));
        let out = tool
            .execute_with_context(
                json!({"command": "echo \"$DEMO_TOKEN\"", "secrets": ["DEMO_TOKEN"]}),
                &bg,
            )
            .await
            .unwrap();
        assert_eq!(out["stdout"], "[secret DEMO_TOKEN]\n");
        assert!(!progress.lock().unwrap().contains("tok-1234567890"));
    }

    /// The model is told which values the output still shows.
    #[test]
    fn the_schema_names_the_shortest_value_replaced() {
        let shortest = crate::principal::secret_requests::MIN_REDACTED_LEN;
        let schema = BashTool::new().parameters();
        let text = schema["properties"]["secrets"]["description"].as_str();
        assert!(
            text.is_some_and(|text| text.contains(&format!("of {shortest} or more characters"))),
            "{text:?}"
        );
    }

    #[tokio::test]
    async fn a_secret_the_peko_lacks_fails_the_call_and_names_secret() {
        let (_dir, desk) = desk_with("DEMO_TOKEN", "tok-1234567890");
        let tool = BashTool::new().with_secret_desk(desk);
        let ctx = ToolContext::default_for_tool("Bash").with_principal_id("prin_b");
        let err = tool
            .execute_with_context(json!({"command": "true", "secrets": ["DEMO_TOKEN"]}), &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("`Secret`"), "{err}");
        let err = tool
            .execute_with_context(json!({"command": "true", "secrets": ["bad-name"]}), &ctx)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("environment variable"), "{err}");
    }

    #[test]
    fn test_bash_tool_creation() {
        let tool = BashTool::new();
        assert_eq!(tool.name(), "Bash");
    }

    #[tokio::test]
    async fn test_bash_simple_command() {
        let tool = BashTool::new();

        let params = json!({"command": "echo hello"});

        let result = tool.execute(params).await;
        assert!(result.is_ok(), "Failed: {result:?}");

        let response = result.unwrap();
        assert!(response["success"].as_bool().unwrap());
        assert!(response["stdout"].as_str().unwrap().contains("hello"));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_bash_with_pipes() {
        let tool = BashTool::new();

        let params = json!({
            "command": "echo -e 'line1\nline2\nline3' | grep line | wc -l"
        });

        let result = tool.execute(params).await;
        assert!(result.is_ok(), "Failed: {:?}", result);

        let response = result.unwrap();
        assert!(response["success"].as_bool().unwrap());
        // Should output "3"
        assert!(response["stdout"].as_str().unwrap().trim() == "3");
    }

    /// Without a `cwd`, a command runs in the tool's configured workspace.
    #[cfg(unix)]
    #[tokio::test]
    async fn commands_default_to_the_configured_workspace() {
        let temp_dir = TempDir::new().unwrap();
        let tool = BashTool::new().with_workspace(temp_dir.path());
        let out = tool.execute(json!({"command": "pwd -P"})).await.unwrap();
        assert_eq!(
            out["stdout"].as_str().unwrap().trim(),
            temp_dir.path().canonicalize().unwrap().to_str().unwrap()
        );
    }

    /// `timeout: 0` means no timeout, not an instant one; a command killed
    /// by a signal reports exit code -1.
    #[cfg(unix)]
    #[tokio::test]
    async fn zero_timeout_runs_and_signal_deaths_report_minus_one() {
        let out = BashTool::new()
            .execute(json!({"command": "echo ran", "timeout": 0}))
            .await
            .unwrap();
        assert_eq!(out["stdout"], "ran\n");
        let killed = BashTool::new()
            .execute(json!({"command": "kill -9 $$"}))
            .await
            .unwrap();
        assert_eq!(killed["exit_code"], -1);
        assert_eq!(killed["success"], false);
    }

    /// Background output of exactly the cap is complete, not truncated.
    #[cfg(unix)]
    #[tokio::test]
    async fn task_body_output_at_exactly_the_cap_is_not_truncated() {
        let mut ctx = ToolContext::default_for_tool("Bash");
        ctx.background.progress = Some(Arc::default());
        let command = format!("head -c {DEFAULT_MAX_OUTPUT_BYTES} /dev/zero | tr '\\0' a");
        let out = BashTool::new()
            .execute_with_context(json!({"command": command}), &ctx)
            .await
            .unwrap();
        assert_eq!(
            out["stdout"].as_str().unwrap().len(),
            DEFAULT_MAX_OUTPUT_BYTES
        );
        assert_eq!(out["stdout_truncated"], false);
    }

    #[tokio::test]
    async fn test_bash_with_cwd() {
        let temp_dir = TempDir::new().unwrap();
        let tool = BashTool::new().with_workspace(temp_dir.path());

        let test_file = temp_dir.path().join("test.txt");
        tokio::fs::write(&test_file, "test content").await.unwrap();

        let params = json!({
            "command": if cfg!(windows) { "type test.txt" } else { "cat test.txt" },
            "cwd": temp_dir.path().to_str().unwrap()
        });

        let result = tool.execute(params).await;
        assert!(result.is_ok(), "Failed: {result:?}");

        let response = result.unwrap();
        assert!(response["success"].as_bool().unwrap());
        assert!(response["stdout"]
            .as_str()
            .unwrap()
            .contains("test content"));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_bash_environment_access() {
        let tool = BashTool::new();

        let params = json!({"command": "echo $SHELL"});

        let result = tool.execute(params).await;
        assert!(result.is_ok(), "Failed: {:?}", result);

        let response = result.unwrap();
        assert!(response["success"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_bash_timeout() {
        let tool = BashTool::new();

        let sleep_cmd = if cfg!(windows) {
            "Start-Sleep -Seconds 10"
        } else {
            "sleep 10"
        };

        let params = json!({"command": sleep_cmd, "timeout": 100});

        let result = tool.execute(params).await;
        assert!(
            result.is_err(),
            "Bash command should have timed out: {result:?}"
        );
        assert!(result.unwrap_err().to_string().contains("timed out"));
    }

    /// A timeout reports what the command printed before it was stopped,
    /// without the values of the secrets it was given.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_timeout_keeps_the_output_so_far() {
        let (_dir, desk) = desk_with("DEMO_TOKEN", "tok-1234567890");
        let tool = BashTool::new().with_secret_desk(desk);
        let ctx = ToolContext::default_for_tool("Bash").with_principal_id("prin_a");
        let error = tool
            .execute_with_context(
                json!({
                    "command": "echo \"test 7 $DEMO_TOKEN\"; echo warned >&2; sleep 30",
                    "timeout": 1500,
                    "secrets": ["DEMO_TOKEN"]
                }),
                &ctx,
            )
            .await
            .unwrap_err()
            .to_string();
        assert_eq!(
            error,
            "Bash command timed out after 1500 ms and was stopped. Output so far:\n\
             test 7 [secret DEMO_TOKEN]\n\n[stderr]\nwarned\n"
        );
    }

    /// A folder that is not there is named, rather than blamed on the shell.
    #[tokio::test]
    async fn a_missing_cwd_is_named() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("gone");
        let error = BashTool::new()
            .execute(json!({"command": "echo ran", "cwd": missing}))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(&format!("`cwd` {} does not exist", missing.display())),
            "{error}"
        );
    }

    #[tokio::test]
    async fn test_bash_nonexistent_command() {
        let tool = BashTool::new();

        let params = json!({"command": "this_command_definitely_does_not_exist_12345"});

        let result = tool.execute(params).await;
        assert!(
            result.is_ok(),
            "Should return result even for failed command"
        );

        let response = result.unwrap();
        assert!(!response["success"].as_bool().unwrap());
        assert_ne!(response["exit_code"].as_i64(), Some(0));
    }

    #[tokio::test]
    async fn run_in_background_without_a_spawner_is_refused() {
        // Background tasks are always owned by a principal: without the
        // caller's Async runtime there is nowhere to register one.
        let error = BashTool::new()
            .execute(json!({"command": "echo nope", "run_in_background": true}))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Async runtime"), "{error}");
    }

    /// A long-running chatty task keeps only the newest output in its
    /// progress buffer instead of growing it for its whole lifetime.
    #[cfg(unix)]
    #[tokio::test]
    async fn task_body_progress_is_capped_to_the_newest_output() {
        let progress: Arc<std::sync::Mutex<String>> = Arc::default();
        let mut ctx = ToolContext::default_for_tool("Bash");
        ctx.background.progress = Some(Arc::clone(&progress));
        BashTool::new()
            .execute_with_context(
                json!({"command": "head -c 300000 /dev/zero | tr '\\0' x; echo; echo LAST"}),
                &ctx,
            )
            .await
            .unwrap();
        let buf = progress.lock().unwrap();
        assert!(
            buf.len() <= peko_tools_core::background::PROGRESS_MAX_BYTES,
            "progress grew to {} bytes",
            buf.len()
        );
        assert!(
            buf.ends_with("LAST\n"),
            "newest output kept: {:?}",
            &buf[buf.len() - 10..]
        );
    }

    /// Stopping, or timing out, a command kills everything it started,
    /// not just the shell.
    #[cfg(unix)]
    #[tokio::test]
    async fn stop_and_timeout_kill_the_whole_process_tree() {
        use crate::tools::builtin::process::tests::{
            long_lived_child, still_running_after_grace, wait_for_pid_file,
        };
        let dir = tempfile::tempdir().unwrap();
        for (case, background, stop) in [
            ("foreground stop", false, true),
            ("foreground timeout", false, false),
            ("background task stop", true, true),
            ("background task timeout", true, false),
        ] {
            let pid_file = dir.path().join(format!("{}.pid", case.replace(' ', "_")));
            let (tx, rx) = tokio::sync::watch::channel(false);
            let mut ctx = ToolContext::default_for_tool("Bash").with_abort_signal(rx);
            if background {
                ctx.background.progress = Some(Arc::default());
            }
            let mut params = json!({ "command": long_lived_child(&pid_file) });
            if !stop {
                params["timeout"] = json!(500);
            }
            let call =
                tokio::spawn(
                    async move { BashTool::new().execute_with_context(params, &ctx).await },
                );
            wait_for_pid_file(&pid_file).await;
            if stop {
                tx.send(true).unwrap();
            }
            let result = call.await.unwrap();
            assert!(result.is_err(), "{case}: {result:?}");
            assert!(
                !still_running_after_grace(&pid_file).await,
                "{case}: the command's child outlived the call"
            );
        }
    }

    /// A closed abort channel is not a stop: a call detached to the
    /// background outlives the run (and its side of the channel) that
    /// started it, and finishes with its real output.
    #[tokio::test]
    async fn a_closed_abort_channel_does_not_stop_the_command() {
        for background in [false, true] {
            let (tx, rx) = tokio::sync::watch::channel(false);
            let mut ctx = ToolContext::default_for_tool("Bash").with_abort_signal(rx);
            if background {
                ctx.background.progress = Some(Arc::default());
            }
            let params = json!({ "command": "sleep 0.5; echo finished" });
            let call =
                tokio::spawn(
                    async move { BashTool::new().execute_with_context(params, &ctx).await },
                );
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            drop(tx);
            let result = call.await.unwrap().expect("the command finishes");
            assert!(
                result.to_string().contains("finished"),
                "background={background}: {result}"
            );
        }
    }

    /// A command that exits on its own leaves processes it deliberately
    /// backgrounded running.
    #[cfg(unix)]
    #[tokio::test]
    async fn normal_exit_leaves_deliberate_background_processes() {
        use crate::tools::builtin::process::tests::still_running_after_grace;
        let dir = tempfile::tempdir().unwrap();
        let pid_file = dir.path().join("server.pid");
        let command = format!(
            "sleep 30 > /dev/null 2>&1 & echo $! > '{}'",
            pid_file.display()
        );
        let result = BashTool::new()
            .execute_with_context(
                json!({ "command": command }),
                &ToolContext::default_for_tool("Bash"),
            )
            .await
            .unwrap();
        assert_eq!(result["exit_code"], 0, "{result}");
        assert!(
            still_running_after_grace(&pid_file).await,
            "a backgrounded process must survive its command's normal exit"
        );
    }

    /// A process left with `&` that still holds the command's output does
    /// not hold the call, in the foreground or in a task's body, and can go
    /// on printing after the result was taken.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_process_left_running_does_not_hold_the_call_and_can_still_print() {
        use crate::tools::builtin::process::tests::still_running_after_grace;
        let dir = tempfile::tempdir().unwrap();
        for background in [false, true] {
            let mut ctx = ToolContext::default_for_tool("Bash");
            let progress: Arc<Mutex<String>> = Arc::default();
            if background {
                ctx.background.progress = Some(Arc::clone(&progress));
            }
            let pid_file = dir.path().join(format!("{background}.pid"));
            let printed = dir.path().join(format!("{background}.printed"));
            // One byte in the file per print; a failed print ends the loop.
            let command = format!(
                "(while printf '%09000d' 0; do echo >> '{}'; sleep 0.05; done) & \
                 echo $! > '{}'; echo hi >&2",
                printed.display(),
                pid_file.display()
            );
            let started = std::time::Instant::now();
            let result = BashTool::new()
                .execute_with_context(json!({ "command": command }), &ctx)
                .await
                .unwrap();
            assert!(
                started.elapsed() < Duration::from_secs(10),
                "background={background}: {:?}",
                started.elapsed()
            );
            assert_eq!(result["exit_code"], 0, "{result}");
            assert_eq!(result["stderr"], "hi\n");
            let at_result = progress.lock().unwrap().len();
            // More than a pipe holds: someone goes on reading.
            let prints = || std::fs::metadata(&printed).map_or(0, |m| m.len());
            let enough = prints() + 20;
            for _ in 0..600 {
                if prints() >= enough {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            let went_on = prints() >= enough;
            assert!(
                still_running_after_grace(&pid_file).await && went_on,
                "background={background}: the process must survive its own printing"
            );
            assert_eq!(progress.lock().unwrap().len(), at_result);
        }
    }

    /// A background command's long output keeps its END, so `tail_lines`
    /// returns the real last lines; short output is untouched.
    #[cfg(unix)]
    #[tokio::test]
    async fn task_body_keeps_the_end_of_long_output() {
        let mut ctx = ToolContext::default_for_tool("Bash");
        ctx.background.progress = Some(Arc::default());
        let long = BashTool::new()
            .execute_with_context(json!({"command": "seq 1 50000"}), &ctx)
            .await
            .unwrap();
        let stdout = long["stdout"].as_str().unwrap();
        assert_eq!(long["stdout_truncated"], true);
        assert!(stdout.starts_with("(truncated)..."), "{}", &stdout[..40]);
        assert!(
            stdout.ends_with("49999\n50000\n"),
            "{}",
            &stdout[stdout.len() - 20..]
        );
        assert!(stdout.len() <= DEFAULT_MAX_OUTPUT_BYTES + "(truncated)...".len());
        let last = crate::tools::builtin::async_control::common::apply_tail_lines(&long, 2);
        assert_eq!(last["stdout"], "49999\n50000");

        let short = BashTool::new()
            .execute_with_context(json!({"command": "echo hi; echo oops >&2"}), &ctx)
            .await
            .unwrap();
        assert_eq!(short["stdout"], "hi\n");
        assert_eq!(short["stderr"], "oops\n");
        assert_eq!(short["stdout_truncated"], false);
    }

    #[test]
    fn tail_text_skips_a_split_character() {
        let tail = StreamTail {
            // The second byte of "é" (0xC3 0xA9) followed by "b".
            bytes: vec![0xA9, b'b'],
            dropped: true,
        };
        assert_eq!(tail_text(&tail), ("(truncated)...b".to_string(), true));
        let whole = StreamTail {
            bytes: "é".as_bytes().to_vec(),
            dropped: false,
        };
        assert_eq!(tail_text(&whole), ("é".to_string(), false));
    }

    #[tokio::test]
    async fn task_body_streams_into_the_progress_buffer() {
        let progress: Arc<std::sync::Mutex<String>> = Arc::default();
        let mut ctx = ToolContext::default_for_tool("Bash");
        ctx.background.progress = Some(Arc::clone(&progress));
        // `max_output_bytes` does not apply to a background task body.
        let result = BashTool::new()
            .execute_with_context(
                json!({"command": "echo streamed", "max_output_bytes": 1}),
                &ctx,
            )
            .await
            .unwrap();
        assert!(
            result["stdout"].as_str().unwrap().contains("streamed"),
            "{result}"
        );
        assert!(progress.lock().unwrap().contains("streamed"));
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn test_bash_max_output_bytes_truncates_and_flags() {
        let tool = BashTool::new();

        // Produce 200 bytes of stdout with a small per-call cap.
        // Use POSIX-portable utilities so this works under dash
        // (Ubuntu's /bin/sh), not just bash — brace expansion like
        // `{1..200}` is bash-only and silently produces 1 byte on dash.
        let params = json!({
            "command": "head -c 200 < /dev/zero | tr '\\0' x; printf y",
            "max_output_bytes": 32,
        });

        let result = tool.execute(params).await.unwrap();
        let stdout = result["stdout"].as_str().unwrap();
        assert_eq!(stdout, format!("(truncated)...{}y", "x".repeat(31)));
        assert_eq!(result["stdout_truncated"], true);
        assert_eq!(result["stderr_truncated"], false);
    }

    /// Pre-armed abort signal — subscribe first, then abort, then
    /// run `sleep 60` via `BashTool::execute_with_maybe_context`,
    /// assert the call returns `Err` within ~1s — not the 60s the
    /// command would otherwise block for. Validates the
    /// `tokio::select!` between the command and the abort watcher
    /// in `run_command`.
    ///
    /// Note: we subscribe *before* calling `abort()` so the
    /// receiver's initial state is `false` and `rx.changed().await`
    /// (the path used by `wait_for_abort`) resolves on the abort
    /// edge. Subscribing after `abort()` would leave the receiver
    /// initialized to `true` and `changed()` would never fire.
    #[cfg(unix)]
    #[tokio::test]
    async fn bash_aborts_long_command() {
        use std::time::{Duration, Instant};

        let tool = BashTool::new();
        let abort = peko_tools_core::AbortSignal::new();
        let ctx = peko_tools_core::ToolContext::for_hook_run("abort_test", "Bash", "Bash")
            .with_abort_signal(abort.subscribe());
        // Flip the signal after subscribing.
        abort.abort();

        let start = Instant::now();
        let result = tool
            .execute_with_maybe_context(json!({"command": "sleep 60"}), Some(&ctx))
            .await;
        let elapsed = start.elapsed();

        // Must abort quickly — well under the 60s the command would
        // otherwise take. Generous bound to avoid CI flakes.
        assert!(
            elapsed < Duration::from_secs(2),
            "aborted call took {elapsed:?}; expected < 2s"
        );
        let err = result.expect_err("aborted command should error");
        let msg = err.to_string();
        assert!(msg.contains("abort"), "expected abort error, got: {msg}");
    }

    /// Without a context (or with a never-aborted one), the tool
    /// behaves as before — `sleep` runs to completion. This is the
    /// legacy non-cancelable path; we don't want the abort check to
    /// break it.
    #[cfg(unix)]
    #[tokio::test]
    async fn bash_no_ctx_runs_to_completion() {
        let tool = BashTool::new();
        let result = tool
            .execute_with_maybe_context(json!({"command": "echo hi"}), None)
            .await;
        assert!(result.is_ok());
        let v = result.unwrap();
        assert_eq!(v["success"], true);
    }
}
