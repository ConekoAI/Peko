//! Seed bootstrap commands (issue #818): shell commands a seed declares
//! that run as the first stage of genesis, before any model is checked or
//! called.
//!
//! A seed's `[bootstrap]` table lists steps. Each step carries a `bash`
//! command (Linux and macOS), a `powershell` command (Windows), or both;
//! the one for this computer runs, in order, in the new peko's folder, as
//! the owner's OS user. A step that fails stops everything after it,
//! including the model turn. `then = "finish"` ends genesis once the
//! steps are done, so a peko that needs no model to get ready never asks
//! for one; the default, `"continue"`, goes on to the model-driven first
//! turn, which may use a model the steps just set up.
//!
//! Nothing here runs unapproved. The person creating the peko is shown
//! every command (all platforms' text) and accepts them
//! ([`crate::principal::seed::Seed::acceptance_listing`]); provisioning
//! then records the digest of what was accepted ([`accept`]), and
//! [`run`] refuses a step list whose digest is not the accepted one. A
//! `peko.toml` that gains or changes `[bootstrap]` some other way never
//! runs it.
//!
//! Secrets are named, never written: a step lists the peko secrets
//! (ADR-116) it needs, they are set as environment variables for that
//! command only, and their values are taken out of what is kept of its
//! output. A missing one is asked of the owner through the same secret
//! request the `Secret` tool files, and the step fails until it is there.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::principal::secret_requests::SecretDesk;
use crate::principal::Principal;

/// Where a peko's bootstrap record is kept, in its Local tier.
pub const STATE_FILE: &str = "bootstrap.json";
/// Most steps a seed may declare.
pub const MAX_STEPS: usize = 32;
/// Longest command, in bytes.
pub const MAX_COMMAND_BYTES: usize = 16 * 1024;
/// How long a step may run when it does not say.
pub const DEFAULT_TIMEOUT_SECS: u64 = 600;
/// The longest a step may ask for.
pub const MAX_TIMEOUT_SECS: u64 = 3600;
/// How much of each output stream is read.
const MAX_OUTPUT_BYTES: usize = 256 * 1024;
/// How much of a step's output is kept, from its end.
const KEPT_OUTPUT_CHARS: usize = 2000;

/// What follows the bootstrap steps.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Then {
    /// The model-driven first turn, as for any peko.
    #[default]
    Continue,
    /// Nothing: genesis is over, and no model was needed.
    Finish,
}

impl Then {
    fn is_default(&self) -> bool {
        *self == Self::Continue
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Continue => "continue",
            Self::Finish => "finish",
        }
    }
}

/// A seed's `[bootstrap]` table.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapConfig {
    #[serde(default, skip_serializing_if = "Then::is_default")]
    pub then: Then,
    #[serde(default)]
    pub steps: Vec<BootstrapStep>,
}

/// One bootstrap step: a command per shell.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootstrapStep {
    /// What the step does, in a few words; shown wherever it is.
    pub name: String,
    /// Run with Bash on Linux and macOS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bash: Option<String>,
    /// Run with PowerShell on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub powershell: Option<String>,
    /// Peko secrets (ADR-116) set as environment variables of these
    /// names for this command.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<String>,
    /// The longest it may run; [`DEFAULT_TIMEOUT_SECS`] when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// The shell a computer runs bootstrap commands with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shell {
    Bash,
    PowerShell,
}

impl Shell {
    /// This computer's.
    #[must_use]
    pub fn host() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::Bash
        }
    }

    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Bash => "Bash",
            Self::PowerShell => "PowerShell",
        }
    }

    /// The computers it is used on, for a person.
    #[must_use]
    pub fn platforms(self) -> &'static str {
        match self {
            Self::Bash => "Linux and macOS",
            Self::PowerShell => "Windows",
        }
    }
}

impl BootstrapStep {
    /// The command `shell` runs for this step, if it has one.
    #[must_use]
    pub fn command_for(&self, shell: Shell) -> Option<&str> {
        match shell {
            Shell::Bash => self.bash.as_deref(),
            Shell::PowerShell => self.powershell.as_deref(),
        }
        .map(str::trim)
        .filter(|c| !c.is_empty())
    }

    fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS))
    }
}

