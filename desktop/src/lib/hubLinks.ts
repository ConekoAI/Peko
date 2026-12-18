/**
 * Links to PekoHub in a message, and what each one names (pekohub
 * ADR-015, ADR-016): a post, a seed, a peko or a person. The chat draws
 * a small card under the message for each, so what a peko brought back
 * from the Hub reads as options, not as addresses.
 *
 * Only links to the PekoHub this app is set to, and to pekohub.ai, are
 * read. Everything is public page data, asked for without a token
 * through the backend (`hub_look`, `hub_person`): the webview reaches no
 * outside host.
 */

import { invoke } from "@tauri-apps/api/core";

import { hubApiBase, hubPerson, hubWebOrigin, type HubPersonFace } from "./api";
import type { HubPost } from "./hubPosts";
import type { Money, PekoHit } from "./hubSearch";

/** The most cards one message draws. */
export const MAX_LINK_CARDS = 3;

export type HubLink =
  | { kind: "post"; id: string }
  | { kind: "seed"; owner: string; name: string }
  | { kind: "peko"; owner: string; name: string }
  | { kind: "person"; handle: string };

/** A link, the hub it is on (as an API base) and the address as written. */
export interface FoundLink {
  link: HubLink;
  hub: string;
  url: string;
}

/** First path segments that are the website's own pages, not a person. */
const SITE_PAGES = new Set([
  "about", "admin", "api", "console", "dashboard", "discover", "docs", "faq", "g", "groups", "help", "join",
  "login", "logout", "oauth", "people", "posts", "privacy", "search", "seeds", "settings", "signin", "signup",
  "terms", "v1",
]);

const SEGMENT = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const POST_ID = /^[A-Za-z0-9_-]{1,64}$/;

/** What a path on the hub's website names, or `null` for any other page. */
export function hubLinkOf(pathname: string): HubLink | null {
  const parts = pathname.split("/").filter(Boolean).map((part) => {
    try {
      return decodeURIComponent(part);
    } catch {
      return part;
    }
  });
  if (parts.length === 2 && parts[0] === "posts") {
    return POST_ID.test(parts[1]) ? { kind: "post", id: parts[1] } : null;
  }
  const owner = parts[0]?.replace(/^@/, "") ?? "";
  if (!SEGMENT.test(owner) || SITE_PAGES.has(owner.toLowerCase())) return null;
  if (parts.length === 1) return { kind: "person", handle: owner };
  if (parts.length === 3 && parts[1] === "seeds" && SEGMENT.test(parts[2])) {
    return { kind: "seed", owner, name: parts[2] };
  }
  if (parts.length === 2 && SEGMENT.test(parts[1]) && !SITE_PAGES.has(parts[1].toLowerCase())) {
    return { kind: "peko", owner, name: parts[1] };
  }
  return null;
}

const keyOf = (found: FoundLink) => `${found.hub}|${JSON.stringify(found.link)}`;

/**
 * The PekoHub links in `text`, in the order written, each once, at most
 * `MAX_LINK_CARDS`. `hubUrl` is the hub the app is set to.
 */
