//! SidecarSupervisor — the desktop's engine lifecycle owner (ADR-043).
//!
//! The supervisor owns the bundled `peko` sidecar process: it spawns
//! the sidecar at app startup with `--sidecar-mode`, captures stderr
//! (notably `PEKO_VERSION=x.y.z`), watches the child's lifetime, and
//! shuts it down cleanly on app exit. On unexpected exit it
//! auto-restarts the engine once; if the second instance also dies
//! within the give-up window the supervisor surfaces a `Failed` state
//! and emits `engine-state-changed` for the UI to pick up.
//!
//! Until PR #27 lands the user-facing Settings buttons remain, but
//! they go through this supervisor so the legacy code path and the
//! new sidecar path share a single child handle.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_shell::process::{CommandChild, CommandEvent, TerminatedPayload};
use tauri_plugin_shell::ShellExt;
use thiserror::Error;

use crate::ipc::{IpcClient, StatusSnapshot};

const LOG_RING_CAPACITY: usize = 200;
const RESTART_BACKOFF: Duration = Duration::from_secs(2);
const RESTART_GIVEUP_WINDOW: Duration = Duration::from_secs(30);
const MAX_RESTART_ATTEMPTS: u32 = 1;
const LIVENESS_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// How long an engine asked to shut down has before it is killed.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(3);
/// How long `restart` waits for the old engine to be gone.
const RESTART_STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// How often a stop looks whether the engine is gone.
const EXIT_POLL_INTERVAL: Duration = Duration::from_millis(25);
/// The longest quitting the app waits for its engine.
const EXIT_LIMIT: Duration = Duration::from_secs(5);

const STATE_EVENT: &str = "engine-state-changed";
const VERSION_MISMATCH_EVENT: &str = "engine-version-mismatch";

#[derive(Error, Debug)]
pub enum SupervisorError {
    #[error("sidecar binary missing from bundle")]
    BinaryMissing,
    #[error("spawn failed: {0}")]
    Spawn(String),
    #[error("engine not running")]
    NotRunning,
    #[error("shutdown timed out after {0}s")]
    ShutdownTimeout(u64),
}

pub type Result<T> = std::result::Result<T, SupervisorError>;

/// Public-facing engine state surfaced to the UI.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EngineState {
    /// Supervisor constructed but engine never started.
    Stopped,
    /// Spawn issued; waiting for first stderr line / IPC readiness.
    Starting,
    /// Engine is up and emitting.
    Running {
        pid: u32,
        version: String,
        uptime_secs: u64,
    },
    /// Engine exited unexpectedly; supervisor is restarting it.
    Restarting { attempt: u32 },
    /// Engine exited twice within the give-up window; supervisor has
    /// stopped trying and is awaiting user action.
    Failed { message: String },
}

/// Everything the supervisor knows about the engine, in one snapshot.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Diagnostics {
    pub state: EngineState,
    pub pid: Option<u32>,
    pub version: Option<String>,
    pub expected_version: Option<String>,
    pub version_matches: Option<bool>,
    pub uptime_secs: u64,
    pub lockfile_path: String,
    pub socket_path: String,
    pub log_ring: Vec<String>,
    pub restart_count: u32,
    pub last_error: Option<String>,
    /// ADR-043 §adoption: `true` when the supervisor owns the engine
    /// process (spawned a child), `false` when it adopted a foreign
    /// daemon already on the IPC socket.
    pub owns_process: bool,
    /// Launch mode of the running engine (`"sidecar"` or `"headless"`).
    /// `None` when the supervisor owns the engine and hasn't learned
    /// the mode yet, or when the foreign daemon is from a build that
    /// doesn't report it.
    pub mode: Option<String>,
}

/// Payload emitted alongside `engine-version-mismatch` so the UI can
/// show the user which versions are involved. `expected` is the runtime
/// version this app needs; `reason` says which side has to move.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct VersionMismatch {
    pub actual: String,
    pub expected: String,
    pub reason: RuntimeFit,
}

/// How a running runtime compares with the one this app needs
/// (peko-runtime ADR-102 D2/D4). A patch release breaks nothing the app
/// depends on, so any runtime in the same minor line at or above the
/// needed one fits. A later minor line may have changed a request.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeFit {
    /// Same minor line, not older than needed.
    Fits,
    /// Older than this app needs: update the runtime.
    Older,
    /// A later minor (or major) line than this app knows: update the app.
    Newer,
    /// One of the two is not a version this app can read.
    Unknown,
}

/// `X.Y.Z` out of `X.Y.Z`, `X.Y.Z-pre` or `X.Y.Z+build`.
pub fn parse_release(version: &str) -> Option<(u64, u64, u64)> {
    let core = version.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let triple = (
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    );
    parts.next().is_none().then_some(triple)
}

/// Does the runtime reporting `actual` fit an app that needs `needed`?
pub fn runtime_fit(needed: &str, actual: &str) -> RuntimeFit {
    if needed == actual {
        return RuntimeFit::Fits;
    }
    let (Some(need), Some(have)) = (parse_release(needed), parse_release(actual)) else {
        return RuntimeFit::Unknown;
    };
    // The line that may break: the minor while the major is 0, then the major.
    let line = |v: (u64, u64, u64)| if v.0 == 0 { (0, v.1) } else { (v.0, 0) };
    match line(have).cmp(&line(need)) {
        std::cmp::Ordering::Less => RuntimeFit::Older,
        std::cmp::Ordering::Greater => RuntimeFit::Newer,
        std::cmp::Ordering::Equal if have < need => RuntimeFit::Older,
        std::cmp::Ordering::Equal => RuntimeFit::Fits,
    }
}

pub struct Supervisor {
    inner: Arc<Mutex<Inner>>,
    app_handle: AppHandle,
}

struct Inner {
    child: Option<CommandChild>,
    child_pid: Option<u32>,
    state: EngineState,
    version: Option<String>,
    expected_version: Option<String>,
    started_at: Option<Instant>,
    first_exit_at: Option<Instant>,
    restart_count: u32,
    last_error: Option<String>,
    log_ring: VecDeque<String>,
    /// ADR-043 §adoption: `true` when the supervisor is mirroring a
    /// foreign daemon already on the IPC socket. In that case
    /// `child`/`child_pid` are `None` (we never spawned anything) and
    /// `stop()` must not send `kill`. The liveness poll owns
    /// observing the foreign daemon's lifetime instead of the
    /// `CommandEvent::Terminated` stream (which never fires here).
    adopted: bool,
    /// `"sidecar"` or `"headless"` — surfaced by the foreign daemon's
    /// `ResponsePacket::Status::mode`. Used to choose the right
    /// lockfile path in `diagnostics()` and to label the diagnostics
    /// panel "borrowed from X daemon" banner.
    adopted_mode: Option<String>,
    /// Best-effort PID for the adopted daemon, read from the
    /// headless-mode `daemon.pid` lockfile. `None` if the foreign
    /// daemon didn't write one.
    adopted_pid: Option<u32>,
    /// Lockfile path the foreign daemon owns (e.g. `<config>/run/
    /// daemon.pid` for a CLI-launched headless daemon). Reported in
    /// [`Diagnostics`] as `lockfile_path`.
    adopted_lockfile: Option<PathBuf>,
    /// Background task that periodically re-probes the IPC socket
    /// while `adopted == true`. Aborted on `stop()` and on adoption
    /// (state transitions to a real spawn). Stored so `stop()` can
    /// drop it without leaking a thread.
    liveness_handle: Option<tauri::async_runtime::JoinHandle<()>>,
    /// Counts the spawns, and the stops, which end what the last spawn
    /// started. An event from a process with an older number is not about
    /// the engine the rest of this describes.
    generation: u64,
    /// The newest spawn whose process has reported its exit.
    exited: u64,
    /// `stop()` is waiting for the engine to finish. Nothing is spawned or
    /// adopted meanwhile: the socket may still answer.
    stopping: bool,
    /// The app is quitting: nothing is spawned any more.
    closing: bool,
}

