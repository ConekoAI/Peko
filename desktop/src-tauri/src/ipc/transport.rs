//! The desktop's connection to the daemon's local IPC endpoint.
//!
//! - **Unix**: a datagram socket bound at a per-client temp path. Each
//!   request is sent to `<Peko folder>/run/daemon.sock`, and the daemon replies
//!   to the path it came from.
//! - **Windows**: the daemon's named pipe (runtime ADR-038), `PEKO_DAEMON_PIPE`
//!   or `\\.\pipe\peko-{user}`. Each `send` opens a fresh connection for one
//!   request; `recv` reads that request's responses one packet at a time.
//!   A packet over 4 KiB arrives from the pipe in pieces ([`read_packet`]).
//!   The pipe's DACL admits only the user the daemon runs as.

use super::{IpcError, Result};

pub(crate) struct Transport {
    #[cfg(unix)]
    socket: tokio::net::UnixDatagram,
    #[cfg(unix)]
    tmp_path: std::path::PathBuf,
    #[cfg(windows)]
    pipe_name: String,
    #[cfg(windows)]
    pipe: tokio::sync::Mutex<Option<tokio::net::windows::named_pipe::NamedPipeClient>>,
}

impl Transport {
    #[cfg(unix)]
    pub(crate) async fn open() -> Result<Self> {
        use std::sync::atomic::Ordering;

        let counter = super::IPC_CLIENT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let tmp = std::env::temp_dir().join(format!(
            "peko_desktop_ipc_{}_{}.sock",
            std::process::id(),
            counter
        ));
        let _ = tokio::fs::remove_file(&tmp).await;
        let socket = tokio::net::UnixDatagram::bind(&tmp)
            .map_err(|e| IpcError::ConnectionFailed(e.to_string()))?;
        super::bump_recv_buffer(&socket);
        Ok(Self {
            socket,
            tmp_path: tmp,
        })
    }

    #[cfg(windows)]
    pub(crate) async fn open() -> Result<Self> {
        Ok(Self::with_pipe_name(pipe_name()))
    }

    #[cfg(windows)]
    fn with_pipe_name(pipe_name: String) -> Self {
        Self {
            pipe_name,
            pipe: tokio::sync::Mutex::new(None),
        }
    }

    /// Send one request. On Windows this replaces the previous request's
    /// connection, so `recv` reads only this request's responses.
    pub(crate) async fn send(&self, bytes: &[u8]) -> Result<()> {
        #[cfg(unix)]
        {
            self.socket
                .send_to(bytes, super::default_socket_path())
                .await
                .map_err(|e| IpcError::SendFailed(e.to_string()))?;
        }
        #[cfg(windows)]
        {
            use tokio::io::AsyncWriteExt;

            let mut pipe = self.pipe.lock().await;
            *pipe = None;
            let mut client = connect_pipe(&self.pipe_name)
                .await
                .map_err(|e| IpcError::SendFailed(format!("{}: {e}", self.pipe_name)))?;
            client
                .write_all(bytes)
                .await
                .map_err(|e| IpcError::SendFailed(e.to_string()))?;
            *pipe = Some(client);
        }
        Ok(())
    }

    /// Receive the next response packet into `buf`, returning its length.
    pub(crate) async fn recv(&self, buf: &mut [u8]) -> std::io::Result<usize> {
        #[cfg(unix)]
        {
            self.socket.recv_from(buf).await.map(|(len, _)| len)
        }
        #[cfg(windows)]
        {
            let mut pipe = self.pipe.lock().await;
            let client = pipe.as_mut().ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::NotConnected, "no request sent")
            })?;
            match read_packet(client, buf).await? {
                0 => Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "the daemon closed the connection",
                )),
                len => Ok(len),
            }
        }
    }
}

/// Whether `bytes` is one whole JSON value, or something more reading
/// will not mend (not JSON at all), as opposed to JSON cut short.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn is_whole_packet(bytes: &[u8]) -> bool {
    match serde_json::from_slice::<serde::de::IgnoredAny>(bytes) {
        Ok(_) => true,
        Err(e) => !e.is_eof(),
    }
}

