export interface Community {
  id: string;
  slug: string;
  name: string;
}

export interface CommunityChannel extends Community {
  announcementOnly: boolean;
}

export interface CommunityDetail extends Community {
  channels: CommunityChannel[];
}

export type Standing = "admin" | "moderator" | "owner" | "member" | "visitor" | "timedOut" | "banned";

export interface CommunityMessage {
  id: string;
  sequence: number;
  revision: number;
  text: string | null;
  author: string;
  badges?: string[];
  createdAt: string;
}

export interface FeedPage {
  messages: CommunityMessage[];
  revision: number;
  more: boolean;
}

type Target = { community: string; channel: string };
export type CommunityOperation =
  | { kind: "directory" | "joined" }
  | { kind: "detail"; slug: string }
  | { kind: "membership" | "join" | "leave" | "reads"; community: string }
  | ({ kind: "markRead"; sequence: number } & Target)
  | ({ kind: "messages"; before?: number; after?: number } & Target)
  | ({ kind: "post"; text: string; clientId: string } & Target)
  | ({ kind: "report"; message: string; reason: string } & Target);

export interface CommunityResults {
  directory: { communities: Community[] };
  joined: { communities: Community[] };
  detail: CommunityDetail;
  membership: { role: Standing };
  join: void;
  leave: void;
  reads: { channels: { channelId: string; latest: number; sequence: number }[] };
  markRead: void;
  messages: FeedPage;
  post: { id: string; sequence: number; duplicate: boolean };
  report: void;
}

// A hide can arrive before a slower history request. Merge by revision,
// but display in the original posting order even after moderation.
export function mergeMessages(current: CommunityMessage[], incoming: CommunityMessage[]) {
  if (!incoming.length) return current;
  const rows = new Map(current.map((row) => [row.id, row]));
  for (const row of incoming) {
    if ((rows.get(row.id)?.revision ?? -1) < row.revision) rows.set(row.id, row);
  }
  return [...rows.values()].sort((a, b) => a.sequence - b.sequence);
}