/// Who asks for an engine to be spawned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Caller {
    /// Any caller of `start()`.
    Anyone,
    /// The restart after a crash, once its pause is over. `Restarting` is
    /// its own claim on the spawn; whatever else the state says by then,
    /// someone stopped or started the engine meanwhile.
    RestartTask,
}

/// What follows from an engine process's exit.
#[derive(Debug, PartialEq, Eq)]
enum AfterExit {
    /// Asked for, or a process already replaced: nothing.
    Nothing,
    Restart,
    GiveUp,
}

impl Inner {
    fn new() -> Self {
        Self {
            child: None,
            child_pid: None,
            state: EngineState::Stopped,
            version: None,
            expected_version: None,
            started_at: None,
            first_exit_at: None,
            restart_count: 0,
            last_error: None,
            log_ring: VecDeque::with_capacity(LOG_RING_CAPACITY),
            adopted: false,
            adopted_mode: None,
            adopted_pid: None,
            adopted_lockfile: None,
            liveness_handle: None,
            generation: 0,
            exited: 0,
            stopping: false,
            closing: false,
        }
    }

    /// The PID to answer `caller` with when there is nothing for it to
    /// spawn (0 when the process has none yet); `None` when it may spawn.
    fn nothing_to_spawn(&self, caller: Caller) -> Option<u32> {
        let pid = self.child_pid.unwrap_or(0);
        if self.stopping || self.closing {
            return Some(pid);
        }
        match (&self.state, caller) {
            (EngineState::Running { pid, .. }, _) if !self.adopted => Some(*pid),
            (EngineState::Restarting { .. }, Caller::RestartTask) => None,
            (_, Caller::RestartTask) => Some(pid),
            (EngineState::Starting | EngineState::Restarting { .. }, Caller::Anyone) => Some(pid),
            _ => None,
        }
    }

    /// Take the spawn slot. Returns the number of this spawn.
    fn claim(&mut self) -> u64 {
        self.state = EngineState::Starting;
        self.generation += 1;
        self.generation
    }

    /// Spawn `generation` could not be made. `false` when the slot was
    /// taken from it meanwhile, and the state is someone else's.
    fn spawn_failed(&mut self, generation: u64, error: &SupervisorError) -> bool {
        if self.generation != generation {
            return false;
        }
        self.state = EngineState::Failed {
            message: error.to_string(),
        };
        self.last_error = Some(error.to_string());
        true
    }

    /// The process of spawn `generation` has exited; `msg` says how.
    fn on_exit(&mut self, generation: u64, msg: &str) -> AfterExit {
        self.exited = self.exited.max(generation);
        push_log_inner(self, format!("[supervisor] {msg}"));
        if self.generation != generation {
            return AfterExit::Nothing;
        }

        // A run that outlasted the give-up window was a healthy one: its
        // exit gets a fresh restart. One that died sooner (say, while
        // loading the vault) counts toward giving up.
        if self
            .started_at
            .is_some_and(|t| t.elapsed() >= RESTART_GIVEUP_WINDOW)
        {
            self.first_exit_at = None;
            self.restart_count = 0;
        }
        let now = Instant::now();
        let within_giveup = self
            .first_exit_at
            .map(|t| now.duration_since(t) < RESTART_GIVEUP_WINDOW)
            .unwrap_or(false);
        self.child = None;
        self.child_pid = None;

        if self.restart_count < MAX_RESTART_ATTEMPTS && !within_giveup {
            self.first_exit_at = Some(now);
            self.restart_count += 1;
            self.state = EngineState::Restarting {
                attempt: self.restart_count,
            };
            AfterExit::Restart
        } else {
            // Say why, in the daemon's own words when it gave any.
            let message = match last_daemon_error(&self.log_ring) {
                Some(reason) => format!("engine keeps stopping ({msg}): {reason}"),
                None => format!("engine keeps stopping ({msg})"),
            };
            self.state = EngineState::Failed { message };
            self.last_error = Some(msg.to_string());
            AfterExit::GiveUp
        }
    }
}