impl BootstrapConfig {
    /// Whether there is anything to run or accept.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// Check a seed's table before anything is created from it.
    ///
    /// # Errors
    /// Naming the step and what is wrong with it.
    pub fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.steps.len() <= MAX_STEPS,
            "[bootstrap] may list at most {MAX_STEPS} steps; this one lists {}",
            self.steps.len()
        );
        anyhow::ensure!(
            !(self.steps.is_empty() && self.then == Then::Finish),
            "[bootstrap] says `then = \"finish\"` but lists no steps"
        );
        for (i, step) in self.steps.iter().enumerate() {
            let n = i + 1;
            let name = step.name.trim();
            anyhow::ensure!(!name.is_empty(), "bootstrap step {n} has no `name`");
            anyhow::ensure!(
                name.len() <= 120 && !name.chars().any(char::is_control),
                "bootstrap step {n}'s name must be one line of at most 120 characters"
            );
            anyhow::ensure!(
                step.command_for(Shell::Bash).is_some()
                    || step.command_for(Shell::PowerShell).is_some(),
                "bootstrap step {n} (\"{name}\") has no command: give it `bash`, `powershell`, \
                 or both"
            );
            for command in [&step.bash, &step.powershell].into_iter().flatten() {
                anyhow::ensure!(
                    command.len() <= MAX_COMMAND_BYTES,
                    "bootstrap step {n} (\"{name}\") has a command over {} KB",
                    MAX_COMMAND_BYTES / 1024
                );
            }
            for secret in &step.secrets {
                crate::principal::secret_requests::validate_env_name(secret).with_context(
                    || format!("bootstrap step {n} (\"{name}\") names the secret \"{secret}\""),
                )?;
            }
            if let Some(secs) = step.timeout_secs {
                anyhow::ensure!(
                    (1..=MAX_TIMEOUT_SECS).contains(&secs),
                    "bootstrap step {n} (\"{name}\") has `timeout_secs = {secs}`; it must be \
                     between 1 and {MAX_TIMEOUT_SECS}"
                );
            }
        }
        Ok(())
    }

    /// What identifies this exact list of commands: acceptance is of a
    /// digest, so a list that changed since is not the accepted one.
    #[must_use]
    pub fn digest(&self) -> String {
        // The field order of the structs is the canonical form.
        let canonical = serde_json::to_string(self).unwrap_or_default();
        crate::principal::seed::seed_digest(&canonical)
    }

    /// Every command, as the person accepting them reads it: each step,
    /// each shell's text in full, with the one this computer runs said
    /// first, then what follows.
    #[must_use]
    pub fn listing(&self, host: Shell) -> String {
        let mut out = String::new();
        for (i, step) in self.steps.iter().enumerate() {
            out.push_str(&format!("  {}. {}\n", i + 1, step.name.trim()));
            let other = match host {
                Shell::Bash => Shell::PowerShell,
                Shell::PowerShell => Shell::Bash,
            };
            match step.command_for(host) {
                Some(command) => {
                    out.push_str(&format!("     runs here ({}):\n", host.label()));
                    push_command(&mut out, command);
                }
                None => out.push_str(&format!(
                    "     nothing runs here: it has no {} command\n",
                    host.label()
                )),
            }
            if let Some(command) = step.command_for(other) {
                out.push_str(&format!(
                    "     on {} ({}), not run here:\n",
                    other.platforms(),
                    other.label()
                ));
                push_command(&mut out, command);
            }
            if !step.secrets.is_empty() {
                out.push_str(&format!(
                    "     is given these secrets of the peko: {}\n",
                    step.secrets.join(", ")
                ));
            }
        }
        out.push_str(match self.then {
            Then::Continue => "  Then its first turn runs, on its model.",
            Then::Finish => "  Then it is ready: no model is called.",
        });
        out
    }
}

fn push_command(out: &mut String, command: &str) {
    for line in command.lines() {
        out.push_str("       ");
        out.push_str(line);
        out.push('\n');
    }
}

// ── The record ──────────────────────────────────────────────────────

/// How one step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepState {
    /// Its command exited with 0.
    Ok,
    /// It has no command for this computer.
    Skipped,
    /// Its command failed, timed out or could not be started.
    Failed,
    /// Not reached.
    Pending,
}

impl StepState {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Skipped => "skipped",
            Self::Failed => "failed",
            Self::Pending => "pending",
        }
    }

    fn passed(self) -> bool {
        matches!(self, Self::Ok | Self::Skipped)
    }
}

