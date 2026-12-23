//! Advisory file locking for persistent runtime stores
//!
//! A lock is a file created with `O_EXCL`; whoever created it holds it.
//! - Acquiring waits up to a timeout.
//! - A lock this process holds is never taken over, however old it is: the
//!   computer may have slept while it was held.
//! - Another process's lock is stale once that process is gone, or once it
//!   is older than [`DEFAULT_STALE_LOCK_MS`] (a PID can be used again after
//!   a crash).
//! - Each acquisition writes its own token, and releasing removes the file
//!   only while it still holds that token.

use anyhow::{Context, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};
use tokio::fs;
use tokio::io::AsyncWriteExt;
use tracing::{debug, warn};

/// Default stale lock threshold (30 seconds)
pub const DEFAULT_STALE_LOCK_MS: u64 = 30_000;

/// Lock file content format
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct LockPayload {
    pid: u32,
    created_at: String, // ISO 8601
    /// Whose acquisition this is. Empty in a file an older version wrote.
    #[serde(default)]
    token: String,
}

/// Lock files this process holds, or is about to create.
static HELD_HERE: LazyLock<Mutex<HashSet<PathBuf>>> = LazyLock::new(Mutex::default);

/// This process's claim to a lock file, given up when dropped.
struct Claim(PathBuf);

impl Claim {
    /// `None` when something in this process already has it.
    fn take(lock_path: &Path) -> Option<Self> {
        HELD_HERE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(lock_path.to_path_buf())
            .then(|| Self(lock_path.to_path_buf()))
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        HELD_HERE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.0);
    }
}

/// A token no other acquisition on this computer has.
fn new_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// An acquired file lock that releases when dropped
pub struct FileLock {
    lock_path: PathBuf,
    token: String,
    released: bool,
    /// Given up after the file is gone: fields drop after `Drop::drop`.
    _claim: Claim,
}

impl FileLock {
    /// Acquire a lock on the given data file
    ///
    /// # Arguments
    /// * `session_path` - Path to the data file (not the lock file)
    /// * `timeout_ms` - Maximum time to wait for the lock
    ///
    /// # Returns
    /// * `Ok(FileLock)` - Lock acquired successfully
    /// * `Err` - Timeout or other error
    pub async fn acquire(session_path: impl AsRef<Path>, timeout_ms: u64) -> Result<Self> {
        Self::acquire_at(Self::lock_path(&session_path), timeout_ms).await
    }

    /// Acquire a lock at an explicit lock-file path
    ///
    /// Unlike [`FileLock::acquire`], the caller supplies the lock file
    /// location directly. This is the entry point for lock schemes whose
    /// lock path cannot be derived from the data path by a fixed rule —
    /// e.g. [`crate::WorkspaceFileLock`], which hashes the canonical
    /// target path into a runtime-owned lock directory (deriving
    /// `<data>.lock` beside the data file would collide for `foo.txt`
    /// vs `foo.md`).
    ///
    /// # Arguments
    /// * `lock_path` - Full path of the lock file to create
    /// * `timeout_ms` - Maximum time to wait for the lock
    pub async fn acquire_at(lock_path: impl AsRef<Path>, timeout_ms: u64) -> Result<Self> {
        let lock_path = lock_path.as_ref().to_path_buf();
        let start = SystemTime::now();
        let timeout = Duration::from_millis(timeout_ms);

        loop {
            // Try to acquire the lock
            match Self::try_acquire(&lock_path).await {
                Ok(lock) => return Ok(lock),
                Err(e) => {
                    let elapsed = start.elapsed().unwrap_or(Duration::MAX);
                    if elapsed >= timeout {
                        return Err(anyhow::anyhow!(
                            "Lock acquisition timeout after {timeout_ms}ms: {e}"
                        ));
                    }

                    // Wait a bit before retrying (exponential backoff)
                    let delay = std::cmp::min(100, 10 * (elapsed.as_millis() as u64 / 100 + 1));
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
            }
        }
    }

    /// Try to acquire the lock immediately (non-blocking)
    async fn try_acquire(lock_path: &Path) -> Result<FileLock> {
        let Some(claim) = Claim::take(lock_path) else {
            return Err(anyhow::anyhow!("Lock file exists and is active"));
        };

        // Check if lock exists and is stale
        if lock_path.exists() {
            match Self::stale_content(lock_path).await {
                Ok(Some(stale)) => {
                    // Another process may have taken it over since. Read and
                    // removed in one go, so that nothing here runs between.
                    if std::fs::read(lock_path).ok().as_ref() != Some(&stale) {
                        return Err(anyhow::anyhow!("Lock file exists and is active"));
                    }
                    warn!("Removing stale lock file: {}", lock_path.display());
                    std::fs::remove_file(lock_path).context("Failed to remove stale lock file")?;
                }
                Ok(None) => {
                    return Err(anyhow::anyhow!("Lock file exists and is active"));
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    debug!("Lock file was removed by another process, continuing...");
                }
                Err(e) => {
                    return Err(e).context("Failed to read lock file");
                }
            }
        }

        // Create the lock file with O_EXCL (`create_new`) — the atomic
        // test-and-set that makes this a real lock. The previous
        // write-tmp-then-rename sequence was NOT exclusive: two
        // same-process acquirers both observed `exists() == false` and
        // both renamed over the same path, so both believed they held
        // the lock (CI flake:
        // `concurrent_invites_do_not_lose_members` — two "holders"
        // then raced the members.json tmp-rename and one renamed a
        // file the other had already moved).
        let payload = LockPayload {
            pid: std::process::id(),
            created_at: chrono::Utc::now().to_rfc3339(),
            token: new_token(),
        };
        let json = serde_json::to_string(&payload)?;
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_path)
            .await
        {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(anyhow::anyhow!("Lock file exists and is active"));
            }
            Err(e) => {
                return Err(e).context("Failed to create lock file");
            }
        };
        file.write_all(json.as_bytes()).await?;
        file.flush().await?;