impl Supervisor {
    pub fn new(app_handle: AppHandle) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::new())),
            app_handle,
        }
    }

    pub fn set_expected_version(&self, v: String) {
        self.inner.lock().unwrap().expected_version = Some(v);
    }

    pub fn state(&self) -> EngineState {
        self.inner.lock().unwrap().state.clone()
    }

    pub fn is_running(&self) -> bool {
        matches!(
            self.inner.lock().unwrap().state,
            EngineState::Running { .. }
        )
    }

    /// Spawn the bundled sidecar with `--sidecar-mode`. Idempotent:
    /// returns the existing PID if already running.
    ///
    /// ADR-043 §adoption: before spawning, probe the IPC socket. If a
    /// daemon is already responding (e.g. the user ran `peko daemon
    /// start` separately), mirror its state without spawning a
    /// competing child. The supervisor then polls IPC every 5 s to
    /// detect when the foreign daemon dies, and demotes to `Stopped`
    /// if it does.
    ///
    /// **Sync on purpose.** An earlier async version bridged the
    /// probe via `IpcClient::new().await`, which combined with the
    /// `tauri::async_runtime::spawn(drive_events)` call inside
    /// `start()` formed a structural Send-cycle:
    ///
    /// ```text
    /// start() → spawn(drive_events) → handle_terminated → spawn(restart_task) → restart_task → start() → …
    /// ```
    ///
    /// rustc can't prove any link in that cycle is `Send`, so the
    /// whole crate fails to compile. A sync probe (using
    /// `std::os::unix::net::UnixDatagram` with a short `read_timeout`)
    /// keeps `start()` free of `.await`, breaking the cycle. The probe
    /// blocks the caller for at most ~200 ms (the socket read
    /// timeout) before falling through to the spawn path.
    ///
    /// A spawn that fails leaves the state at `Failed` with the reason.
    pub fn start(&self) -> Result<u32> {
        self.start_as(Caller::Anyone)
    }

    fn start_as(&self, caller: Caller) -> Result<u32> {
        // No Peko folder yet: setup chooses one, then starts the engine
        // (`home::setup_finish`). Starting now would make `~/.peko`.
        if crate::home::engine_held() {
            return Err(SupervisorError::Spawn(
                "Peko's setup has not chosen a folder yet".into(),
            ));
        }
        // Fast-path + spawn-slot claim. The fast-path matches
        // `Running` (owned) AND `Starting` / `Restarting` so
        // concurrent callers arriving during the startup window
        // (e.g. the IPC client's `ensure_daemon` firing from
        // `ping` etc. on frontend mount) see
        // the in-progress spawn and short-circuit. Without this
        // the race lets N callers each spawn a child, and only
        // the one whose handle `stop()` later takes gets cleaned
        // up — the rest orphan when the desktop closes (T-104 leak).
        //
        // The slot is claimed by setting `state = Starting` under
        // the inner lock BEFORE the spawn returns, so the second
        // check below (post-`sync_probe`) catches any caller that
        // slipped through the first check.
        if let Some(pid) = self.inner.lock().unwrap().nothing_to_spawn(caller) {
            return Ok(pid);
        }

        // ADR-043 §adoption: probe the IPC socket before spawning.
        // If something is already responding, mirror it instead of
        // spawning a competing child.
        if let Some(snap) = sync_probe() {
            self.adopt(snap);
            return Ok(self.inner.lock().unwrap().adopted_pid.unwrap_or(0));
        }

        // Foreign daemon not responding — fall through to the
        // existing spawn path. Clear any stale adoption fields so
        // a previously-adopted-then-stopped state doesn't leak.
        {
            let mut g = self.inner.lock().unwrap();
            if let Some(handle) = g.liveness_handle.take() {
                handle.abort();
            }
            g.adopted = false;
            g.adopted_mode = None;
            g.adopted_pid = None;
            g.adopted_lockfile = None;
        }

        // Re-check + claim the slot. A concurrent caller that
        // passed the first check above may have already claimed
        // between here and there; the re-check under the lock
        // makes the claim atomic with the state read. After this
        // block, state == Starting and any further start() caller
        // hits the fast-path's Starting arm and short-circuits.
        let generation = {
            let mut g = self.inner.lock().unwrap();
            if let Some(pid) = g.nothing_to_spawn(caller) {
                return Ok(pid);
            }
            g.claim()
        };

        let (rx, child) = match self.spawn_sidecar() {
            Ok(spawned) => spawned,
            Err(e) => {
                let ours = self.inner.lock().unwrap().spawn_failed(generation, &e);
                if ours {
                    self.emit_state();
                }
                return Err(e);
            }
        };

        let pid = child.pid();

        {
            let mut g = self.inner.lock().unwrap();
            if g.generation != generation {
                // Stopped while it was being spawned.
                drop(g);
                let _ = child.kill();
                return Err(SupervisorError::NotRunning);
            }
            g.child = Some(child);
            g.child_pid = Some(pid);
            g.started_at = Some(Instant::now());
            g.last_error = None;
        }
        self.emit_state();

        // Reader task: pull CommandEvent, parse stderr, decide on
        // restart when the child terminates.
        let inner = self.inner.clone();
        let app_for_task = self.app_handle.clone();
        tauri::async_runtime::spawn(async move {
            drive_events(inner, app_for_task, generation, rx).await;
        });

        // Note: the supervisor used to block here until the IPC
        // socket responded, but that doesn't help concurrent IPC
        // callers — `ensure_running_async`'s fast-path matches
        // `Starting`/`Running` and returns Ok WITHOUT re-entering
        // `start()`, so the IPC client can still send to a not-yet-
        // bound socket. The real readiness gate lives in
        // `ipc::ensure_daemon` (`peko-desktop/src-tauri/src/ipc/mod.rs`),
        // which polls the socket on every IPC call regardless of
        // supervisor state. Keep `start()` fast so setup() doesn't
        // stall the Tauri runtime — the IPC client pays the wait
        // on its first `principalList` call instead.

        Ok(pid)
    }

    /// Start the bundled engine's process.
    fn spawn_sidecar(
        &self,
    ) -> Result<(tauri::async_runtime::Receiver<CommandEvent>, CommandChild)> {
        let mut command = self
            .app_handle
            .shell()
            .sidecar("peko-daemon")
            .map_err(|e| SupervisorError::Spawn(e.to_string()))?
            // Invoke `peko-daemon` directly. Phase 0.Z-C removed the
            // in-process `Daemon::new + Daemon::run` fallback the CLI
            // used to provide when its `peko-daemon` sibling was
            // missing, so going through `peko daemon start --foreground`
            // would bail immediately unless we also bundled the daemon
            // binary beside `peko` — which we now do (see
            // `externalBin` + `scripts/fetch-peko-sidecar.sh`). Calling
            // the daemon binary directly also avoids the CLI's
            // foreground banner polluting the supervisor's stderr
            // reader before `PEKO_VERSION=` arrives.
            //
            // `--foreground` is accepted by `peko-daemon` as a no-op
            // (the binary is foreground by definition). `PEKO_HOME` /
            // `PEKO_CONFIG_DIR` are inherited from the desktop's own
            // env; the folder setup chose is passed below.
            .args(["--foreground", "--sidecar-mode"]);
        // The folder setup chose, named outright: the engine would find it
        // in the pointer file too, but an explicit `PEKO_HOME` cannot drift.
        if let Some(home) = crate::home::home_for_engine() {
            command = command.env("PEKO_HOME", home);
        }
        command
            .spawn()
            .map_err(|e| SupervisorError::Spawn(e.to_string()))
    }

    /// Mirror a foreign daemon's state. Called from `start()` when
    /// the IPC probe succeeds before we've spawned anything.
    /// Spawns the liveness poll so we notice when the foreign
    /// daemon eventually dies.
    fn adopt(&self, snap: StatusSnapshot) {
        let pid = snap.pid.unwrap_or(0);
        let uptime_secs = snap.uptime_secs;
        let version = snap.version.clone();
        let mode = snap.mode.clone();
        let adopted_lockfile = crate::ipc::headless_pid_file_path();
        let started_at = Instant::now()
            .checked_sub(Duration::from_secs(uptime_secs))
            .unwrap_or_else(Instant::now);

        {
            let mut g = self.inner.lock().unwrap();
            g.adopted = true;
            g.adopted_mode = mode.clone();
            g.adopted_pid = snap.pid;
            g.adopted_lockfile = Some(adopted_lockfile.clone());
            g.version = Some(version.clone());
            g.state = EngineState::Running {
                pid,
                version: version.clone(),
                uptime_secs,
            };
            g.started_at = Some(started_at);
            g.first_exit_at = None;
            g.restart_count = 0;
            g.last_error = None;
            push_log_inner(
                &mut g,
                format!(
                    "[supervisor] adopted foreign {} daemon (pid {pid}, uptime {uptime_secs}s)",
                    mode.as_deref().unwrap_or("headless")
                ),
            );
        }
        self.emit_state();

        // Spawn the liveness poll. It runs until `stop()` aborts the
        // handle (or detects the foreign daemon is gone and self-
        // terminates by transitioning to `Stopped`).
        self.spawn_liveness_poll();
    }

    /// Periodic re-probe for adopted engines. Fires every
    /// `LIVENESS_POLL_INTERVAL`; on probe failure, drops the
    /// supervisor state to `Stopped` and emits `engine-state-
    /// changed`. On success, refreshes `uptime_secs`/`version` if
    /// they changed (e.g. user cycled the CLI daemon).
    fn spawn_liveness_poll(&self) {
        let inner = self.inner.clone();
        let app = self.app_handle.clone();
        let handle = tauri::async_runtime::spawn(async move {
            loop {
                tokio::time::sleep(LIVENESS_POLL_INTERVAL).await;

                let snap = match IpcClient::new().await {
                    Ok(client) => client.probe_status().await,
                    Err(_) => None,
                };

                let mut g = inner.lock().unwrap();
                if !g.adopted {
                    // Adoption was cleared by `stop()` or a restart
                    // already spawned a real child. Stop polling.
                    break;
                }

                match snap {
                    Some(snap) => {
                        // Apply state mutations first, then drop the
                        // borrow on `g.state` before logging (the
                        // log helper takes `&mut Inner`).
                        let mut log_lines: Vec<String> = Vec::new();
                        if let EngineState::Running {
                            uptime_secs,
                            version,
                            pid,
                        } = &mut g.state
                        {
                            let new_pid = snap.pid.unwrap_or(*pid);
                            if *pid != new_pid {
                                log_lines.push(format!(
                                    "[supervisor] adopted daemon pid changed: {pid} -> {new_pid}"
                                ));
                            }
                            *pid = new_pid;
                            *uptime_secs = snap.uptime_secs;
                            if *version != snap.version {
                                log_lines.push(format!(
                                    "[supervisor] adopted daemon version changed: {version} -> {}",
                                    snap.version
                                ));
                                *version = snap.version.clone();
                            }
                            g.version = Some(snap.version.clone());
                            g.adopted_pid = Some(new_pid);
                        }
                        for line in log_lines {
                            push_log_inner(&mut g, line);
                        }
                    }
                    None => {
                        // Foreign daemon is gone. Drop to Stopped —
                        // the user (or the diagnostics-panel Restart
                        // button) decides what to do next.
                        push_log_inner(
                            &mut g,
                            "[supervisor] foreign daemon no longer responding — dropping to Stopped"
                                .to_string(),
                        );
                        let was_pid = match &g.state {
                            EngineState::Running { pid, .. } => Some(*pid),
                            _ => None,
                        };
                        g.adopted = false;
                        g.adopted_mode = None;
                        g.adopted_pid = None;
                        g.adopted_lockfile = None;
                        g.state = EngineState::Stopped;
                        g.started_at = None;
                        g.last_error = was_pid.map(|p| {
                            format!("adopted foreign daemon (was pid {p}) is no longer responding")
                        });
                        drop(g);
                        emit_state_change(&app);
                        break;
                    }
                }
            }
        });

        self.inner.lock().unwrap().liveness_handle = Some(handle);
    }

    /// Stop the engine: ask it to shut down, give it `SHUTDOWN_GRACE` to
    /// finish what it is writing, then kill whatever is left. Blocks until
    /// its process is gone; `false` when it could not be ended. Returns at
    /// once when there is nothing to stop.
    ///
    /// ADR-043 §adoption: when the supervisor is mirroring a foreign
    /// daemon (`adopted == true`), there is no child to stop and no
    /// lockfile to remove. We only cancel the liveness poll and
    /// clear local state; the foreign daemon keeps running.
    fn stop(&self) -> bool {
        let (child, generation) = {
            let mut g = self.inner.lock().unwrap();
            // Another caller is already stopping it: wait for the same end.
            while g.stopping {
                drop(g);
                std::thread::sleep(EXIT_POLL_INTERVAL);
                g = self.inner.lock().unwrap();
            }
            if g.adopted {
                if let Some(handle) = g.liveness_handle.take() {
                    handle.abort();
                }
                g.adopted = false;
                g.adopted_mode = None;
                g.adopted_pid = None;
                g.adopted_lockfile = None;
                g.state = EngineState::Stopped;
                g.started_at = None;
                g.first_exit_at = None;
                g.restart_count = 0;
                push_log_inner(
                    &mut g,
                    "[supervisor] released foreign daemon (still running)".to_string(),
                );
                drop(g);
                self.emit_state();
                return true;
            }
            // From here on its exit was asked for, and a spawn still on its
            // way ends itself.
            let generation = g.generation;
            g.generation += 1;
            match g.child.take() {
                Some(child) => {
                    g.stopping = true;
                    (child, generation)
                }
                None => {
                    g.state = EngineState::Stopped;
                    g.started_at = None;
                    g.first_exit_at = None;
                    g.restart_count = 0;
                    return true;
                }
            }
        };

        let exited = || self.inner.lock().unwrap().exited >= generation;
        let pid = child.pid();
        let gone = end_process(
            || ask_to_shut_down(pid),
            exited,
            || child.kill().is_ok(),
            SHUTDOWN_GRACE,
        );

        let mut g = self.inner.lock().unwrap();
        g.stopping = false;
        g.child_pid = None;
        g.started_at = None;
        g.state = EngineState::Stopped;
        g.restart_count = 0;
        drop(g);
        self.emit_state();
        gone
    }

    /// Stop the engine without blocking the caller's thread, and wait until
    /// its process has exited, so its binary can be replaced or another
    /// engine started. `false` when it was still there after `timeout`. An
    /// adopted engine isn't ours to stop and isn't waited for.
    pub async fn stop_and_wait(self: &Arc<Self>, timeout: Duration) -> bool {
        let sup = self.clone();
        let stopped = tokio::task::spawn_blocking(move || sup.stop());
        matches!(tokio::time::timeout(timeout, stopped).await, Ok(Ok(true)))
    }

    /// Stop the engine as the app quits. Blocks for `EXIT_LIMIT` at most,
    /// and starts nothing afterwards.
    pub fn stop_for_exit(self: &Arc<Self>) {
        self.inner.lock().unwrap().closing = true;
        let sup = self.clone();
        let (done, stopped) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            sup.stop();
            let _ = done.send(());
        });
        let _ = stopped.recv_timeout(EXIT_LIMIT);
    }

    /// Restart: stop + start. For adopted engines the stop is a no-op
    /// (nothing is ended), and `start()` re-probes; if the foreign daemon
    /// died in between, the supervisor demotes to `Stopped` and spawns a
    /// fresh sidecar.
    pub async fn restart(self: &Arc<Self>) -> Result<u32> {
        self.stop_and_wait(RESTART_STOP_TIMEOUT).await;
        self.start()
    }

    /// The current [`Diagnostics`].
    pub fn diagnostics(&self) -> Diagnostics {
        let g = self.inner.lock().unwrap();
        let uptime_secs = g.started_at.map(|t| t.elapsed().as_secs()).unwrap_or(0);
        let version_matches = match (&g.version, &g.expected_version) {
            (Some(actual), Some(expected)) => {
                Some(runtime_fit(expected, actual) == RuntimeFit::Fits)
            }
            _ => None,
        };
        let pid = g.child_pid.or(g.adopted_pid).or_else(|| match &g.state {
            EngineState::Running { pid, .. } => Some(*pid),
            _ => None,
        });
        let lockfile_path = g.adopted_lockfile.clone().unwrap_or_else(lockfile_path);
        let owns_process = !g.adopted;
        let mode = if g.adopted {
            g.adopted_mode.clone()
        } else {
            // Owned engines are by definition sidecar-mode. Report
            // it consistently, without a special case.
            Some("sidecar".to_string())
        };
        Diagnostics {
            state: g.state.clone(),
            pid,
            version: g.version.clone(),
            expected_version: g.expected_version.clone(),
            version_matches,
            uptime_secs,
            lockfile_path: lockfile_path.to_string_lossy().to_string(),
            socket_path: socket_path().to_string_lossy().to_string(),
            log_ring: g.log_ring.iter().cloned().collect(),
            restart_count: g.restart_count,
            last_error: g.last_error.clone(),
            owns_process,
            mode,
        }
    }

    fn emit_state(&self) {
        let snap = self.diagnostics();
        let _ = self.app_handle.emit(STATE_EVENT, &snap.state);
    }
}