/// One step as it ran.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepRecord {
    pub name: String,
    pub state: StepState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Why it failed, in a line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The end of what it printed, with secret values taken out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_at: Option<DateTime<Utc>>,
}

/// A peko's bootstrap so far.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The digest of the step list the person accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<String>,
    /// The steps that ran, in order, for the accepted list.
    #[serde(default)]
    pub steps: Vec<StepRecord>,
}

#[must_use]
pub fn state_path(local: &Path) -> PathBuf {
    local.join(STATE_FILE)
}

/// The record in `local`; empty when there is none or it cannot be read.
#[must_use]
pub fn load(local: &Path) -> State {
    std::fs::read_to_string(state_path(local))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save(local: &Path, state: &State) -> Result<()> {
    std::fs::create_dir_all(local).with_context(|| format!("create {}", local.display()))?;
    let path = state_path(local);
    let text = serde_json::to_string_pretty(state)?;
    std::fs::write(&path, text).with_context(|| format!("write {}", path.display()))
}

/// Record that the person creating the peko accepted `config`'s
/// commands. Only the create path calls this, after the acceptance gate.
///
/// # Errors
/// When the record cannot be written.
pub fn accept(local: &Path, config: &BootstrapConfig) -> Result<()> {
    save(
        local,
        &State {
            accepted: Some(config.digest()),
            steps: Vec::new(),
        },
    )
}

/// The steps of `config` with how each stands, from the record. Records
/// of another step list (one accepted earlier, since replaced) count for
/// nothing.
#[must_use]
pub fn steps_with_state(config: &BootstrapConfig, state: &State) -> Vec<StepRecord> {
    let ours = state.accepted.as_deref() == Some(config.digest().as_str());
    config
        .steps
        .iter()
        .enumerate()
        .map(|(i, step)| {
            state
                .steps
                .get(i)
                .filter(|_| ours)
                .cloned()
                .unwrap_or_else(|| StepRecord {
                    name: step.name.trim().to_string(),
                    state: StepState::Pending,
                    exit_code: None,
                    note: None,
                    output: None,
                    finished_at: None,
                })
        })
        .collect()
}

/// Whether `config`'s steps are all behind it.
#[must_use]
pub fn is_done(config: &BootstrapConfig, state: &State) -> bool {
    steps_with_state(config, state)
        .iter()
        .all(|s| s.state.passed())
}

/// Whether genesis must run bootstrap steps before anything else: the
/// definition lists some and they are not all done.
#[must_use]
pub fn pending(config: Option<&BootstrapConfig>, local: &Path) -> bool {
    config.is_some_and(|c| !c.is_empty() && !is_done(c, &load(local)))
}

/// Whether a bootstrap step failed and nothing has passed it since: the
/// owner fixes it and starts genesis again; the engine does not retry
/// commands on its own.
#[must_use]
pub fn failed(config: Option<&BootstrapConfig>, local: &Path) -> bool {
    config.is_some_and(|c| {
        steps_with_state(c, &load(local))
            .iter()
            .any(|s| s.state == StepState::Failed)
    })
}

// ── Running ─────────────────────────────────────────────────────────

/// How a bootstrap run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every step is done; what follows is the definition's `then`.
    Done(Then),
    /// A step failed. The message names it and says why; it is safe to
    /// show and to log.
    Failed(String),
}

/// What a step's command runs with.
pub struct RunEnv<'a> {
    /// The peko's name and id.
    pub peko: &'a str,
    pub principal_id: &'a str,
    /// Its folder: the commands' working directory.
    pub workspace: &'a Path,
    /// Its Local tier, where the record is.
    pub local: &'a Path,
    /// Where peko secrets are read; none when the runtime has no vault.
    pub desk: Option<Arc<SecretDesk>>,
    /// The peko itself, to ask its owner for a missing secret.
    pub principal: Option<&'a Principal>,
}

