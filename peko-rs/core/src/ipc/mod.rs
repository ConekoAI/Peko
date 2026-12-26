//! IPC Module — Datagram/Stream Communication Between CLI and Daemon
//!
//! A lightweight request/response protocol: the engine binds a
//! transport; the CLI and Peko Chat send packets to it. A service may
//! send the same packets over HTTP with an API key (ADR-121, [`http`]);
//! that door is off unless `[network] http` is set.
//!
//! ## Transport
//!
//! - **Unix**: Unix domain datagram socket at `$PEKO_HOME/run/daemon.sock`
//!   (or `~/.peko/run/daemon.sock` when `PEKO_HOME` is unset;
//!   file mode 0600 — kernel-enforced peer identity).
//! - **Windows**: Named pipe at `\\.\pipe\peko-{username}` (ADR-038)
//!   with a DACL that grants the current user Generic All — kernel-enforced
//!   peer identity analogous to Unix 0600.
//! - **Other hosts and containers**: the HTTP door with an API key
//!   (`http`, ADR-121). Loopback UDP is retired.
//!
//! ## Protocol
//!
//! Simple request/response with sequencing for streaming:
//! - CLI sends `RequestPacket` to daemon
//! - Daemon sends one or more `ResponsePacket`s back
//! - Streaming responses use `seq` numbers for ordering
//! - Heartbeat packets prevent hanging on dead daemon

pub mod client;
pub mod connection;
pub mod errors;
pub(crate) mod handlers;
pub mod http;
pub mod packet;
pub(crate) mod pipe_read;
pub mod pipe_security;
pub mod response_sink;
pub mod run_tokens;
pub mod schema;
pub(crate) mod send_response;
pub mod server;
pub mod stability;
pub mod stream;
pub mod uploads;

pub use client::DaemonClient;
pub use connection::{ConnectionHandle, ConnectionManager};
pub use errors::unexpected_response;
pub use packet::{AuthCredential, AuthHeader, AuthenticatedRequest, RequestPacket, ResponsePacket};
pub use server::IpcServer;
pub use stream::PacketStream;

