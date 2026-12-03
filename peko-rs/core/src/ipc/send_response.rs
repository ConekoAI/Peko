//! Free helper for emitting a `ResponsePacket` over any `ResponseSink`.
//!
//! Extracted from `IpcServer::send_sink` so the per-domain request handlers
//! in `crate::ipc::handlers` can emit responses without depending on the
//! server impl. The legacy monolithic match in `ipc::server` also uses
//! this helper.

use crate::ipc::packet::ResponsePacket;
use crate::ipc::response_sink::ResponseSink;
use tracing::trace;

/// Serialize `packet` and deliver it via `sink`.
pub(crate) async fn send_response(
    sink: &dyn ResponseSink,
    packet: ResponsePacket,
) -> anyhow::Result<()> {
    let bytes = match packet.to_bytes_within(sink.max_packet()) {
        Ok(bytes) => bytes,
        Err(e) => {
            // A client that is sent nothing waits for ever. Tell it why
            // instead; the handler that built the answer still gets the
            // error, so it is logged.
            let told = ResponsePacket::Error {
                request_id: packet.request_id(),
                message: format!(
                    "[too_large] the answer does not fit in one packet ({e}). Ask for less at a \
                     time (a smaller limit or page)."
                ),
            };
            if let Ok(bytes) = told.to_bytes_within(sink.max_packet()) {
                let _ = sink.send_bytes(&bytes).await;
            }
            return Err(e);
        }
    };
    trace!("Sending response: {:?} ({} bytes)", packet, bytes.len());
    sink.send_bytes(&bytes).await?;
    Ok(())
}

/// The bytes a list answer may spend on its items when it goes to
/// `sink`: the packet, less room for the rest of the answer.
pub(crate) fn items_budget(sink: &dyn ResponseSink) -> usize {
    sink.max_packet().saturating_sub(ENVELOPE_BYTES)
}

/// Room kept for an answer's own fields beside its items.
const ENVELOPE_BYTES: usize = 4 * 1024;

/// How many of `sizes` (each item's serialized length), counted from the
/// end, fit in `budget` once separators are added. At least one, so a
/// page always moves: the caller cuts an item that is too large alone.
pub(crate) fn newest_that_fit(sizes: &[usize], budget: usize) -> usize {
    let mut used = 0usize;
    let mut kept = 0usize;
    for size in sizes.iter().rev() {
        used = used.saturating_add(size + 1);
        if used > budget && kept > 0 {
            break;
        }
        kept += 1;
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_that_fit_counts_from_the_end_and_keeps_one() {
        assert_eq!(newest_that_fit(&[10, 10, 10], 100), 3);
        assert_eq!(newest_that_fit(&[10, 10, 10], 25), 2);
        assert_eq!(newest_that_fit(&[10, 10, 500], 25), 1);
        assert_eq!(newest_that_fit(&[], 25), 0);
    }
}