/// Run the steps of `config` that are not done yet, in order, stopping
/// at the first that fails. Each step's result is recorded as it ends,
/// so a later run starts after the last one that passed.
pub async fn run(config: &BootstrapConfig, env: &RunEnv<'_>) -> Outcome {
    let digest = config.digest();
    let mut state = load(env.local);
    if state.accepted.as_deref() != Some(digest.as_str()) {
        return Outcome::Failed(format!(
            "the bootstrap commands in {}'s definition were not approved, so none was run. \
             They run only for a peko created from a seed whose commands were shown and \
             accepted; create it again from the seed to review them.",
            env.peko
        ));
    }
    let shell = Shell::host();
    // Keep what passed; a failed step and everything after it run again.
    let passed = state
        .steps
        .iter()
        .take_while(|s| s.state.passed())
        .count()
        .min(config.steps.len());
    state.steps.truncate(passed);

    for (i, step) in config.steps.iter().enumerate().skip(passed) {
        let n = i + 1;
        let name = step.name.trim().to_string();
        let mut record = StepRecord {
            name: name.clone(),
            state: StepState::Skipped,
            exit_code: None,
            note: None,
            output: None,
            finished_at: None,
        };
        if let Some(command) = step.command_for(shell) {
            tracing::info!(peko = env.peko, step = n, name = %name, "bootstrap step starts");
            match run_step(step, command, shell, env).await {
                Ok(done) => {
                    record.exit_code = done.exit_code;
                    record.output = done.output;
                    record.note = done.failure;
                    record.state = if record.note.is_none() {
                        StepState::Ok
                    } else {
                        StepState::Failed
                    };
                }
                Err(e) => {
                    record.state = StepState::Failed;
                    record.note = Some(format!("{e:#}"));
                }
            }
        }
        record.finished_at = Some(Utc::now());
        let failure = (record.state == StepState::Failed).then(|| {
            let why = record.note.clone().unwrap_or_default();
            let output = record
                .output
                .as_deref()
                .map(|o| format!("\n{o}"))
                .unwrap_or_default();
            format!("bootstrap step {n} (\"{name}\") failed: {why}{output}")
        });
        // Exit codes and names only: output never goes to the log.
        tracing::info!(
            peko = env.peko,
            step = n,
            name = %name,
            state = record.state.as_str(),
            exit_code = ?record.exit_code,
            "bootstrap step ended"
        );
        state.steps.push(record);
        if let Err(e) = save(env.local, &state) {
            return Outcome::Failed(format!("could not record bootstrap step {n}: {e:#}"));
        }
        if let Some(failure) = failure {
            return Outcome::Failed(failure);
        }
    }

    if config.then == Then::Finish && state.steps.iter().all(|s| s.state == StepState::Skipped) {
        return Outcome::Failed(format!(
            "this seed's bootstrap has no {} command, so nothing was set up on this computer \
             ({}); it only has commands for {}",
            shell.label(),
            shell.platforms(),
            match shell {
                Shell::Bash => Shell::PowerShell.platforms(),
                Shell::PowerShell => Shell::Bash.platforms(),
            }
        ));
    }
    Outcome::Done(config.then)
}

struct StepDone {
    exit_code: Option<i32>,
    output: Option<String>,
    /// Set when the step failed.
    failure: Option<String>,
}

/// The named secrets' values, or what to tell the owner about the first
/// one that is missing (after asking them for it).
async fn secrets_for(
    step: &BootstrapStep,
    env: &RunEnv<'_>,
) -> Result<Vec<(String, String)>, String> {
    use secrecy::ExposeSecret;
    if step.secrets.is_empty() {
        return Ok(Vec::new());
    }
    let Some(desk) = env
        .desk
        .clone()
        .or_else(crate::principal::secret_requests::secret_desk)
    else {
        return Err("it needs secrets, and this engine has nowhere to keep them".to_string());
    };
    let mut out = Vec::with_capacity(step.secrets.len());
    for name in &step.secrets {
        match desk.peko_secret(env.principal_id, name) {
            Ok(Some(value)) => out.push((name.clone(), value.expose_secret().to_string())),
            Ok(None) => {
                // The same request the `Secret` tool files: the owner is
                // asked in the app and in their conversation.
                if let Some(principal) = env.principal {
                    if let Ok(target) = crate::principal::secret_requests::Target::parse(name, None)
                    {
                        let why = format!("the bootstrap step \"{}\" needs it", step.name.trim());
                        if let Err(e) = crate::principal::secret_requests::request(
                            principal, target, &why, None,
                        )
                        .await
                        {
                            tracing::warn!(peko = env.peko, "could not ask for {name}: {e:#}");
                        }
                    }
                }
                return Err(format!(
                    "it needs the secret {name}, which {peko} does not have yet. Enter it in \
                     the Peko app, or run `peko secret set {peko} {name}`, then start it again \
                     with `peko setup {peko}`",
                    peko = env.peko
                ));
            }
            Err(e) => return Err(format!("could not read the secret {name}: {e:#}")),
        }
    }
    Ok(out)
}