/// Send one datagram to `path`, trying before waiting.
///
/// `UnixDatagram::send_to` first waits until the socket is reported
/// writable. gVisor never reports that for a socket that is not
/// connected, so in a container under gVisor every send waited forever.
/// A full queue at the receiver is retried after a short pause, for the
/// same reason: there may be no event to wait for.
#[cfg(unix)]
pub(crate) async fn send_datagram(
    socket: &tokio::net::UnixDatagram,
    bytes: &[u8],
    path: &std::path::Path,
) -> std::io::Result<()> {
    use std::io::ErrorKind;
    use std::os::fd::AsFd;

    // The same socket, still non-blocking, without tokio's wait.
    let direct = std::os::unix::net::UnixDatagram::from(socket.as_fd().try_clone_to_owned()?);
    loop {
        match direct.send_to(bytes, path) {
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Environment variable to override Unix socket path
pub const DAEMON_SOCK_ENV: &str = "PEKO_DAEMON_SOCK";

/// Environment variable to override the Windows named-pipe name (ADR-038).
///
/// On Unix this constant is unused (the env var is read but the
/// `ConnectionManager` discovery ladder never tries a pipe step).
pub const DAEMON_PIPE_ENV: &str = "PEKO_DAEMON_PIPE";

/// Get the default socket path for the current platform
///
/// Resolves under `$PEKO_HOME/run` when `PEKO_HOME` is set (parity
/// with `common::paths::default_config_dir`), else `~/.peko/run`.
/// The explicit `PEKO_DAEMON_SOCK` override is honored by the
/// connection ladder (`connection.rs`) before this default is tried.
pub fn default_socket_path() -> std::path::PathBuf {
    crate::common::paths::default_run_dir().join("daemon.sock")
}

/// Get the default Windows named-pipe name (ADR-038).
///
/// The format is `\\.\pipe\peko-{username}` where `{username}` is
/// sanitised to characters valid in a Win32 pipe name (rejects `\`, `?`,
/// `*`, `<`, `>`, `|`, `"` and is capped at 64 characters to leave
/// headroom under the 256-char `MAX_PATH` limit for the full pipe path).
///
/// On Unix this function does not exist — callers that branch on
/// platform gate the call site with `#[cfg(windows)]`.
#[cfg(windows)]
pub fn default_pipe_name() -> String {
    use std::env;
    let user = env::var("USERNAME")
        .or_else(|_| env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    let safe: String = user
        .chars()
        .map(|c| {
            if matches!(c, '\\' | '?' | '*' | '<' | '>' | '|' | '"') {
                '_'
            } else {
                c
            }
        })
        .take(64)
        .collect();
    format!(r"\\.\pipe\peko-{safe}")
}

/// Get the default PID file path
pub fn default_pid_path() -> std::path::PathBuf {
    crate::common::paths::default_run_dir().join("daemon.pid")
}

/// Ensure the run directory exists.
///
/// ADR-058 D6 (Unix): the directory is hardened to mode `0700` — it
/// holds `daemon.sock`, the local IPC trust boundary, so it gets the
/// same hygiene as the vault and identity-key directories. The chmod
/// runs on every call (not just at creation) so a pre-existing
/// permissive directory is tightened too.
pub fn ensure_run_dir() -> std::io::Result<std::path::PathBuf> {
    let run_dir = crate::common::paths::default_run_dir();
    std::fs::create_dir_all(&run_dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(run_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_default_socket_path_contains_peko() {
        let path = default_socket_path();
        let s = path.to_string_lossy();
        assert!(s.contains(".peko") || std::env::var("PEKO_HOME").is_ok());
        assert!(s.contains("daemon.sock"));
    }

    /// `PEKO_HOME` must isolate the run dir: socket, pid, and
    /// `ensure_run_dir` all resolve under `$PEKO_HOME/run` before the
    /// `~/.peko` fallback. Touches the process-global `PEKO_HOME`
    /// (sets + restores) — serialized with the other env-mutating
    /// tests via `serial_test`.
    #[test]
    #[serial_test::serial]
    fn test_run_dir_honors_peko_home() {
        let tmp = tempfile::tempdir().unwrap();
        let saved = std::env::var("PEKO_HOME").ok();
        // SAFETY: serialized via #[serial]; value restored below.
        unsafe { std::env::set_var("PEKO_HOME", tmp.path()) };

        let sock = default_socket_path();
        let pid = default_pid_path();
        let run_dir = ensure_run_dir().unwrap();

        // SAFETY: same as above.
        match saved {
            Some(v) => unsafe { std::env::set_var("PEKO_HOME", v) },
            None => unsafe { std::env::remove_var("PEKO_HOME") },
        }

        assert_eq!(sock, tmp.path().join("run").join("daemon.sock"));
        assert_eq!(pid, tmp.path().join("run").join("daemon.pid"));
        assert_eq!(run_dir, tmp.path().join("run"));
        assert!(run_dir.is_dir(), "ensure_run_dir must create {run_dir:?}");
    }

    #[test]
    fn test_default_constants() {
        assert_eq!(DAEMON_SOCK_ENV, "PEKO_DAEMON_SOCK");
        assert_eq!(DAEMON_PIPE_ENV, "PEKO_DAEMON_PIPE");
    }

    /// More than the receiver's queue holds arrives whole and in order.
    /// Linux only: macOS reports a full queue as an error (`ENOBUFS`).
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn send_datagram_waits_for_a_full_queue() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.sock");
        let receiver = tokio::net::UnixDatagram::bind(&path).unwrap();
        let sender = tokio::net::UnixDatagram::unbound().unwrap();
        let count = 2000u32;
        let reader = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            let mut buf = [0u8; 4];
            for expected in 0..count {
                receiver.recv(&mut buf).await.unwrap();
                assert_eq!(u32::from_be_bytes(buf), expected);
            }
        });
        for i in 0..count {
            send_datagram(&sender, &i.to_be_bytes(), &path)
                .await
                .unwrap();
        }
        reader.await.unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn test_default_pipe_name_format() {
        let name = default_pipe_name();
        assert!(
            name.starts_with(r"\\.\pipe\peko-"),
            "default pipe name must start with the Windows pipe prefix and `peko-`: {name}"
        );
        // The username suffix must be within the Win32 pipe-name length
        // budget. The full path is allowed up to 256 chars; we cap the
        // suffix at 64 (see `default_pipe_name`), so the full string is
        // bounded by 12 + 64 = 76 chars.
        assert!(
            name.len() <= 256,
            "pipe name exceeds Win32 MAX_PATH (256): {name}"
        );
    }
}
