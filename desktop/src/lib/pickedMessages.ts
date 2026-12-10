// Messages picked in a chat, to export as a file or forward to another
// chat (issue #817). Everything here is plain data: what was picked, in
// the order the chat shows it, with who sent each message, when, its
// whole text and its files.

import type { ChatLogAttachment } from "../types";

/** One picked message. */
export interface PickedMessage {
  /** Its id in the chat it was picked from. */
  id: string;
  /** Who sent it, as the engine names them (`user:…`, `principal:…`). */
  sender: string;
  /** The sender's name as the chat shows it. */
  name: string;
  /**
   * The sender's handle, without the `@`: a person's PekoHub handle
   * (runtime ADR-124), a peko's `owner/name` (see `pekoHandle`). `null`
   * when the sender has none or it isn't known here.
   */
  handle: string | null;
  /** When it was sent, as the chat recorded it (RFC 3339). */
  timestamp: string;
  text: string;
  attachments: ChatLogAttachment[];
}

/** The most files one message carries (the engine's limit, ADR-088). */
export const MAX_FILES_PER_MESSAGE = 8;

/**
 * The picked ones among `all`, in `all`'s order: a selection made out of
 * order, or across pages loaded at different times, still reads top to
 * bottom as the chat does.
 */
export function inChatOrder<T extends { id: string }>(all: T[], picked: ReadonlySet<string>): T[] {
  const seen = new Set<string>();
  return all.filter((m) => {
    if (!picked.has(m.id) || seen.has(m.id)) return false;
    seen.add(m.id);
    return true;
  });
}

/**
 * A peko's handle. Handles are PekoHub account names, so a peko has none
 * of its own: it is told from every other peko by its owner's handle and
 * its name, `owner/name`, which is also its address on PekoHub (runtime
 * ADR-098). `null` when the owner has no handle here (not signed in).
 */
export function pekoHandle(owner: string | null | undefined, name: string): string | null {
  return owner && name ? `${owner}/${name}` : null;
}

/** "Rin (@rin)", or the name alone for a sender without a handle. */
export function senderLabel(m: Pick<PickedMessage, "name" | "handle">): string {
  return m.handle ? `${m.name} (@${m.handle})` : m.name;
}

function two(n: number): string {
  return String(n).padStart(2, "0");
}

/**
 * The time a message was sent, to the second, in this computer's time
 * with its distance from UTC: "2026-12-04 10:32:05 UTC+08:00". The same
 * in every language, so a forwarded or exported time is never read in
 * the wrong order. `offsetMinutes` is for tests.
 */
export function sentAt(timestamp: string, offsetMinutes?: number): string {
  const ms = /^\d{13,}$/.test(timestamp) ? Number(timestamp) : Date.parse(timestamp);
  if (Number.isNaN(ms)) return timestamp;
  const offset = offsetMinutes ?? -new Date(ms).getTimezoneOffset();
  const d = new Date(ms + offset * 60_000);
  const sign = offset < 0 ? "-" : "+";
  const abs = Math.abs(offset);
  return (
    `${d.getUTCFullYear()}-${two(d.getUTCMonth() + 1)}-${two(d.getUTCDate())} ` +
    `${two(d.getUTCHours())}:${two(d.getUTCMinutes())}:${two(d.getUTCSeconds())} ` +
    `UTC${sign}${two(Math.floor(abs / 60))}:${two(abs % 60)}`
  );
}

/** A file that is on this computer: one that can be copied or sent on. */
export function isHere(a: ChatLogAttachment): boolean {
  return !!a.path;
}

/** How many of the picked messages' files are not on this computer. */
export function missingFiles(messages: PickedMessage[]): number {
  return messages.reduce((n, m) => n + m.attachments.filter((a) => !isHere(a)).length, 0);
}

// ── Export ──────────────────────────────────────────────────────────

/** A file to copy into the export, under the name it gets there. */
export interface ExportFile {
  name: string;
  path: string;
}

/**
 * What an export holds. With no `files` it is saved as `data` alone, one
 * JSON file; with files, as a zip of all three.
 */
export interface MessageExport {
  /** The transcript, as Markdown (`messages.md`). */
  transcript: string;
  /** The messages as JSON (the file itself, or `messages.json`). */
  data: string;
  /** The attached files (`files/<name>`). */
  files: ExportFile[];
}

/** The words the transcript uses, in the person's language. */
export interface ExportWords {
  /** The transcript's heading, naming the chat. */
  title: string;
  /** Before a message's files. */
  files: string;
  /** After a file that is not on this computer. */
  notHere: string;
}