fn shell_command(shell: Shell, command: &str) -> tokio::process::Command {
    match shell {
        Shell::Bash => {
            // A system without Bash still has a POSIX shell.
            let program = which::which("bash").unwrap_or_else(|_| PathBuf::from("/bin/sh"));
            let mut cmd = tokio::process::Command::new(program);
            cmd.arg("-c").arg(command);
            cmd
        }
        Shell::PowerShell => {
            let mut cmd = tokio::process::Command::new("powershell");
            // No profile (it would run first, and may change directory);
            // a command that prompts fails instead of hanging.
            cmd.args(["-NoProfile", "-NonInteractive", "-Command"])
                .arg(command);
            cmd
        }
    }
}

/// Read a stream to its end, keeping at most `max` bytes from its end.
async fn read_tail(mut stream: impl AsyncRead + Unpin, max: usize) -> std::io::Result<Vec<u8>> {
    let mut kept: Vec<u8> = Vec::new();
    let mut buffer = [0u8; 8192];
    loop {
        let count = stream.read(&mut buffer).await?;
        if count == 0 {
            return Ok(kept);
        }
        kept.extend_from_slice(&buffer[..count]);
        if kept.len() > max * 2 {
            kept.drain(..kept.len() - max);
        }
    }
}

/// The last `max` characters of `text`.
fn tail_chars(text: &str, max: usize) -> String {
    let count = text.chars().count();
    if count <= max {
        return text.to_string();
    }
    let tail: String = text.chars().skip(count - max).collect();
    format!("…{tail}")
}

