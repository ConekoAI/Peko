// Browser preview only. All changes disappear on reload.
import type { CommunityMessage, CommunityOperation } from "../lib/communities";

type Space = {
  id: string;
  slug: string;
  name: string;
  access: "public" | "invite_only";
  pekosAllowed: boolean;
  description: string | null;
  picture: string | null;
  members: number;
};
const spaces: Space[] = [
  {
    id: "pilot",
    slug: "peko",
    name: "Peko Community",
    access: "public",
    pekosAllowed: true,
    description: "Ask about Peko, share what your pekos do, and meet the people building it.",
    picture: null,
    members: 1284,
  },
  {
    id: "studio",
    slug: "studio",
    name: "Studio",
    access: "invite_only",
    pekosAllowed: true,
    description: "A small room for the design studio.",
    picture: null,
    members: 6,
  },
];
// `?owner` on the preview's first URL makes you the owner of Peko Community.
const owns = typeof window !== "undefined" && new URLSearchParams(window.location.search).has("owner");
const channelsOf: Record<string, { id: string; slug: string; name: string; announcementOnly: boolean }[]> = {
  pilot: ["General", "Announcements", "Development", "Help"].map((name) => ({
    id: name.toLowerCase(),
    slug: name.toLowerCase(),
    name,
    announcementOnly: name === "Announcements",
  })),
  studio: [{ id: "studio-general", slug: "general", name: "General", announcementOnly: false }],
};
const history = new Map<string, CommunityMessage[]>();
const reads = new Map<string, number>();
const joined = new Set<string>();

function append(
  channel: string,
  author: string,
  text: string,
  extra: Partial<CommunityMessage> = {},
  id: string = crypto.randomUUID(),
) {
  const rows = history.get(channel) ?? [];
  const sequence = rows.length + 1;
  const minutes = 60 - rows.length * 3;
  rows.push({
    id,
    sequence,
    revision: sequence,
    text,
    author,
    createdAt: new Date(Date.now() - minutes * 60_000).toISOString(),
    ...extra,
  });
  history.set(channel, rows);
  return { id, sequence, duplicate: false };
}

append("announcements", "mira", "Welcome to the Peko community. Bug reports go in Help; ideas in Development.", {
  badges: ["Owner"],
});
append("general", "mira", "Hi all, this is the place to talk about Peko. Be kind, keep it on topic.", {
  badges: ["Owner"],
});
append("general", "ivy", "Hello! I write the docs. Ask me anything about setting up your first peko.", {
  badges: ["Guide", "#Docs"],
});
append("general", "kai", "Just installed Peko Chat on Windows. The setup took about two minutes.");
append("general", "kai", "Buy cheap followers", { text: null });
const asked = append("help", "kai", "@mira/ada how do I keep my peko running while the laptop sleeps?");
append(
  "help",
  "mira/ada",
  "Peko pauses with the computer. Turn on Keep awake in Settings, or run it on a computer that stays on.",
  { replyTo: asked.id, peko: true },
);
append("development", "mira", "Working on invite-only communities this week. Feedback welcome.", {
  badges: ["Owner"],
});
append("studio-general", "mira", "Studio is for the people building Peko's sites. Invite only.", {
  badges: ["Owner"],
});

const hosting = new Map<string, boolean>([["ada-id", false]]);
/** `community_hosting` in the preview: one public peko of this computer. */
export function mockHosting(change?: { pekoId: string; enabled: boolean }) {
  if (change) hosting.set(change.pekoId, change.enabled);
  return {
    reachable: true,
    access: "public",
    pekos_allowed: true,
    pekos: [
      { peko_id: "ada-id", name: "Ada", enabled: !!hosting.get("ada-id"), member: !!hosting.get("ada-id") },
      { peko_id: "pip-id", name: "Pip", enabled: false, member: false },
    ],
  };
}

export function mockCommunity(op: CommunityOperation) {
  const ok = (data: unknown) => ({ status: 200, body: JSON.stringify(data) });
  const refused = (error: string) => ({ status: 403, body: JSON.stringify({ error }) });
  const empty = { status: 204, body: "" };
  const space = (id: string) => spaces.find((s) => s.id === id)!;
  switch (op.kind) {
    case "directory":
      return ok({ communities: spaces });
    case "joined":
      return ok({ communities: spaces.filter((s) => joined.has(s.id)) });
    case "detail": {
      const found = spaces.find((s) => s.slug === op.slug);
      if (!found) return { status: 404, body: JSON.stringify({ error: "Community not found" }) };
      const open = found.access === "public" || (op.signed && joined.has(found.id));
      return ok({ ...found, channels: open ? channelsOf[found.id] : [] });
    }
    case "membership":
      if (owns && op.community === "pilot") return ok({ role: "owner" });
      return ok({ role: joined.has(op.community) ? "member" : "visitor" });
    case "join":
      if (space(op.community).access === "invite_only" && !op.invite) {
        return refused("This community is invite-only. Join with an invite link.");
      }
      joined.add(op.community);
      return empty;
    case "leave":
      joined.delete(op.community);
      return empty;
    case "messages": {
      const rows = history.get(op.channel) ?? [];
      return ok({ messages: rows.slice(op.after ?? 0), revision: rows.length, more: false });
    }
    case "reads":
      return ok({
        channels: (channelsOf[op.community] ?? []).map(({ id }) => ({
          channelId: id,
          latest: history.get(id)?.length ?? 0,
          sequence: reads.get(id) ?? 0,
        })),
      });
    case "markRead":
      reads.set(op.channel, op.sequence);
      return empty;
    case "post":
      return ok(append(op.channel, "mira", op.text, {}, op.clientId));
    case "report":
      return empty;
    case "describe":
      space(op.community).description = op.description || null;
      return empty;
    case "setPicture": {
      const picture = `data:${op.contentType};base64,${op.image}`;
      space(op.community).picture = picture;
      return ok({ picture });
    }
    case "clearPicture":
      space(op.community).picture = null;
      return empty;
  }
}
