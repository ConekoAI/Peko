/**
 * Being found on PekoHub is a choice (pekohub ADR-016 D1, D2): a person,
 * and each of their public pekos, has a switch, *listed*. Off, they are
 * found only by exact ID; on, the Hub's search finds them by name and
 * words. A listed peko may also say it answers for a business.
 *
 * These are the signed-in person's own settings on PekoHub, read and
 * written through the backend with the stored sign-in (`hub_listing.rs`).
 * A PekoHub from before listing answers 404: the read then gives `null`,
 * and the page shows no switch.
 */

import { invoke } from "@tauri-apps/api/core";

import { hubPeko } from "./hubLinks";

interface HubAnswer {
  status: number;
  body: string;
}

/** What a listed peko says when it answers for a business. */
export interface PekoService {
  /** One line saying what it does. */
  about: string;
  /** Up to `MAX_TOPICS` words it is found by. */
  topics?: string[] | null;
  place?: string | null;
  /** The business's website. */
  site?: string | null;
}

export interface PekoListing {
  listed: boolean;
  /** Set when the peko answers for a business. */
  service: PekoService | null;
}

/** The most topics a service names (pekohub ADR-016 D2). */
export const MAX_TOPICS = 4;
/** The longest line on what a service does. */
export const ABOUT_MAX = 200;

function parsed(answer: HubAnswer): Record<string, unknown> | null {
  try {
    const body = JSON.parse(answer.body);
    return body && typeof body === "object" ? (body as Record<string, unknown>) : null;
  } catch {
    return null;
  }
}

/** Why the hub refused, in its own words when it gave any. */
function refusal(answer: HubAnswer): Error {
  const body = parsed(answer);
  const said = body?.message ?? body?.error;
  return new Error(typeof said === "string" && said ? said : `PekoHub answered ${answer.status}`);
}

/** No such route, or no such peko there: nothing to show a switch for. */
const absent = (answer: HubAnswer) => answer.status === 404 || answer.status === 405;

function pekoListingOf(body: Record<string, unknown> | null): PekoListing | null {
  if (!body || typeof body.listed !== "boolean") return null;
  const raw = body.service as Partial<PekoService> | null | undefined;
  const service =
    raw && typeof raw.about === "string" && raw.about.trim()
      ? {
          about: raw.about,
          topics: Array.isArray(raw.topics) ? raw.topics.filter((x) => typeof x === "string") : [],
          place: typeof raw.place === "string" ? raw.place : null,
          site: typeof raw.site === "string" ? raw.site : null,
        }
      : null;
  return { listed: body.listed, service };
}

/** Whether you are found in the Hub's search; `null` when this PekoHub has no such switch. */
export async function personListing(hub: string): Promise<boolean | null> {
  const answer = await invoke<HubAnswer>("hub_listing_get", { hub });
  if (absent(answer)) return null;
  if (answer.status < 200 || answer.status >= 300) throw refusal(answer);
  const listed = parsed(answer)?.listed;
  return typeof listed === "boolean" ? listed : null;
}

/** Show yourself in the Hub's search, or stop. Resolves to what PekoHub has now. */
export async function setPersonListing(hub: string, listed: boolean): Promise<boolean> {
  const answer = await invoke<HubAnswer>("hub_listing_set", { hub, listed });
  if (answer.status < 200 || answer.status >= 300) throw refusal(answer);
  const now = parsed(answer)?.listed;
  return typeof now === "boolean" ? now : listed;
}

/**
 * How your public peko `@owner/name` shows in the Hub's search; `null`
 * when this PekoHub has no such switch, or does not know the peko. The
 * Hub has no read of its own for this: it is on the peko's public page
 * data, where a hub from before listing says nothing of it.
 */
export async function pekoListing(hub: string, owner: string, name: string): Promise<PekoListing | null> {
  const peko = await hubPeko(hub, owner, name);
  return pekoListingOf(peko);
}

/**
 * Show your peko `hubId` in the Hub's search, or stop. `service` is what
 * it says when it answers for a business: an object sets it, `null` says
 * it answers for none, and left out it stays as PekoHub has it (so the
 * switch alone loses nothing). Resolves to what PekoHub has now.
 */
export async function setPekoListing(
  hub: string,
  hubId: string,
  listed: boolean,
  service?: PekoService | null,
): Promise<PekoListing> {
  const answer = await invoke<HubAnswer>("hub_peko_listing_set", {
    hub,
    hubId,
    listed,
    service: service ?? null,
    keepService: service === undefined,
  });
  if (answer.status < 200 || answer.status >= 300) throw refusal(answer);
  return pekoListingOf(parsed(answer)) ?? { listed, service: service ?? null };
}

/** `a, b; c` as the topics it names: trimmed, no repeats, at most `MAX_TOPICS`. */
export function topicsOf(text: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const piece of text.split(/[,;\n]/)) {
    const topic = piece.trim();
    const key = topic.toLowerCase();
    if (!topic || seen.has(key)) continue;
    seen.add(key);
    out.push(topic);
    if (out.length === MAX_TOPICS) break;
  }
  return out;
}