export function hubLinksIn(text: string | null | undefined, hubUrl: string): FoundLink[] {
  if (!text || !text.includes("://")) return [];
  // Website origin → the API to ask about what is on it.
  const hubs = new Map<string, string>([
    [hubWebOrigin(hubUrl), hubApiBase(hubUrl)],
    ["https://pekohub.ai", hubApiBase("https://pekohub.ai")],
    ["https://www.pekohub.ai", hubApiBase("https://pekohub.ai")],
  ]);
  const found: FoundLink[] = [];
  const seen = new Set<string>();
  for (const match of text.matchAll(/https?:\/\/[^\s<>()[\]"'`]+/g)) {
    const raw = match[0].replace(/[.,;:!?*_]+$/, "");
    let url: URL;
    try {
      url = new URL(raw);
    } catch {
      continue;
    }
    const hub = hubs.get(url.origin);
    if (!hub) continue;
    const link = hubLinkOf(url.pathname);
    if (!link) continue;
    const one = { link, hub, url: raw };
    if (seen.has(keyOf(one))) continue;
    seen.add(keyOf(one));
    found.push(one);
    if (found.length === MAX_LINK_CARDS) break;
  }
  return found;
}

/** A seed as its page describes it. */
export interface SeedInfo {
  owner: string;
  name: string;
  displayName: string | null;
  /** Who publishes it, as they are called. */
  publisher: string;
  description: string | null;
  price: Money | null;
  /** How many times it was downloaded; `null` when the hub does not say. */
  downloads: number | null;
}

/** A public peko as its page describes it; `about` when it answers for a business. */
export type PekoInfo = PekoHit & { ownerHandle: string; pekoName: string };

/** What a link's card shows; `null` when the hub has nothing for it. */
export type LinkInfo =
  | { kind: "post"; post: HubPost }
  | { kind: "seed"; seed: SeedInfo }
  | { kind: "peko"; peko: PekoInfo }
  | { kind: "person"; person: HubPersonFace };

interface HubAnswer {
  status: number;
  body: string;
}

async function look(hub: string, what: Record<string, string>): Promise<Record<string, any> | null> {
  const answer = await invoke<HubAnswer>("hub_look", { baseUrl: hub, look: what });
  if (answer.status < 200 || answer.status >= 300) return null;
  try {
    const body = JSON.parse(answer.body);
    return body && typeof body === "object" ? body : null;
  } catch {
    return null;
  }
}

const text = (value: unknown): string | null => (typeof value === "string" && value.trim() ? value : null);

/** A public peko's page data (`GET /v1/public/pekos/:owner/:name`), or `null`. */
export async function hubPeko(hub: string, owner: string, name: string): Promise<Record<string, any> | null> {
  const body = await look(hub, { kind: "peko", owner, name });
  const peko = body?.liveInstance;
  return peko && typeof peko === "object" ? peko : null;
}

/**
 * What `found` names, read from its hub. Resolves to `null` when the hub
 * has nothing there (or answers oddly); rejects when it can't be reached.
 */
export async function hubLinkInfo({ link, hub }: FoundLink): Promise<LinkInfo | null> {
  switch (link.kind) {
    case "post": {
      const body = await look(hub, { kind: "post", id: link.id });
      const post = (body?.post ?? body) as Partial<HubPost> | null;
      if (!post || typeof post.id !== "string" || typeof post.title !== "string" || typeof post.kind !== "string") {
        return null;
      }
      return { kind: "post", post: post as HubPost };
    }
    case "seed": {
      const body = await look(hub, { kind: "seed", owner: link.owner, name: link.name });
      if (!body || typeof body.name !== "string") return null;
      const price = body.price && typeof body.price.amount === "number" ? (body.price as Money) : null;
      const pulls = typeof body.pullCount === "number" ? body.pullCount : body.pullCount?.allTime;
      return {
        kind: "seed",
        seed: {
          owner: link.owner,
          name: body.name,
          displayName: text(body.displayName),
          publisher: text(body.owner?.displayName) ?? `@${text(body.owner?.handle) ?? link.owner}`,
          description: text(body.description),
          price,
          downloads: typeof pulls === "number" ? pulls : null,
        },
      };
    }
    case "peko": {
      const peko = await hubPeko(hub, link.owner, link.name);
      if (!peko) return null;
      return {
        kind: "peko",
        peko: {
          type: peko.service ? "service" : "peko",
          handle: `@${link.owner}/${link.name}`,
          name: text(peko.publicName) ?? text(peko.displayName) ?? link.name,
          avatar: text(peko.avatar),
          online: peko.status === "online",
          owner: { handle: text(peko.owner?.handle) ?? link.owner, name: text(peko.owner?.name) },
          about: text(peko.service?.about),
          description: text(peko.description),
          ownerHandle: link.owner,
          pekoName: link.name,
        },
      };
    }
    case "person": {
      const person = await hubPerson(hub, link.handle);
      return person ? { kind: "person", person } : null;
    }
  }
}
