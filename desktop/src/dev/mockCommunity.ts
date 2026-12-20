// Browser preview only. All changes disappear on reload.
import type { CommunityMessage, CommunityOperation } from "../lib/communities";

const space = { id: "pilot", slug: "peko", name: "Peko Community" };
const channels = ["General", "Development", "Announcements", "Help"].map((name) => ({
  id: name.toLowerCase(),
  slug: name.toLowerCase(),
  name,
  announcementOnly: name === "Announcements",
}));
const history = new Map<string, CommunityMessage[]>();
const reads = new Map<string, number>();
let joined = false;

function append(channel: string, author: string, text: string, id: string = crypto.randomUUID()) {
  const rows = history.get(channel) ?? [];
  const sequence = rows.length + 1;
  rows.push({ id, sequence, revision: sequence, text, author, createdAt: new Date().toISOString() });
  history.set(channel, rows);
  return { id, sequence, duplicate: false };
}

append("general", "rin", "Welcome! What are you building with Peko?");
append("development", "kai", "What should we test in the next release?");
append("announcements", "rin", "The community pilot is open.");

export function mockCommunity(op: CommunityOperation) {
  const ok = (data: unknown) => ({ status: 200, body: JSON.stringify(data) });
  const empty = { status: 204, body: "" };
  switch (op.kind) {
    case "directory":
    case "joined":
      return ok({ communities: op.kind === "directory" || joined ? [space] : [] });
    case "detail":
      return ok({ ...space, channels });
    case "membership":
      return ok({ role: joined ? "member" : "visitor" });
    case "join":
    case "leave":
      joined = op.kind === "join";
      return empty;
    case "messages": {
      const rows = history.get(op.channel) ?? [];
      return ok({ messages: rows.slice(op.after ?? 0), revision: rows.length, more: false });
    }
    case "reads":
      return ok({
        channels: channels.map(({ id }) => ({
          channelId: id,
          latest: history.get(id)?.length ?? 0,
          sequence: reads.get(id) ?? 0,
        })),
      });
    case "markRead":
      reads.set(op.channel, op.sequence);
      return empty;
    case "post":
      return ok(append(op.channel, "mira", op.text, op.clientId));
    case "report":
      return empty;
  }
}