/// Install the supervisor into Tauri's managed state. Returns the
/// shared handle so the caller can kick off `start()` immediately.
/// Also stashes the AppHandle in a process-local OnceLock so the
/// IPC client (which doesn't have an injected AppHandle) can route
/// `ensure_running_async` through the supervisor.
pub fn install(app: &AppHandle) -> Arc<Supervisor> {
    let sup = Arc::new(Supervisor::new(app.clone()));
    app.manage(sup.clone());
    APP_HANDLE.set(app.clone()).ok();
    sup
}

/// Fetch the supervisor from Tauri's managed state. Panics if it
/// has not been installed — the only valid call site is post-`setup()`.
pub fn get(app: &AppHandle) -> Arc<Supervisor> {
    app.state::<Arc<Supervisor>>().inner().clone()
}

/// The AppHandle stashed by `install()`. Used by the IPC client to
/// bridge into the supervisor from contexts that don't get the
/// handle passed in directly. `None` if `install` has not run.
pub fn current_app_handle() -> Option<AppHandle> {
    APP_HANDLE.get().cloned()
}

static APP_HANDLE: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

// ─────────────────────────────────────────────────────────────────────
// Background event loop
// ─────────────────────────────────────────────────────────────────────

/// End a process: `ask` it to finish (`false` when it can't be asked), wait
/// up to `grace` until it has `exited`, then `kill` it, which also waits for
/// the exit of one that is already on its way out. Whether it is gone.
fn end_process(
    ask: impl FnOnce() -> bool,
    exited: impl Fn() -> bool,
    kill: impl FnOnce() -> bool,
    grace: Duration,
) -> bool {
    if ask() {
        let deadline = Instant::now() + grace;
        while !exited() && Instant::now() < deadline {
            std::thread::sleep(EXIT_POLL_INTERVAL);
        }
    }
    kill() || exited()
}

