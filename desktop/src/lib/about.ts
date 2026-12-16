/**
 * What a message in a peko's own chat is about (runtime ADR-155 D3,
 * §2b): the conversation its owner had open, and one message there when
 * it pointed at one. The owner's message records it, and the peko's
 * reply carries the same, so the app can say what an exchange was about.
 *
 * This is the one place that reads it off a row of the peko's chat or a
 * `posted` event: the engine's field is `about`, holding `channel_id`
 * and an optional `msg_id`.
 */

export interface AboutRef {
  channelId: string;
  /** One message in that conversation, when it was about one. */
  msgId?: string;
}

/** The `about` a row or a post carries, or `null` with none. */
export function aboutOf(row: unknown): AboutRef | null {
  const about = (row as { about?: unknown } | null)?.about as
    | { channel_id?: unknown; channelId?: unknown; msg_id?: unknown; msgId?: unknown }
    | null
    | undefined;
  if (!about || typeof about !== "object") return null;
  const channelId = about.channel_id ?? about.channelId;
  if (typeof channelId !== "string" || !channelId) return null;
  const msgId = about.msg_id ?? about.msgId;
  return typeof msgId === "string" && msgId ? { channelId, msgId } : { channelId };
}