        debug!("Acquired lock: {}", lock_path.display());

        Ok(FileLock {
            lock_path: lock_path.to_path_buf(),
            token: payload.token,
            released: false,
            _claim: claim,
        })
    }

    /// What an existing lock file holds, if it is stale. `None` while it is
    /// active.
    async fn stale_content(lock_path: &Path) -> std::io::Result<Option<Vec<u8>>> {
        let content = fs::read(lock_path).await?;
        let stale = Self::is_stale(lock_path, &content).await;
        Ok(stale.then_some(content))
    }

    async fn is_stale(lock_path: &Path, content: &[u8]) -> bool {
        let written = serde_json::from_slice::<LockPayload>(content)
            .ok()
            .and_then(|p| {
                let created = chrono::DateTime::parse_from_rfc3339(&p.created_at).ok()?;
                Some((p.pid, created))
            });
        let (pid, created) = match written {
            Some(w) => w,
            None => {
                // The payload is missing or half-written: a concurrent
                // acquirer may have created the file (O_EXCL) but not
                // finished writing yet — that window is not atomic.
                // Treat a YOUNG file as active (never delete another
                // acquirer's fresh lock); only an old corrupt file is
                // stale and removable.
                let age_ms = fs::metadata(lock_path)
                    .await
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.elapsed().ok())
                    .map(|d| d.as_millis() as i64);
                return age_ms
                    .map(|a| a > DEFAULT_STALE_LOCK_MS as i64)
                    .unwrap_or(true);
            }
        };

        // Check if PID is still alive
        if !Self::is_pid_alive(pid) {
            return true;
        }

        // Check if lock is old enough to be considered stale
        let age = chrono::Utc::now().signed_duration_since(created);

        age.num_milliseconds() > DEFAULT_STALE_LOCK_MS as i64
    }

    /// Check if a process with the given PID is alive
    #[cfg(unix)]
    fn is_pid_alive(pid: u32) -> bool {
        // On Unix, send signal 0 to check if process exists
        unsafe { libc::kill(pid as i32, 0) == 0 }
    }

    #[cfg(windows)]
    fn is_pid_alive(pid: u32) -> bool {
        // On Windows, try to open the process
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
        use windows_sys::Win32::System::Threading::OpenProcess;
        use windows_sys::Win32::System::Threading::PROCESS_QUERY_INFORMATION;

        unsafe {
            let handle: HANDLE = OpenProcess(PROCESS_QUERY_INFORMATION, 0, pid);
            if handle.is_null() {
                return false;
            }
            CloseHandle(handle);
            true
        }
    }

    /// Get the lock file path for a session file
    fn lock_path(session_path: impl AsRef<Path>) -> PathBuf {
        session_path.as_ref().with_extension("lock")
    }

    /// Explicitly release the lock
    pub async fn release(mut self) -> Result<()> {
        self.do_release()
    }

    // Synchronous, so that a cancelled release cannot leave a removal
    // running that would hit the next holder's file.
    fn do_release(&mut self) -> Result<()> {
        if self.released {
            return Ok(());
        }

        match std::fs::read(&self.lock_path) {
            Ok(content) if self.wrote(&content) => {
                std::fs::remove_file(&self.lock_path).context("Failed to remove lock file")?;
            }
            Ok(_) => warn!(
                "Lock file {} was taken over while it was held here",
                self.lock_path.display()
            ),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e).context("Failed to read lock file"),
        }

        debug!("Released lock: {}", self.lock_path.display());
        self.released = true;
        Ok(())
    }

    /// Whether `content` is what this acquisition wrote.
    fn wrote(&self, content: &[u8]) -> bool {
        serde_json::from_slice::<LockPayload>(content).is_ok_and(|p| p.token == self.token)
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.do_release();
    }
}