/// Ask the engine running as process `pid` to shut down over IPC. `false`
/// when the engine on the socket is not that process: it is still starting,
/// or another engine holds the socket, which is not ours to stop.
fn ask_to_shut_down(pid: u32) -> bool {
    if !engine_listens_as(pid, &crate::home::run_dir()) {
        return false;
    }
    // On a thread and runtime of its own, as in the Windows `sync_probe`,
    // and not waited for: the caller watches the process instead.
    std::thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build();
        if let Ok(rt) = rt {
            rt.block_on(async {
                if let Ok(client) = IpcClient::new().await {
                    let _ = client.shutdown().await;
                }
            });
        }
    });
    true
}

/// Whether process `pid` is the engine listening for `run_dir`: an engine
/// writes its own PID to `daemon.pid` there once it holds the socket (or
/// the Windows pipe), in either mode.
fn engine_listens_as(pid: u32, run_dir: &std::path::Path) -> bool {
    std::fs::read_to_string(run_dir.join("daemon.pid"))
        .is_ok_and(|text| text.trim().parse() == Ok(pid))
}

/// Follow the process of spawn `generation` until it exits.
async fn drive_events(
    inner: Arc<Mutex<Inner>>,
    app: AppHandle,
    generation: u64,
    mut rx: tauri::async_runtime::Receiver<CommandEvent>,
) {
    while let Some(event) = rx.recv().await {
        match event {
            CommandEvent::Stderr(bytes) => {
                let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
                if line.is_empty() {
                    continue;
                }
                handle_stderr_line(&inner, &app, generation, &line);
            }
            CommandEvent::Stdout(bytes) => {
                let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
                if line.is_empty() {
                    continue;
                }
                push_log(&inner, &line);
            }
            CommandEvent::Error(msg) => {
                let mut g = inner.lock().unwrap();
                g.last_error = Some(msg.clone());
                push_log_inner(&mut g, format!("[supervisor] stream error: {msg}"));
            }
            CommandEvent::Terminated(payload) => {
                handle_terminated(&inner, &app, generation, payload).await;
                break;
            }
            _ => {}
        }
    }
}

fn handle_stderr_line(inner: &Arc<Mutex<Inner>>, app: &AppHandle, generation: u64, line: &str) {
    push_log(inner, line);

    // Parse `PEKO_VERSION=x.y.z` (runtime writes this as the FIRST
    // line of stderr in sidecar mode; see ADR-043 §2.3).
    if let Some(version) = parse_peko_version(line) {
        let mut g = inner.lock().unwrap();
        if g.generation != generation {
            return;
        }
        g.version = Some(version.clone());
        // Promote Starting → Running the first time we see a version.
        // The crash counters stay: the runtime prints its version before
        // it loads anything (vault, identity, pekos), so a daemon that
        // dies while loading must still count toward giving up. They
        // reset in `Inner::on_exit` once a run has lasted.
        if matches!(g.state, EngineState::Starting) {
            let pid = g.child_pid.unwrap_or(0);
            g.state = EngineState::Running {
                pid,
                version: version.clone(),
                uptime_secs: 0,
            };
            let expected = g.expected_version.clone();
            drop(g);
            emit_state_change(app);
            if let Some(expected_v) = expected {
                let reason = runtime_fit(&expected_v, &version);
                if reason != RuntimeFit::Fits {
                    let _ = app.emit(
                        VERSION_MISMATCH_EVENT,
                        &VersionMismatch {
                            actual: version,
                            expected: expected_v,
                            reason,
                        },
                    );
                }
            }
            return;
        }
        // Already Running — just update version (unlikely but safe).
        if let EngineState::Running {
            pid, uptime_secs, ..
        } = &mut g.state
        {
            g.state = EngineState::Running {
                pid: *pid,
                version: version.clone(),
                uptime_secs: *uptime_secs,
            };
        }
        let expected = g.expected_version.clone();
        drop(g);
        emit_state_change(app);
        if let Some(expected_v) = expected {
            let reason = runtime_fit(&expected_v, &version);
            if reason != RuntimeFit::Fits {
                let _ = app.emit(
                    VERSION_MISMATCH_EVENT,
                    &VersionMismatch {
                        actual: version,
                        expected: expected_v,
                        reason,
                    },
                );
            }
        }
    }
}

