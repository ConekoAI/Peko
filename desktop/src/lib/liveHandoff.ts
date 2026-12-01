import type { ChatLogMessage } from "../types";

/**
 * What the chat shows live while you talk to a peko: your messages and
 * its streamed replies, before the conversation's record has them.
 */
export interface LiveExchange {
  /** Your messages shown live (sent, and sent while it was busy). */
  sent: number;
  /** Replies shown live that have text. */
  replies: number;
}

/**
 * Whether the thread page `messages` holds the live exchange, so the
 * live copies can go (issue #778). The rows that count are those that
 * weren't in the thread when the exchange began (`before`, the ids then
 * shown): as many of yours as were sent, and as many replies as were
 * shown. A read that came back stale, from before the exchange was
 * written, holds none of them. Rows with no text and no files are not
 * shown, so they don't count.
 */
export function holdsExchange(
  messages: ChatLogMessage[] | undefined,
  before: ReadonlySet<string>,
  live: LiveExchange,
): boolean {
  let sent = 0;
  let replies = 0;
  for (const m of messages ?? []) {
    if (before.has(m.id)) continue;
    if (!m.text && (m.attachments?.length ?? 0) === 0) continue;
    if (m.sender.startsWith("user:")) sent += 1;
    else replies += 1;
  }
  return sent >= live.sent && replies >= live.replies;
}

/** Your messages the page holds that weren't in the thread before. */
export function newSent(messages: ChatLogMessage[] | undefined, before: ReadonlySet<string>): number {
  return (messages ?? []).filter((m) => !before.has(m.id) && m.sender.startsWith("user:")).length;
}