// Lock manager for coordinating access to multiple session files.
//
// **Removed (ADR-065).** `LockManager` was dead code — nothing in the
// workspace constructed it — and its refcount branch was broken: when
// a lock was already held in-process it incremented the refcount but
// then *still* called `FileLock::acquire`, which fails against the
// holder's own lock file. Cross-process locking now goes through
// `FileLock` directly (session stores) or `WorkspaceFileLock`
// (workspace files); in-process serialization for tool dispatch is
// the engine's `ParallelGate`, which is the correct layer for it.

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[tokio::test]
    async fn test_lock_acquire_release() {
        let temp = TempDir::new().unwrap();
        let session_file = temp.path().join("test.jsonl");

        // Acquire lock
        let lock = FileLock::acquire(&session_file, 1000).await.unwrap();
        assert!(session_file.with_extension("lock").exists());

        // Release lock
        lock.release().await.unwrap();
        assert!(!session_file.with_extension("lock").exists());
    }

    #[tokio::test]
    async fn test_lock_timeout() {
        let temp = TempDir::new().unwrap();
        let session_file = temp.path().join("test.jsonl");

        // Create a lock file with a fake PID that doesn't exist
        let lock_path = session_file.with_extension("lock");
        let payload = LockPayload {
            pid: 99999, // Non-existent PID
            created_at: chrono::Utc::now().to_rfc3339(),
            token: String::new(),
        };
        fs::write(&lock_path, serde_json::to_string(&payload).unwrap())
            .await
            .unwrap();

        // Should be able to acquire (stale lock removal)
        let lock = FileLock::acquire(&session_file, 1000).await.unwrap();
        lock.release().await.unwrap();
    }

    /// A lock file as another process, alive and long asleep, left it.
    fn aged(token: &str) -> String {
        let created = chrono::Utc::now() - chrono::Duration::hours(1);
        serde_json::to_string(&LockPayload {
            pid: std::process::id(),
            created_at: created.to_rfc3339(),
            token: token.into(),
        })
        .unwrap()
    }

    #[tokio::test]
    async fn an_aged_lock_held_here_is_not_taken_over() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("test.jsonl");
        let lock_path = data.with_extension("lock");

        let held = FileLock::acquire(&data, 1000).await.unwrap();
        // The computer slept: the file is an hour old.
        std::fs::write(&lock_path, aged(&held.token)).unwrap();
        assert!(FileLock::acquire(&data, 100).await.is_err());

        held.release().await.unwrap();
        assert!(!lock_path.exists());
        FileLock::acquire(&data, 1000).await.unwrap();
    }

    #[tokio::test]
    async fn releasing_leaves_the_file_of_whoever_took_the_lock_over() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("test.jsonl");
        let lock_path = data.with_extension("lock");

        for explicit in [true, false] {
            let held = FileLock::acquire(&data, 1000).await.unwrap();
            let theirs = aged("another process");
            std::fs::write(&lock_path, &theirs).unwrap();
            if explicit {
                held.release().await.unwrap();
            } else {
                drop(held);
            }
            assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), theirs);
            // Not held here any more, so its age counts again.
            FileLock::acquire(&data, 1000).await.unwrap();
        }
    }

    /// A lock file from a version that wrote no token is still understood.
    #[tokio::test]
    async fn a_lock_without_a_token_is_active_until_it_ages() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("test.jsonl");
        let lock_path = data.with_extension("lock");
        let write = |age: chrono::Duration| {
            let json = serde_json::json!({
                "pid": std::process::id(),
                "created_at": (chrono::Utc::now() - age).to_rfc3339(),
            });
            std::fs::write(&lock_path, json.to_string()).unwrap();
        };

        write(chrono::Duration::zero());
        assert!(FileLock::acquire(&data, 100).await.is_err());
        write(chrono::Duration::minutes(1));
        FileLock::acquire(&data, 1000).await.unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn one_task_at_a_time_holds_a_lock_left_stale() {
        let temp = TempDir::new().unwrap();
        let data = temp.path().join("test.jsonl");
        std::fs::write(data.with_extension("lock"), aged("gone")).unwrap();
        let holders = std::sync::Arc::new(AtomicU64::new(0));
        let tasks: Vec<_> = (0..16)
            .map(|_| {
                let (data, holders) = (data.clone(), holders.clone());
                tokio::spawn(async move {
                    let lock = FileLock::acquire(&data, 10_000).await.unwrap();
                    assert_eq!(holders.fetch_add(1, Ordering::SeqCst), 0);
                    tokio::time::sleep(Duration::from_millis(2)).await;
                    holders.fetch_sub(1, Ordering::SeqCst);
                    lock.release().await.unwrap();
                })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
    }
}