/// Read one packet into `buf`, however many pieces it arrives in.
///
/// The pipe is in message mode, but the async reader underneath (mio)
/// reads it with a buffer of its own, 4 KiB at first, so a larger packet
/// comes back from one `read` cut mid-JSON, and the rest on the next.
/// A piece never runs past the end of its message, so reading until the
/// bytes are one whole JSON value gives exactly one packet. Returns `0`
/// when the engine closed the connection before sending anything, and
/// stops at a full `buf`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) async fn read_packet<R: tokio::io::AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut [u8],
) -> std::io::Result<usize> {
    use tokio::io::AsyncReadExt;

    let mut filled = 0;
    loop {
        let n = reader.read(&mut buf[filled..]).await?;
        if n == 0 {
            return Ok(filled);
        }
        filled += n;
        if filled == buf.len() || is_whole_packet(&buf[..filled]) {
            return Ok(filled);
        }
    }
}

#[cfg(unix)]
impl Drop for Transport {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.tmp_path);
    }
}

/// The daemon's named pipe: `PEKO_DAEMON_PIPE`, else `\\.\pipe\peko-{user}`.
/// Mirrors the runtime's `ipc::default_pipe_name` character for character.
#[cfg(windows)]
pub(crate) fn pipe_name() -> String {
    if let Ok(name) = std::env::var("PEKO_DAEMON_PIPE") {
        return name;
    }
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    default_pipe_name_for(&user)
}

