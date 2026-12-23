//! The engine outlives the app that started it: Peko Chat reads its stderr
//! through a pipe, and when the app is killed every write to that pipe fails.
//! Work that logs must carry on regardless, or messages are lost.

use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use peko_core::ipc::client::DaemonClient;
use peko_core::ipc::packet::ResponsePacket;

const PASSPHRASE: &str = "daemon-log-reader-test-passphrase";

struct DaemonChild(Child);

impl Drop for DaemonChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Read the log until a line contains `needle`, then hand the reader back.
/// Panics with what was read if the engine exits or says nothing in time.
fn read_until(mut log: BufReader<ChildStderr>, needle: &'static str) -> BufReader<ChildStderr> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut seen = String::new();
        loop {
            let from = seen.len();
            let read = log.read_line(&mut seen);
            if !matches!(read, Ok(n) if n > 0) {
                let _ = tx.send(Err(seen));
                return;
            }
            if seen[from..].contains(needle) {
                let _ = tx.send(Ok(log));
                return;
            }
        }
    });
    match rx.recv_timeout(Duration::from_secs(30)) {
        Ok(Ok(log)) => log,
        Ok(Err(seen)) => panic!("the log ended before {needle:?}:\n{seen}"),
        Err(_) => panic!("{needle:?} was not logged in time"),
    }
}

async fn assert_answers(client: &DaemonClient, when: &str) {
    let answer = tokio::time::timeout(Duration::from_secs(10), client.ping()).await;
    assert!(
        matches!(answer, Ok(Ok(ResponsePacket::Pong { .. }))),
        "no answer {when}: {answer:?}"
    );
}

#[test]
fn requests_are_answered_after_the_log_reader_is_gone() {
    let mut builder = tempfile::Builder::new();
    builder.prefix("pd-");
    // A Unix socket path has to be short; macOS's own temp dir is not.
    #[cfg(unix)]
    let home = builder.tempdir_in("/tmp").unwrap();
    #[cfg(windows)]
    let home = builder.tempdir().unwrap();
    let config = home.path().join(".peko");
    std::fs::create_dir_all(config.join("run")).unwrap();

    // For this process too: its client finds the engine through these, and
    // must never fall back to the engine of whoever runs the tests. This is
    // the file's only test and no other thread is running yet.
    std::env::set_var("PEKO_HOME", &config);
    std::env::set_var("PEKO_CONFIG_DIR", &config);
    #[cfg(unix)]
    std::env::set_var("PEKO_DAEMON_SOCK", config.join("run/daemon.sock"));
    #[cfg(windows)]
    std::env::set_var(
        "PEKO_DAEMON_PIPE",
        format!(r"\\.\pipe\peko-log-reader-test-{}", std::process::id()),
    );

    let mut child = DaemonChild(
        Command::new(env!("CARGO_BIN_EXE_peko-daemon"))
            .args(["--foreground", "--sidecar-mode", "--interval", "1"])
            .env("HOME", home.path())
            .env("USERPROFILE", home.path())
            .env("PEKO_DATA_DIR", config.join("data"))
            .env("PEKO_CACHE_DIR", config.join("cache"))
            .env("PEKO_UNLOCK_METHOD", "passphrase")
            .env("PEKO_MASTER_PASSPHRASE", PASSPHRASE)
            .env("PEKO_IDENTITY_PASSPHRASE", PASSPHRASE)
            // At this level the engine logs every request it takes.
            .env("RUST_LOG", "info,peko_core::ipc::server=trace")
            .env_remove("PEKO_TEST_RESOLVER_BOOTSTRAP")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let log = BufReader::new(child.0.stderr.take().unwrap());
    let log = read_until(log, "Daemon ready. Waiting for cron jobs");

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let client = DaemonClient::connect().await.unwrap();

        // Control: with a reader, a request is logged and answered.
        assert_answers(&client, "while the log has a reader").await;
        let log = read_until(log, "Received request");

        drop(log);
        for _ in 0..3 {
            assert_answers(&client, "after the log's reader is gone").await;
        }
    });
    let exited = child.0.try_wait().unwrap();
    assert!(exited.is_none(), "the engine exited: {exited:?}");
}