async fn handle_terminated(
    inner: &Arc<Mutex<Inner>>,
    app: &AppHandle,
    generation: u64,
    payload: TerminatedPayload,
) {
    let exit_code = payload.code;
    let signal = payload.signal;
    let msg = match (exit_code, signal) {
        (Some(0), _) => "engine exited cleanly".to_string(),
        (Some(code), _) => format!("engine exited with code {code}"),
        (None, Some(sig)) => format!("engine killed by signal {sig}"),
        (None, None) => "engine terminated".to_string(),
    };

    // Decide while holding the lock; the guard is gone before any await.
    let next = {
        let mut g = inner.lock().unwrap();
        let next = g.on_exit(generation, &msg);
        if next != AfterExit::Nothing {
            // Nobody asked it to stop: say so in a crash report (exit
            // code, signal and version only; pekohub ADR-014).
            crate::telemetry::report_engine_exit(exit_code, signal, g.version.as_deref());
        }
        next
    };

    match next {
        AfterExit::Nothing => {}
        AfterExit::GiveUp => {
            emit_state_change(app);
        }
        AfterExit::Restart => {
            emit_state_change(app);
            // `start_as()` is sync (see the doc comment on
            // `start()` for the Send-cycle rationale), so the
            // restart fits naturally back into this async branch —
            // a sleep, then a sync call that re-spawns the sidecar
            // and a fresh reader task. A failure is in the state.
            tokio::time::sleep(RESTART_BACKOFF).await;
            let _ = get(app).start_as(Caller::RestartTask);
        }
    }
}

/// The daemon's last error line in `log_ring`, without its `Error: `
/// prefix: what `main` printed as it gave up (`Error: Failed to create
/// AppState: …`), else the last `ERROR`-level log line. The supervisor's
/// own lines don't count.
fn last_daemon_error(log_ring: &VecDeque<String>) -> Option<String> {
    let daemon_lines = || {
        log_ring
            .iter()
            .rev()
            .filter(|l| !l.starts_with("[supervisor]"))
    };
    daemon_lines()
        .find_map(|l| l.strip_prefix("Error: "))
        .or_else(|| daemon_lines().find_map(|l| l.split_once(" ERROR ").map(|(_, rest)| rest)))
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
}

fn emit_state_change(app: &AppHandle) {
    let sup = app.state::<Arc<Supervisor>>().inner().clone();
    let snap = sup.diagnostics();
    let _ = app.emit(STATE_EVENT, &snap.state);
}

fn push_log(inner: &Arc<Mutex<Inner>>, line: &str) {
    let mut g = inner.lock().unwrap();
    push_log_inner(&mut g, line.to_string());
}

fn push_log_inner(g: &mut Inner, line: String) {
    if g.log_ring.len() == LOG_RING_CAPACITY {
        g.log_ring.pop_front();
    }
    g.log_ring.push_back(line);
}

// ─────────────────────────────────────────────────────────────────────
// Free helpers — paths and version parsing
// ─────────────────────────────────────────────────────────────────────

/// Sidecar-mode lockfile path. The runtime writes `desktop.lock`
/// (not `daemon.pid`) when started with `--sidecar-mode`, per
/// ADR-043 §2.3 and `daemon_process_service::pid_file_path`.
///
/// Honours `PEKO_CONFIG_DIR` (matches `PathResolver`'s config_dir)
/// so diagnostics point at the correct file when the user has
/// relocated the peko home. Falls back to `~/.peko` like the
/// runtime's resolver.
pub fn lockfile_path() -> PathBuf {
    crate::home::peko_home()
        .unwrap_or_else(|| PathBuf::from(".peko"))
        .join("run")
        .join("desktop.lock")
}

/// IPC socket path the runtime binds in sidecar mode. The runtime
/// does NOT differentiate the socket by mode (it always binds
/// `daemon.sock` on Unix / its named pipe on Windows), so this is
/// informational — it tells the user where to look, not where a
/// sidecar-only socket lives.
pub fn socket_path() -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(crate::ipc::pipe_name())
    }
    #[cfg(unix)]
    {
        crate::home::run_dir().join("daemon.sock")
    }
}

/// Extract `x.y.z` from a line shaped `PEKO_VERSION=x.y.z`. Returns
/// `None` for any other shape (including missing/garbled version).
pub fn parse_peko_version(line: &str) -> Option<String> {
    let rest = line.strip_prefix("PEKO_VERSION=")?;
    let v = rest.trim();
    if v.is_empty() || v.len() > 64 || v.contains(char::is_whitespace) {
        return None;
    }
    if !v
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '+')
    {
        return None;
    }
    Some(v.to_string())
}

/// A reply path no other probe in this process uses.
#[cfg(unix)]
fn probe_socket_path() -> std::path::PathBuf {
    static NEXT_PROBE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT_PROBE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "peko_desktop_probe_{}_{n}.sock",
        std::process::id()
    ))
}

/// Removes the probe's socket file however the probe ends.
#[cfg(unix)]
struct RemoveOnDrop(std::path::PathBuf);

#[cfg(unix)]
impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Sync adoption probe — the sync counterpart of
/// `IpcClient::probe_status`. Returns the same `StatusSnapshot`
/// shape but uses `std::os::unix::net::UnixDatagram` with a short
/// read timeout, so the caller never blocks longer than the
/// timeout. Called from `Supervisor::start()` which must be sync
/// (see the doc comment there for the Send-cycle rationale).
///
/// Returns `None` for any failure mode: socket bind error,
/// `send_to` error, `recv_from` timeout, malformed response, or
/// response type mismatch. Callers treat any `None` as "no foreign
/// daemon listening".
#[cfg(unix)]
pub(crate) fn sync_probe() -> Option<StatusSnapshot> {
    probe_at(&crate::ipc::default_socket_path_for_probe())
}

/// `sync_probe` against the daemon socket at `sock_path`.
#[cfg(unix)]
fn probe_at(sock_path: &std::path::Path) -> Option<StatusSnapshot> {
    use std::os::unix::net::UnixDatagram;
    use std::time::Duration;

    const PROBE_TIMEOUT: Duration = Duration::from_millis(200);

    // `ensure_daemon` probes before every IPC call, so probes run
    // concurrently. Each needs its own reply address: with a shared
    // path, one probe unlinks and rebinds another's socket, takes its
    // reply, and the loser waits out its timeout.
    let tmp = probe_socket_path();
    let _ = std::fs::remove_file(&tmp);
    let socket = UnixDatagram::bind(&tmp).ok()?;
    let _cleanup = RemoveOnDrop(tmp);
    socket.set_read_timeout(Some(PROBE_TIMEOUT)).ok()?;
    socket.set_write_timeout(Some(PROBE_TIMEOUT)).ok()?;

    let req = serde_json::json!({
        "type": "status",
        "protocol_version": crate::ipc::PROTOCOL_VERSION,
        "request_id": 0u64,
    });
    let bytes = serde_json::to_vec(&req).ok()?;
    socket.send_to(&bytes, sock_path).ok()?;

    let mut buf = [0u8; 65536];
    let len = socket.recv(&mut buf).ok()?;

    let value: serde_json::Value = serde_json::from_slice(&buf[..len]).ok()?;
    if value.get("type").and_then(|v| v.as_str()) != Some("status") {
        return None;
    }
    let version = value
        .get("version")
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string();
    let uptime_secs = value
        .get("uptime_secs")
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let mode = value
        .get("mode")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    let pid = crate::ipc::read_pid_file_for_probe(&crate::ipc::headless_pid_file_path());
    Some(StatusSnapshot {
        version,
        uptime_secs,
        mode,
        pid,
    })
}