async fn run_step(
    step: &BootstrapStep,
    command: &str,
    shell: Shell,
    env: &RunEnv<'_>,
) -> Result<StepDone> {
    let secrets = match secrets_for(step, env).await {
        Ok(secrets) => secrets,
        Err(why) => {
            return Ok(StepDone {
                exit_code: None,
                output: None,
                failure: Some(why),
            })
        }
    };
    let mut cmd = shell_command(shell, command);
    cmd.current_dir(env.workspace)
        .env("PEKO_NAME", env.peko)
        .env("PEKO_WORKSPACE", env.workspace)
        .envs(secrets.iter().map(|(k, v)| (k, v)))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    // A timeout drops `tree`, which kills everything the command started.
    let (mut child, tree) = crate::tools::builtin::process::spawn_in_own_group(&mut cmd)
        .with_context(|| format!("could not start {}", shell.label()))?;
    let stdout = child.stdout.take().context("no stdout")?;
    let stderr = child.stderr.take().context("no stderr")?;
    let timeout = step.timeout();
    let ran = tokio::time::timeout(timeout, async {
        tokio::try_join!(
            child.wait(),
            read_tail(stdout, MAX_OUTPUT_BYTES),
            read_tail(stderr, MAX_OUTPUT_BYTES),
        )
    })
    .await;
    let (status, stdout, stderr) = match ran {
        Ok(result) => {
            tree.disarm();
            result.context("could not wait for the command")?
        }
        Err(_) => {
            return Ok(StepDone {
                exit_code: None,
                output: None,
                failure: Some(format!(
                    "it was still running after {} seconds and was stopped",
                    timeout.as_secs()
                )),
            })
        }
    };
    let mut text = String::from_utf8_lossy(&stdout).replace("\r\n", "\n");
    let err = String::from_utf8_lossy(&stderr).replace("\r\n", "\n");
    if !err.trim().is_empty() {
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&err);
    }
    // Secret values out first, then cut: a value must not survive by
    // being split at the cut.
    let text = crate::principal::secret_requests::redact(text.trim(), &secrets);
    let output = (!text.is_empty()).then(|| tail_chars(&text, KEPT_OUTPUT_CHARS));
    let exit_code = status.code();
    let failure = (!status.success()).then(|| match exit_code {
        Some(code) => format!("its command exited with {code}"),
        None => "its command was stopped by a signal".to_string(),
    });
    Ok(StepDone {
        exit_code,
        output,
        failure,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A command that works in this computer's shell, in both fields.
    fn step(name: &str, bash: &str, powershell: &str) -> BootstrapStep {
        BootstrapStep {
            name: name.to_string(),
            bash: Some(bash.to_string()),
            powershell: Some(powershell.to_string()),
            ..BootstrapStep::default()
        }
    }

    fn config(then: Then, steps: Vec<BootstrapStep>) -> BootstrapConfig {
        BootstrapConfig { then, steps }
    }

    struct Dirs {
        _root: tempfile::TempDir,
        workspace: PathBuf,
        local: PathBuf,
    }

    fn dirs() -> Dirs {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        let local = root.path().join("local");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&local).unwrap();
        Dirs {
            _root: root,
            workspace,
            local,
        }
    }

    fn env(d: &Dirs) -> RunEnv<'_> {
        RunEnv {
            peko: "desk",
            principal_id: "prin_test",
            workspace: &d.workspace,
            local: &d.local,
            desk: None,
            principal: None,
        }
    }

    #[test]
    fn a_table_is_read_from_a_seed_with_a_command_per_shell() {
        let parsed: BootstrapConfig = toml::from_str(
            r#"
then = "finish"

[[steps]]
name = "Check Python"
bash = "python3 --version"
powershell = "python --version"
timeout_secs = 30

[[steps]]
name = "Pull the model"
bash = "ollama pull llama3.2"
secrets = ["HF_TOKEN"]
"#,
        )
        .unwrap();
        parsed.validate().unwrap();
        assert_eq!(parsed.then, Then::Finish);
        assert_eq!(parsed.steps.len(), 2);
        assert_eq!(
            parsed.steps[0].command_for(Shell::Bash),
            Some("python3 --version")
        );
        assert_eq!(
            parsed.steps[0].command_for(Shell::PowerShell),
            Some("python --version")
        );
        // Only Bash: nothing for Windows.
        assert_eq!(parsed.steps[1].command_for(Shell::PowerShell), None);
        assert_eq!(parsed.steps[1].secrets, ["HF_TOKEN"]);

        // `continue` is the default and is not written back.
        let plain: BootstrapConfig =
            toml::from_str("[[steps]]\nname = \"x\"\nbash = \"true\"\n").unwrap();
        assert_eq!(plain.then, Then::Continue);
        assert!(!toml::to_string(&plain).unwrap().contains("then"));
    }

    #[test]
    fn a_bad_table_is_refused_with_the_step_named() {
        let no_command = config(
            Then::Continue,
            vec![BootstrapStep {
                name: "Install".into(),
                bash: Some("  ".into()),
                ..BootstrapStep::default()
            }],
        );
        let err = no_command.validate().unwrap_err().to_string();
        assert!(err.contains("step 1 (\"Install\") has no command"), "{err}");

        let unnamed = config(Then::Continue, vec![step(" ", "true", "exit 0")]);
        assert!(unnamed
            .validate()
            .unwrap_err()
            .to_string()
            .contains("no `name`"));

        let mut bad_secret = step("Key", "true", "exit 0");
        bad_secret.secrets = vec!["not a name".into()];
        assert!(config(Then::Continue, vec![bad_secret]).validate().is_err());

        let mut slow = step("Slow", "true", "exit 0");
        slow.timeout_secs = Some(MAX_TIMEOUT_SECS + 1);
        assert!(config(Then::Continue, vec![slow]).validate().is_err());

        assert!(config(Then::Finish, vec![]).validate().is_err());
        assert!(config(
            Then::Continue,
            (0..=MAX_STEPS)
                .map(|i| step(&format!("s{i}"), "true", "exit 0"))
                .collect()
        )
        .validate()
        .is_err());
    }

    #[test]
    fn the_listing_shows_every_command_and_says_which_runs_here() {
        let mut keyed = step("Add the provider", "peko-add \"$KEY\"", "peko-add $env:KEY");
        keyed.secrets = vec!["KEY".into()];
        let only_bash = BootstrapStep {
            name: "Install Python".into(),
            bash: Some("brew install python\npython3 --version".into()),
            ..BootstrapStep::default()
        };
        let listing = config(Then::Finish, vec![only_bash, keyed]).listing(Shell::PowerShell);
        assert!(listing.contains("1. Install Python"), "{listing}");
        assert!(listing.contains("nothing runs here: it has no PowerShell command"));
        assert!(listing.contains("on Linux and macOS (Bash), not run here:"));
        // Every line of a command, not its first.
        assert!(listing.contains("       brew install python\n       python3 --version\n"));
        assert!(listing.contains("runs here (PowerShell):\n       peko-add $env:KEY"));
        assert!(listing.contains("is given these secrets of the peko: KEY"));
        assert!(listing.ends_with("Then it is ready: no model is called."));
        assert!(config(Then::Continue, vec![step("a", "true", "exit 0")])
            .listing(Shell::Bash)
            .ends_with("Then its first turn runs, on its model."));
    }

    #[tokio::test]
    async fn steps_run_in_order_in_the_pekos_folder_and_are_recorded() {
        let d = dirs();
        let c = config(
            Then::Finish,
            vec![
                step(
                    "First",
                    "echo one > order.txt",
                    "Set-Content -Encoding ascii order.txt one",
                ),
                step(
                    "Second",
                    "echo two >> order.txt; echo \"$PEKO_NAME\"",
                    "Add-Content -Encoding ascii order.txt two; $env:PEKO_NAME",
                ),
            ],
        );
        accept(&d.local, &c).unwrap();
        assert!(pending(Some(&c), &d.local));

        assert_eq!(run(&c, &env(&d)).await, Outcome::Done(Then::Finish));

        let written = std::fs::read_to_string(d.workspace.join("order.txt")).unwrap();
        assert_eq!(
            written.split_whitespace().collect::<Vec<_>>(),
            ["one", "two"]
        );
        let state = load(&d.local);
        assert_eq!(state.steps.len(), 2);
        assert!(state.steps.iter().all(|s| s.state == StepState::Ok));
        assert_eq!(state.steps[1].exit_code, Some(0));
        assert_eq!(state.steps[1].output.as_deref(), Some("desk"));
        assert!(!pending(Some(&c), &d.local));
        assert!(!failed(Some(&c), &d.local));
    }

    #[tokio::test]
    async fn a_failed_step_stops_the_rest_and_names_itself() {
        let d = dirs();
        let c = config(
            Then::Continue,
            vec![
                step("Works", "echo ok", "'ok'"),
                step(
                    "Breaks",
                    "echo no python >&2; exit 3",
                    "[Console]::Error.WriteLine('no python'); exit 3",
                ),
                step("Never", "echo late > late.txt", "'late' > late.txt"),
            ],
        );
        accept(&d.local, &c).unwrap();

        let Outcome::Failed(message) = run(&c, &env(&d)).await else {
            panic!("the second step fails");
        };
        assert!(
            message.starts_with("bootstrap step 2 (\"Breaks\") failed: its command exited with 3"),
            "{message}"
        );
        assert!(message.contains("no python"), "{message}");
        // Nothing after the failed step ran.
        assert!(!d.workspace.join("late.txt").exists());
        let steps = steps_with_state(&c, &load(&d.local));
        assert_eq!(
            steps.iter().map(|s| s.state).collect::<Vec<_>>(),
            [StepState::Ok, StepState::Failed, StepState::Pending]
        );
        assert!(pending(Some(&c), &d.local));
        assert!(failed(Some(&c), &d.local));
    }

    #[tokio::test]
    async fn a_second_run_starts_after_the_last_step_that_passed() {
        let d = dirs();
        // The second step passes only once `fixed` is there.
        let c = config(
            Then::Continue,
            vec![
                step(
                    "Count",
                    "echo x >> runs.txt",
                    "Add-Content -Encoding ascii runs.txt x",
                ),
                step(
                    "Needs a fix",
                    "test -f fixed",
                    "if (-not (Test-Path fixed)) { exit 1 }",
                ),
            ],
        );
        accept(&d.local, &c).unwrap();
        assert!(matches!(run(&c, &env(&d)).await, Outcome::Failed(_)));

        std::fs::write(d.workspace.join("fixed"), "").unwrap();
        assert_eq!(run(&c, &env(&d)).await, Outcome::Done(Then::Continue));

        // The first step ran once, not again.
        let runs = std::fs::read_to_string(d.workspace.join("runs.txt")).unwrap();
        assert_eq!(runs.matches('x').count(), 1);
        assert!(!pending(Some(&c), &d.local));
    }

    #[tokio::test]
    async fn commands_that_were_not_accepted_never_run() {
        let d = dirs();
        let c = config(
            Then::Continue,
            vec![step("Touch", "echo x > ran.txt", "'x' > ran.txt")],
        );
        // No acceptance on record at all.
        let Outcome::Failed(message) = run(&c, &env(&d)).await else {
            panic!("unaccepted commands must not run");
        };
        assert!(message.contains("were not approved"), "{message}");
        assert!(!d.workspace.join("ran.txt").exists());

        // Accepted, then the list changed: the new list is not accepted.
        accept(&d.local, &c).unwrap();
        let mut changed = c.clone();
        changed.steps[0].bash = Some("echo y > ran.txt".into());
        changed.steps[0].powershell = Some("'y' > ran.txt".into());
        assert!(matches!(run(&changed, &env(&d)).await, Outcome::Failed(_)));
        assert!(!d.workspace.join("ran.txt").exists());
        assert!(pending(Some(&changed), &d.local));
    }

    #[tokio::test]
    async fn a_step_with_no_command_for_this_computer_is_skipped() {
        let d = dirs();
        let elsewhere = match Shell::host() {
            Shell::Bash => BootstrapStep {
                name: "Windows only".into(),
                powershell: Some("exit 1".into()),
                ..BootstrapStep::default()
            },
            Shell::PowerShell => BootstrapStep {
                name: "Unix only".into(),
                bash: Some("exit 1".into()),
                ..BootstrapStep::default()
            },
        };
        let c = config(
            Then::Continue,
            vec![elsewhere.clone(), step("Here", "echo hi", "'hi'")],
        );
        accept(&d.local, &c).unwrap();
        assert_eq!(run(&c, &env(&d)).await, Outcome::Done(Then::Continue));
        let state = load(&d.local);
        assert_eq!(state.steps[0].state, StepState::Skipped);
        assert_eq!(state.steps[1].state, StepState::Ok);

        // Finishing on a computer the seed has nothing for is a failure,
        // not a peko that looks ready.
        let d = dirs();
        let c = config(Then::Finish, vec![elsewhere]);
        accept(&d.local, &c).unwrap();
        let Outcome::Failed(message) = run(&c, &env(&d)).await else {
            panic!("nothing ran, so it is not ready");
        };
        assert!(message.contains("nothing was set up"), "{message}");
    }

    #[tokio::test]
    async fn a_step_that_runs_too_long_is_stopped_and_fails() {
        let d = dirs();
        let mut slow = step("Hang", "sleep 30", "Start-Sleep -Seconds 30");
        slow.timeout_secs = Some(1);
        let c = config(Then::Continue, vec![slow]);
        accept(&d.local, &c).unwrap();
        let started = std::time::Instant::now();
        let Outcome::Failed(message) = run(&c, &env(&d)).await else {
            panic!("it times out");
        };
        assert!(
            message.contains("still running after 1 seconds"),
            "{message}"
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
    }

    #[tokio::test]
    async fn a_step_whose_secret_is_missing_fails_without_running() {
        let d = dirs();
        let mut keyed = step("Use key", "echo x > ran.txt", "'x' > ran.txt");
        keyed.secrets = vec!["PROVIDER_KEY".into()];
        let c = config(Then::Continue, vec![keyed]);
        accept(&d.local, &c).unwrap();
        let Outcome::Failed(message) = run(&c, &env(&d)).await else {
            panic!("no secret, no run");
        };
        // With no vault at all, or (when another test installed one) with
        // a vault that does not hold it: either way it says which step
        // and that a secret is missing.
        assert!(
            message.contains("\"Use key\"") && message.contains("secret"),
            "{message}"
        );
        assert!(!d.workspace.join("ran.txt").exists());
    }

    #[test]
    fn kept_output_is_the_end_with_secret_values_taken_out() {
        let secrets = vec![("PROVIDER_KEY".to_string(), "sk-live-0123456789".to_string())];
        let printed = format!("{}configured with sk-live-0123456789", "x".repeat(5000));
        let kept = tail_chars(
            &crate::principal::secret_requests::redact(&printed, &secrets),
            KEPT_OUTPUT_CHARS,
        );
        assert!(kept.ends_with("configured with [secret PROVIDER_KEY]"));
        assert!(!kept.contains("sk-live"));
        assert!(kept.chars().count() <= KEPT_OUTPUT_CHARS + 1);
    }
}