#[cfg(windows)]
fn default_pipe_name_for(user: &str) -> String {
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

/// Open a client end of the daemon's pipe in message mode, so each read
/// returns one whole response packet. All instances can be briefly busy
/// while the daemon creates the next one; retry that for up to a second.
#[cfg(windows)]
async fn connect_pipe(
    name: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use std::time::{Duration, Instant};
    use tokio::net::windows::named_pipe::{ClientOptions, PipeMode};

    const ERROR_PIPE_BUSY: i32 = 231;
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        match ClientOptions::new().pipe_mode(PipeMode::Message).open(name) {
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) && Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            result => return result,
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::{PipeMode, ServerOptions};

    #[test]
    fn default_pipe_name_matches_the_runtime() {
        assert_eq!(default_pipe_name_for("Megan"), r"\\.\pipe\peko-Megan");
        assert_eq!(
            default_pipe_name_for(r#"a\b?c"d"#),
            r"\\.\pipe\peko-a_b_c_d"
        );
        assert_eq!(
            default_pipe_name_for(&"x".repeat(100)),
            format!(r"\\.\pipe\peko-{}", "x".repeat(64))
        );
    }

    /// A request goes out on its own connection, and every response the
    /// daemon writes on it comes back as one whole packet per `recv`. A
    /// second request opens a new connection.
    #[tokio::test]
    async fn sends_each_request_on_its_own_connection_and_reads_every_response() {
        let name = format!(r"\\.\pipe\peko-desktop-test-{}", std::process::id());
        let mut opts = ServerOptions::new();
        opts.pipe_mode(PipeMode::Message);
        let mut first = opts.first_pipe_instance(true).create(&name).unwrap();
        let mut second = ServerOptions::new()
            .pipe_mode(PipeMode::Message)
            .create(&name)
            .unwrap();

        let daemon = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            first.connect().await.unwrap();
            let n = first.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"watch");
            first.write_all(b"one").await.unwrap();
            first.write_all(b"two").await.unwrap();

            second.connect().await.unwrap();
            let n = second.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"ping");
            second.write_all(b"pong").await.unwrap();
            drop(second);
        });

        let transport = Transport::with_pipe_name(name);
        let mut buf = [0u8; 64];
        transport.send(b"watch").await.unwrap();
        let n = transport.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"one");
        let n = transport.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"two");

        transport.send(b"ping").await.unwrap();
        let n = transport.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], b"pong");
        daemon.await.unwrap();
        // The daemon closed the connection: an error, not an empty packet.
        assert!(transport.recv(&mut buf).await.is_err());
    }

    /// A reply many times the reader's 4 KiB piece comes back whole, and
    /// the reply after it is not mixed into it.
    #[tokio::test]
    async fn a_reply_over_four_kib_comes_back_whole() {
        let name = format!(r"\\.\pipe\peko-desktop-test-big-{}", std::process::id());
        let mut server = ServerOptions::new()
            .pipe_mode(PipeMode::Message)
            .first_pipe_instance(true)
            .create(&name)
            .unwrap();
        let big = super::packet_tests::big_packet();
        let sent = big.clone();
        let daemon = tokio::spawn(async move {
            let mut buf = [0u8; 64];
            server.connect().await.unwrap();
            let n = server.read(&mut buf).await.unwrap();
            assert_eq!(&buf[..n], b"list");
            server.write_all(&sent).await.unwrap();
            server.write_all(br#"{"type":"pong"}"#).await.unwrap();
            // Hold the connection until the client has read both.
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        });

        let transport = Transport::with_pipe_name(name);
        let mut buf = vec![0u8; 65536];
        transport.send(b"list").await.unwrap();
        let n = transport.recv(&mut buf).await.unwrap();
        assert_eq!(n, big.len(), "the reply came back cut short");
        assert!(buf[..n] == big[..]);
        let n = transport.recv(&mut buf).await.unwrap();
        assert_eq!(&buf[..n], br#"{"type":"pong"}"#);
        daemon.await.unwrap();
    }

    #[tokio::test]
    async fn no_daemon_is_a_send_error() {
        let transport =
            Transport::with_pipe_name(r"\\.\pipe\peko-desktop-test-nobody-home".to_string());
        assert!(matches!(
            transport.send(b"ping").await,
            Err(IpcError::SendFailed(_))
        ));
    }
}

#[cfg(test)]
mod packet_tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn json_cut_short_is_not_a_whole_packet() {
        assert!(is_whole_packet(br#"{"type":"pong","request_id":1}"#));
        assert!(!is_whole_packet(
            br#"{"type":"provider_list_result","providers":[{"id":"ope"#
        ));
        assert!(!is_whole_packet(b""));
        // Not JSON: more reading would not help, so it is handed back.
        assert!(is_whole_packet(b"pong"));
    }

    /// The provider list is about 7 KB: on Windows it came back cut at
    /// 4 KiB, failed to parse, and the form showed no providers.
    #[tokio::test]
    async fn a_packet_that_arrives_in_pieces_is_read_whole() {
        let packet = big_packet();
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        let sent = packet.clone();
        let writer = tokio::spawn(async move {
            tx.write_all(&sent).await.unwrap();
            // The connection stays open, as the engine's does.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        });
        let mut buf = vec![0u8; 65536];
        let len = read_packet(&mut rx, &mut buf).await.unwrap();
        assert_eq!(&buf[..len], packet.as_slice());
        writer.await.unwrap();
    }

    /// About 40 KB: well past two of mio's 4 KiB pieces. mio 1.2.1 lost
    /// whatever followed the first piece when more than 4 KiB of the
    /// message was already waiting (a read that finished at once with
    /// `ERROR_MORE_DATA` came back empty, read as the pipe closing), so a
    /// conversation over about 8 KB never loaded on Windows.
    pub(super) fn big_packet() -> Vec<u8> {
        let providers: Vec<serde_json::Value> = (0..240)
            .map(|i| {
                serde_json::json!({
                    "id": format!("provider-{i}"),
                    "name": format!("Provider {i}"),
                    "base_url": format!("https://api.provider-{i}.example/v1"),
                    "api_format": "openai_completions",
                    "auth": ["key"],
                    "source": "bundled",
                })
            })
            .collect();
        let packet = serde_json::json!({
            "type": "provider_list_result", "request_id": 1, "providers": providers,
        })
        .to_string()
        .into_bytes();
        assert!(packet.len() > 8 * 4096, "{}", packet.len());
        packet
    }
}
