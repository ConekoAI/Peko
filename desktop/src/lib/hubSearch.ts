/**
 * The Hub's one search (pekohub ADR-016 D3): services, posts, pekos,
 * people, seeds and mods from one call, grouped by kind, each result saying
 * what the searcher can do with it (`can`).
 *
 * Only what its owner chose to show is found by words. An exact ID still
 * finds its one person, peko or seed, listed or not (`exact`), as the
 * page always did.
 *
 * A PekoHub from before the groups answers with seeds only (`items`).
 * The page then reads what it read before: posts by the same words from
 * `/v1/posts`, seeds from `items`, and the exact IDs. Nothing is lost on
 * an older hub; there are just no services, pekos or people to list.
 */

import { isOffer, type ModOffer } from "./mods";
import { hubGet, hubJson } from "./api";
import { t } from "../i18n";
import type { ExactHit } from "./discovery";
import { hubPosts, postsIn, type HubPost } from "./hubPosts";

/** The groups of an answer, in the order they are shown. */
export const SEARCH_GROUPS = ["services", "posts", "pekos", "people", "seeds", "mods"] as const;
export type SearchGroup = (typeof SEARCH_GROUPS)[number];

/** The `kinds` value that asks for one group. */
const KIND_OF: Record<SearchGroup, string> = {
  services: "service",
  posts: "post",
  pekos: "peko",
  people: "person",
  seeds: "seed",
  mods: "mod",
};

export interface Money {
  amount: number;
  currency: string;
}

/** A listed peko: a service when it answers for a business, else a plain peko. */
export interface PekoHit {
  type?: "service" | "peko";
  /** Its ID, `@tepco/desk`. */
  handle: string;
  name: string;
  /** A preset (`garden:aloe`), when the hub says which. */
  avatar?: string | null;
  avatarUrl?: string | null;
  online?: boolean;
  owner?: { handle: string; name?: string | null } | null;
  /** A service's one line on what it does. */
  about?: string | null;
  description?: string | null;
  topics?: string[] | null;
  place?: string | null;
  site?: string | null;
  webUrl?: string | null;
  can?: string[] | null;
}

export interface PersonHit {
  type?: "person";
  handle: string;
  name: string;
  avatarUrl?: string | null;
  bio?: string | null;
  webUrl?: string | null;
  can?: string[] | null;
}

/** A public seed, as the search has always returned it, with its price. */
export interface SeedRow {
  type?: "seed";
  namespace: string;
  name: string;
  displayName?: string | null;
  description?: string | null;
  version?: string;
  pullCount?: number | null;
  price?: Money | null;
  /** `grow`, or `buy` when it is priced. */
  can?: string[] | null;
}

export interface SearchGroups {
  services: PekoHit[];
  posts: HubPost[];
  pekos: PekoHit[];
  people: PersonHit[];
  seeds: SeedRow[];
  mods: ModOffer[];
}

export interface HubSearchAnswer {
  /** False when the hub is from before the groups: read the old way. */
  grouped: boolean;
  exact: ExactHit[];
  groups: SearchGroups;
  /** Whether a group has more than it sent. */
  more: Record<SearchGroup, boolean>;
}

function isPeko(value: unknown): value is PekoHit {
  const hit = value as Partial<PekoHit> | null;
  return !!hit && typeof hit.handle === "string" && typeof hit.name === "string";
}

function isSeed(value: unknown): value is SeedRow {
  const seed = value as Partial<SeedRow> | null;
  return !!seed && typeof seed.namespace === "string" && typeof seed.name === "string";
}

function listOf<T>(list: unknown, is: (value: unknown) => value is T): T[] {
  return Array.isArray(list) ? list.filter(is) : [];
}

/**
 * Search the hub for `q`, in one group or in all of them (`group` null).
 * Rejects when the hub can't be reached or answers an error.
 */
export async function hubSearchAll(
  hubUrl: string,
  q: string,
  group: SearchGroup | null = null,
  /** Closed posts too (pekohub ADR-015 D11); a hub finds open ones only otherwise. */
  includeClosed = false,
): Promise<HubSearchAnswer> {
  const query: Record<string, string> = { q };
  if (group) query.kinds = KIND_OF[group];
  if (includeClosed) query.status = "all";
  const res = await hubGet(hubUrl, "search", { query });
  if (!res.ok) throw new Error(t("errors.searchFailed", { status: res.status }));
  const body = await hubJson(res, hubUrl);
  const exact: ExactHit[] = Array.isArray(body?.exact) ? body.exact : [];
  const asked = (name: SearchGroup) => !group || group === name;

  const groups = body?.groups;
  if (groups && typeof groups === "object") {
    return {
      grouped: true,
      exact,
      groups: {
        services: listOf(groups.services, isPeko),
        posts: postsIn(groups.posts),
        pekos: listOf(groups.pekos, isPeko),
        people: listOf(groups.people, isPeko) as PersonHit[],
        seeds: listOf(groups.seeds, isSeed),
        mods: listOf(groups.mods, isOffer),
      },
      more: Object.fromEntries(
        SEARCH_GROUPS.map((name) => [name, Boolean(body?.more?.[name])]),
      ) as Record<SearchGroup, boolean>,
    };
  }

  // An older hub: its seeds are in `items` (none when it read the words
  // as a person's or a peko's ID), and its posts are asked for apart.
  const byId = body?.queryKind === "person" || body?.queryKind === "peko";
  const seeds = asked("seeds") && !byId ? listOf(body?.items, isSeed) : [];
  const posts = asked("posts") ? (await hubPosts(hubUrl, { q })).posts : [];
  return {
    grouped: false,
    exact,
    groups: { services: [], posts, pekos: [], people: [], seeds, mods: [] },
    more: { services: false, posts: false, pekos: false, people: false, seeds: false, mods: false },
  };
}

/** How many results an answer holds, exact hits included. */
export function resultCount(answer: HubSearchAnswer): number {
  return answer.exact.length + SEARCH_GROUPS.reduce((sum, name) => sum + answer.groups[name].length, 0);
}

/** `$20`, `€1,250.50`; the code and the amount when the currency is not one the system knows. */
export function moneyText(money: Money | null | undefined, locale: string): string {
  if (!money || typeof money.amount !== "number" || !Number.isFinite(money.amount)) return "";
  try {
    return new Intl.NumberFormat(locale, {
      style: "currency",
      currency: money.currency,
      currencyDisplay: "narrowSymbol",
      minimumFractionDigits: Number.isInteger(money.amount) ? 0 : 2,
      maximumFractionDigits: 2,
    }).format(money.amount);
  } catch {
    return `${money.currency ?? ""} ${money.amount}`.trim();
  }
}
