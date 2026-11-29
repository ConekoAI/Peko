//! Reading one whole packet from a Windows named pipe.
//!
//! The pipe is in message mode, but the async reader underneath (mio)
//! reads it with a buffer of its own, 4 KiB at first: a packet larger
//! than that comes back from `read` in pieces, the first of them cut
//! mid-JSON. One `read` is therefore not one packet. A piece never runs
//! past the end of its message, so reading until the bytes are one whole
//! JSON value gives exactly one packet.
//!
//! Kept free of anything Windows-only so it is tested on every platform.

use tokio::io::{AsyncRead, AsyncReadExt};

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
/// Returns its length; `0` when the other end closed before sending
/// anything. Stops at a full `buf` (the caller's parse then fails, as it
/// would for any packet over the limit).
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) async fn read_packet<R: AsyncRead + Unpin>(
    reader: &mut R,
    buf: &mut [u8],
) -> std::io::Result<usize> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[test]
    fn json_cut_short_is_not_a_whole_packet() {
        assert!(is_whole_packet(br#"{"type":"pong","request_id":1}"#));
        assert!(!is_whole_packet(
            br#"{"type":"provider_list_result","providers":[{"id":"ope"#
        ));
        assert!(!is_whole_packet(br#"{"a":"#));
        assert!(!is_whole_packet(b""));
        // Not JSON: more reading would not help, so it is handed back.
        assert!(is_whole_packet(b"pong"));
    }

    #[tokio::test]
    async fn a_packet_that_arrives_in_pieces_is_read_whole() {
        let packet = serde_json::json!({
            "type": "provider_list_result",
            "request_id": 1,
            "providers": (0..40).map(|i| serde_json::json!({
                "id": format!("provider-{i}"),
                "name": format!("Provider {i}"),
                "base_url": format!("https://api.provider-{i}.example/v1"),
                "api_format": "openai_completions",
                "auth": ["key"],
                "source": "bundled",
            })).collect::<Vec<_>>(),
        })
        .to_string()
        .into_bytes();
        assert!(packet.len() > 4096, "{}", packet.len());

        // A reader that hands out at most 4 KiB at a time, as mio does.
        let (mut tx, mut rx) = tokio::io::duplex(4096);
        let sent = packet.clone();
        let writer = tokio::spawn(async move {
            tx.write_all(&sent).await.unwrap();
            // The connection stays open: a pipe client waits for more.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        });
        let mut buf = vec![0u8; 65536];
        let len = read_packet(&mut rx, &mut buf).await.unwrap();
        assert_eq!(&buf[..len], packet.as_slice());
        writer.await.unwrap();
    }

    #[tokio::test]
    async fn a_closed_pipe_reads_as_nothing_and_a_full_buffer_stops() {
        let (tx, mut rx) = tokio::io::duplex(64);
        drop(tx);
        let mut buf = [0u8; 16];
        assert_eq!(read_packet(&mut rx, &mut buf).await.unwrap(), 0);

        let (mut tx, mut rx) = tokio::io::duplex(64);
        tx.write_all(br#"{"a":"0123456789012345678901234567890"#)
            .await
            .unwrap();
        let mut small = [0u8; 8];
        assert_eq!(read_packet(&mut rx, &mut small).await.unwrap(), 8);
    }
}