/** `name`, changed until `taken` does not hold it ("a.png" → "a (2).png"). */
function freeName(name: string, taken: Set<string>): string {
  const clean = name.replace(/[\\/:*?"<>|\u0000-\u001f]/g, "_").trim() || "file";
  const dot = clean.lastIndexOf(".");
  const stem = dot > 0 ? clean.slice(0, dot) : clean;
  const ext = dot > 0 ? clean.slice(dot) : "";
  let candidate = clean;
  for (let n = 2; taken.has(candidate.toLowerCase()); n++) candidate = `${stem} (${n})${ext}`;
  taken.add(candidate.toLowerCase());
  return candidate;
}

/**
 * The export of `messages`, in the order given. Each message keeps its
 * sender, time, whole text and files; two files with one name both get
 * in, the later one renamed. A file that is not on this computer is
 * listed and marked, since there is nothing to copy.
 */
export function buildExport(messages: PickedMessage[], chat: string, words: ExportWords): MessageExport {
  const taken = new Set<string>();
  const files: ExportFile[] = [];
  const lines: string[] = [`# ${words.title}`, ""];
  const records = messages.map((m) => {
    lines.push(`## ${senderLabel(m)} · ${sentAt(m.timestamp)}`, "");
    if (m.text) lines.push(m.text, "");
    const attached = m.attachments.map((a) => {
      const file = isHere(a) ? `files/${freeName(a.name, taken)}` : null;
      if (file) files.push({ name: file.slice("files/".length), path: a.path });
      return { name: a.name, file, mime: a.mime, size: a.size };
    });
    if (attached.length > 0) {
      lines.push(`${words.files}`, "");
      for (const a of attached) {
        lines.push(a.file ? `- [${a.name}](<${a.file}>)` : `- ${a.name} (${words.notHere})`);
      }
      lines.push("");
    }
    return {
      id: m.id,
      sender: m.sender,
      name: m.name,
      handle: m.handle,
      timestamp: m.timestamp,
      text: m.text,
      attachments: attached,
    };
  });
  return {
    transcript: lines.join("\n"),
    data: JSON.stringify({ version: 1, chat, messages: records }, null, 2),
    files,
  };
}

/**
 * A file name for the export: the chat's name and today's date. Messages
 * with no files are saved as the JSON alone; files make it a zip.
 */
export function exportFileName(chat: string, hasFiles: boolean, now = new Date()): string {
  const safe = chat.replace(/[^\p{L}\p{N}_-]+/gu, "-").replace(/^-+|-+$/g, "") || "chat";
  const day = `${now.getFullYear()}-${two(now.getMonth() + 1)}-${two(now.getDate())}`;
  return `${safe}-${day}.${hasFiles ? "zip" : "json"}`;
}

// ── Forward ─────────────────────────────────────────────────────────

/** One message to send to the destination chat. */
export interface ForwardPart {
  text: string;
  /** Paths of the files it carries, at most `MAX_FILES_PER_MESSAGE`. */
  attachments: string[];
}

/** The words a forwarded message uses, in the person's language. */
export interface ForwardWords {
  /** The first line, naming the chat the messages come from. */
  header: string;
  /** The first line of a later part: `(part, of)`. */
  continued: (part: number, of: number) => string;
  /** Before the names of a message's files. */
  files: string;
  /** After a file that is not on this computer. */
  notHere: string;
}

/**
 * What to send to forward `messages`, in the order given: one message
 * when their files fit in one, else as few as hold them all, never
 * splitting a picked message from its own files. Each picked message is
 * quoted whole under a line naming its sender and time, with its files
 * named beneath; an attachment-only one is that line and its files.
 */
export function forwardParts(messages: PickedMessage[], words: ForwardWords): ForwardPart[] {
  const groups: PickedMessage[][] = [];
  let count = 0;
  for (const m of messages) {
    const here = m.attachments.filter(isHere).length;
    const last = groups[groups.length - 1];
    if (!last || count + here > MAX_FILES_PER_MESSAGE) {
      groups.push([m]);
      count = here;
    } else {
      last.push(m);
      count += here;
    }
  }
  return groups.map((group, i) => {
    const lines = [i === 0 ? words.header : words.continued(i + 1, groups.length), ""];
    for (const m of group) {
      lines.push(`[${senderLabel(m)} · ${sentAt(m.timestamp)}]`);
      if (m.text) lines.push(m.text);
      if (m.attachments.length > 0) {
        const names = m.attachments.map((a) => (isHere(a) ? a.name : `${a.name} (${words.notHere})`));
        lines.push(`${words.files} ${names.join(", ")}`);
      }
      lines.push("");
    }
    return {
      text: lines.join("\n").trimEnd(),
      attachments: group.flatMap((m) => m.attachments.filter(isHere).map((a) => a.path)),
    };
  });
}

// ── Where a forward goes ────────────────────────────────────────────

/**
 * A conversation to forward to: a peko's chat, or a channel (a group, or
 * a DM with a person).
 */
export type ForwardDestination =
  | { kind: "peko"; peko: string; runtimeId: string; label: string }
  | {
      kind: "channel";
      channelId: string;
      runtimeId: string;
      label: string;
      /** A DM with a person: it opens with the chats, not as a group. */
      person?: boolean;
    };

/** Tells one conversation from every other, as a source or a destination. */
export function conversationKey(
  c: { kind: "peko"; peko: string; runtimeId: string } | { kind: "channel"; channelId: string },
): string {
  return c.kind === "peko" ? `peko:${c.runtimeId}/${c.peko}` : `channel:${c.channelId}`;
}

// ── Handing a forward to the chat it goes to ────────────────────────

/** A forward on its way to a peko's chat, which sends it on arrival. */
export interface PendingForward {
  peko: string;
  runtimeId: string;
  parts: ForwardPart[];
}

let pending: PendingForward | null = null;

/**
 * Leave `forward` for its chat to send. The chat sends it as it opens,
 * so the messages, and the peko's answer, appear there like any other.
 */
export function handForward(forward: PendingForward): void {
  pending = forward;
}

/** The forward waiting for this chat, once: taking it removes it. */
export function takeForward(peko: string, runtimeId: string): ForwardPart[] | null {
  if (!pending || pending.peko !== peko || pending.runtimeId !== runtimeId) return null;
  const { parts } = pending;
  pending = null;
  return parts;
}