#[cfg(windows)]
pub(crate) fn sync_probe() -> Option<StatusSnapshot> {
    // Windows talks to the daemon's named pipe, and std has no pipe
    // client with a read timeout. Run the async probe on a thread of
    // its own with its own runtime: the caller may itself be on a
    // runtime thread, where `block_on` would panic. A missing pipe
    // fails at once; the timeout bounds a wedged daemon.
    use std::time::Duration;

    const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

    std::thread::spawn(|| {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        rt.block_on(async {
            tokio::time::timeout(PROBE_TIMEOUT, async {
                crate::ipc::IpcClient::new()
                    .await
                    .ok()?
                    .probe_status()
                    .await
            })
            .await
            .ok()
            .flatten()
        })
    })
    .join()
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Probes run at once (`ensure_daemon` probes before every IPC
    /// call) each get their own reply, and leave no socket file behind.
    #[cfg(unix)]
    #[test]
    fn concurrent_probes_each_get_their_own_reply() {
        use std::os::unix::net::UnixDatagram;

        let dir = tempfile::tempdir().unwrap();
        let daemon_path = dir.path().join("daemon.sock");
        let daemon = UnixDatagram::bind(&daemon_path).unwrap();
        // A probe that never sends must fail the test, not hang it.
        daemon
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        const PROBES: usize = 8;
        let fake_daemon = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut peers = Vec::new();
            // Collect every request before answering, so all probes
            // are bound and waiting at once.
            for _ in 0..PROBES {
                let Ok((_, addr)) = daemon.recv_from(&mut buf) else {
                    break;
                };
                // A probe whose file another probe unlinked has no
                // address left to answer.
                if let Some(path) = addr.as_pathname() {
                    peers.push(path.to_path_buf());
                }
            }
            let reply = br#"{"type":"status","version":"9.9.9","uptime_secs":1}"#;
            for peer in &peers {
                daemon.send_to(reply, peer).unwrap();
            }
            peers
        });

        let path = daemon_path.clone();
        let probes: Vec<_> = (0..PROBES)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || probe_at(&path))
            })
            .collect();
        let answered = probes
            .into_iter()
            .map(|p| p.join().unwrap())
            .filter(|s| s.as_ref().is_some_and(|s| s.version == "9.9.9"))
            .count();
        let peers = fake_daemon.join().unwrap();

        assert_eq!(answered, PROBES, "every probe gets a reply");
        let distinct: std::collections::HashSet<_> = peers.iter().collect();
        assert_eq!(distinct.len(), PROBES, "each probe has its own reply path");
        assert!(
            peers.iter().all(|p| !p.exists()),
            "probes remove their socket files"
        );
    }

    fn running(pid: u32) -> EngineState {
        EngineState::Running {
            pid,
            version: "1.0.0".into(),
            uptime_secs: 0,
        }
    }

    #[test]
    fn a_restart_after_a_crash_spawns_and_other_callers_wait_for_it() {
        let mut g = Inner::new();
        let first = g.claim();
        g.child_pid = Some(7);
        assert_eq!(g.on_exit(first, "killed"), AfterExit::Restart);
        assert_eq!(g.state, EngineState::Restarting { attempt: 1 });
        // A caller that comes during the pause leaves it to the restart.
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), Some(0));
        assert_eq!(g.nothing_to_spawn(Caller::RestartTask), None);

        // The restarted engine dies at once too: enough.
        let second = g.claim();
        assert_eq!(g.state, EngineState::Starting);
        assert_eq!(g.on_exit(second, "killed"), AfterExit::GiveUp);
        assert!(matches!(g.state, EngineState::Failed { .. }));
    }

    /// Whoever stopped or started the engine during the pause has decided.
    #[test]
    fn a_restart_whose_turn_has_passed_spawns_nothing() {
        let mut g = Inner::new();
        assert_eq!(g.nothing_to_spawn(Caller::RestartTask), Some(0));
        g.state = EngineState::Starting;
        assert_eq!(g.nothing_to_spawn(Caller::RestartTask), Some(0));
        g.state = running(7);
        assert_eq!(g.nothing_to_spawn(Caller::RestartTask), Some(7));
    }

    #[test]
    fn only_one_caller_spawns() {
        let mut g = Inner::new();
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), None);
        g.claim();
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), Some(0));
        g.child_pid = Some(7);
        g.state = running(7);
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), Some(7));
        // One that isn't ours is looked for again.
        g.adopted = true;
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), None);
    }

    #[test]
    fn nothing_is_spawned_while_an_engine_stops_or_the_app_quits() {
        let mut g = Inner::new();
        g.child_pid = Some(7);
        g.stopping = true;
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), Some(7));
        g.child_pid = None;
        g.stopping = false;
        g.closing = true;
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), Some(0));
        g.state = EngineState::Restarting { attempt: 1 };
        assert_eq!(g.nothing_to_spawn(Caller::RestartTask), Some(0));
    }

    /// The exit of a replaced engine is reported late, once its pipes are
    /// drained; the new one keeps running.
    #[test]
    fn the_exit_of_a_replaced_engine_leaves_the_new_one_alone() {
        let mut g = Inner::new();
        let old = g.claim();
        g.child_pid = Some(7);
        let new = g.claim();
        g.child_pid = Some(8);
        g.state = running(8);

        assert_eq!(g.on_exit(old, "killed"), AfterExit::Nothing);
        assert_eq!(g.state, running(8));
        assert_eq!(g.child_pid, Some(8));
        assert_eq!(g.exited, old);

        assert_eq!(g.on_exit(new, "killed"), AfterExit::Restart);
    }

    #[test]
    fn a_failed_spawn_says_why_and_can_be_tried_again() {
        let mut g = Inner::new();
        let generation = g.claim();
        let error = SupervisorError::Spawn("no such file".into());
        assert!(g.spawn_failed(generation, &error));
        assert_eq!(
            g.state,
            EngineState::Failed {
                message: "spawn failed: no such file".into()
            }
        );
        assert_eq!(g.last_error.as_deref(), Some("spawn failed: no such file"));
        assert_eq!(g.nothing_to_spawn(Caller::Anyone), None);

        // Not when another spawn has the slot by then.
        let late = g.claim();
        g.claim();
        assert!(!g.spawn_failed(late, &error));
        assert_eq!(g.state, EngineState::Starting);
    }

    #[test]
    fn an_engine_that_finishes_in_time_is_waited_for() {
        let polls = std::cell::Cell::new(0);
        let gone = end_process(
            || true,
            || {
                polls.set(polls.get() + 1);
                polls.get() == 3
            },
            || {
                assert_eq!(polls.get(), 3, "killed before it had finished");
                true
            },
            Duration::from_secs(60),
        );
        assert!(gone);
    }

    #[test]
    fn an_engine_that_does_not_finish_is_killed_after_the_grace() {
        let grace = Duration::from_millis(60);
        let started = Instant::now();
        assert!(end_process(|| true, || false, || true, grace));
        assert!(started.elapsed() >= grace);

        // One that can't be asked isn't waited for.
        let started = Instant::now();
        assert!(end_process(
            || false,
            || false,
            || true,
            Duration::from_secs(60)
        ));
        assert!(started.elapsed() < Duration::from_secs(30));

        assert!(!end_process(|| false, || false, || false, grace));
    }

    /// Only the engine this app started is asked to shut down: the one on
    /// the socket may be another's.
    #[test]
    fn an_engine_is_asked_only_when_the_socket_is_its_own() {
        let run = tempfile::tempdir().unwrap();
        assert!(!engine_listens_as(7, run.path()), "still starting");
        std::fs::write(run.path().join("daemon.pid"), "8").unwrap();
        assert!(!engine_listens_as(7, run.path()), "another engine");
        std::fs::write(run.path().join("daemon.pid"), "7\n").unwrap();
        assert!(engine_listens_as(7, run.path()));
    }

    #[test]
    fn engine_state_serialization_roundtrip() {
        let s = EngineState::Running {
            pid: 4242,
            version: "0.1.0".to_string(),
            uptime_secs: 12,
        };
        let json = serde_json::to_string(&s).unwrap();
        assert!(json.contains("\"kind\":\"running\""));
        assert!(json.contains("\"pid\":4242"));
        assert!(json.contains("\"version\":\"0.1.0\""));
        let back: EngineState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn engine_state_failed_carries_message() {
        let s = EngineState::Failed {
            message: "boom".into(),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: EngineState = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn a_runtime_in_the_same_minor_line_and_not_older_fits() {
        assert_eq!(runtime_fit("0.1.2", "0.1.2"), RuntimeFit::Fits);
        assert_eq!(runtime_fit("0.1.2", "0.1.9"), RuntimeFit::Fits);
        assert_eq!(runtime_fit("0.1.0", "0.1.0-rc.6"), RuntimeFit::Fits);
        assert_eq!(runtime_fit("1.2.0", "1.4.1"), RuntimeFit::Fits);
    }

    #[test]
    fn an_older_runtime_or_a_later_line_does_not_fit() {
        assert_eq!(runtime_fit("0.1.2", "0.1.1"), RuntimeFit::Older);
        assert_eq!(runtime_fit("0.2.0", "0.1.9"), RuntimeFit::Older);
        assert_eq!(runtime_fit("1.2.0", "1.1.9"), RuntimeFit::Older);
        assert_eq!(runtime_fit("0.1.2", "0.2.0"), RuntimeFit::Newer);
        assert_eq!(runtime_fit("0.9.0", "1.0.0"), RuntimeFit::Newer);
        assert_eq!(runtime_fit("1.2.0", "2.0.0"), RuntimeFit::Newer);
        assert_eq!(runtime_fit("0.1.2", "dev"), RuntimeFit::Unknown);
        assert_eq!(runtime_fit("0.1.2", "0.1"), RuntimeFit::Unknown);
    }

    #[test]
    fn a_mismatch_says_which_side_has_to_move() {
        let m = VersionMismatch {
            actual: "0.1.1".into(),
            expected: "0.1.2".into(),
            reason: RuntimeFit::Older,
        };
        let json = serde_json::to_value(&m).unwrap();
        assert_eq!(json["reason"], "older");
    }

    #[test]
    fn parse_peko_version_accepts_canonical() {
        assert_eq!(
            parse_peko_version("PEKO_VERSION=1.2.3"),
            Some("1.2.3".to_string())
        );
    }

    #[test]
    fn parse_peko_version_accepts_prerelease() {
        assert_eq!(
            parse_peko_version("PEKO_VERSION=0.1.0-rc.1+build.7"),
            Some("0.1.0-rc.1+build.7".to_string())
        );
    }

    #[test]
    fn parse_peko_version_rejects_other_lines() {
        assert_eq!(parse_peko_version("PEKO_VERSION="), None);
        assert_eq!(parse_peko_version("PEKO_VERSION= "), None);
        assert_eq!(
            parse_peko_version("PEKO_VERSION=garbage version with spaces"),
            None
        );
        assert_eq!(parse_peko_version("not a version line"), None);
        assert!(parse_peko_version("PEKO_VERSION=").is_none());
    }

    #[test]
    fn parse_peko_version_rejects_oversized() {
        let huge = "a".repeat(200);
        let line = format!("PEKO_VERSION={huge}");
        assert!(parse_peko_version(&line).is_none());
    }

    #[test]
    fn lockfile_path_contains_desktop_lock() {
        let p = lockfile_path();
        assert!(p.to_string_lossy().contains("desktop.lock"));
        assert!(!p.to_string_lossy().contains("daemon.pid"));
    }

    #[test]
    fn log_ring_caps_at_capacity() {
        let mut g = Inner::new();
        for i in 0..(LOG_RING_CAPACITY + 50) {
            push_log_inner(&mut g, format!("line {i}"));
        }
        assert_eq!(g.log_ring.len(), LOG_RING_CAPACITY);
        // Oldest entries were evicted; newest entries remain.
        assert_eq!(
            g.log_ring.back().unwrap(),
            &format!("line {}", LOG_RING_CAPACITY + 50 - 1)
        );
    }

    #[test]
    fn last_daemon_error_is_what_the_daemon_gave_up_on() {
        let ring: VecDeque<String> = [
            "PEKO_VERSION=0.8.0",
            "2026-11-28T14:24:28Z  WARN peko_identity::keychain: Keychain probe: failed",
            "Error: Failed to create AppState: no master passphrase available",
            "[supervisor] engine exited with code 1",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            last_daemon_error(&ring).as_deref(),
            Some("Failed to create AppState: no master passphrase available")
        );
    }

    #[test]
    fn last_daemon_error_falls_back_to_an_error_log_line() {
        let ring: VecDeque<String> = [
            "2026-11-28T14:24:28Z ERROR peko_core::daemon: pipe already in use",
            "[supervisor] engine exited with code 1",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            last_daemon_error(&ring).as_deref(),
            Some("peko_core::daemon: pipe already in use")
        );
        let quiet: VecDeque<String> = ["PEKO_VERSION=0.8.0", "[supervisor] Error: not mine"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(last_daemon_error(&quiet), None);
    }

    #[test]
    fn version_matches_derivation() {
        // Both sides present and equal → true.
        let (v, e) = (Some("0.1.0".to_string()), Some("0.1.0".to_string()));
        let matches = match (&v, &e) {
            (Some(a), Some(b)) => Some(a == b),
            _ => None,
        };
        assert_eq!(matches, Some(true));

        // Both sides present but different → false.
        let e2 = Some("0.2.0".to_string());
        let matches2 = match (&v, &e2) {
            (Some(a), Some(b)) => Some(a == b),
            _ => None,
        };
        assert_eq!(matches2, Some(false));

        // Either side missing → None.
        let e3: Option<String> = None;
        let matches3 = match (&v, &e3) {
            (Some(a), Some(b)) => Some(a == b),
            _ => None,
        };
        assert_eq!(matches3, None);
    }

    #[test]
    fn socket_path_is_well_formed() {
        let p = socket_path();
        let s = p.to_string_lossy();
        #[cfg(windows)]
        assert!(
            s.starts_with(r"\\.\pipe\"),
            "windows endpoint should be the daemon's named pipe, got {s}"
        );
        #[cfg(unix)]
        assert!(
            s.contains("daemon.sock"),
            "unix socket should be daemon.sock, got {s}"
        );
    }
}
