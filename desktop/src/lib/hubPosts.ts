/**
 * Posts on a PekoHub (pekohub ADR-015): a request ("I need…") or an offer
 * ("I do…") someone published, and since pekohub ADR-016 a guide (how to
 * do something) or a note (something worth knowing), which are read and
 * replied to and take no deals. Anyone reads and searches them, so no
 * token is sent. Read through the backend like the rest of the hub
 * (`hubGet`: the webview's content security policy allows no outside
 * hosts).
 *
 * The app only reads posts. Writing one, replying and making a deal
 * happen on the hub's website.
 */

import { hubGet, hubJson, hubWebOrigin } from "./api";
import { t } from "../i18n";

export type PostKind = "request" | "offer" | "guide" | "note";

const POST_KINDS: readonly string[] = ["request", "offer", "guide", "note"];

/** A request or an offer takes deals; a guide or a note is only read and replied to. */
export function takesDeals(kind: PostKind): boolean {
  return kind === "request" || kind === "offer";
}

export interface PostPrice {
  amount?: number | null;
  currency?: string | null;
  /** How the amount is meant; `quote` has no amount. */
  basis?: "fixed" | "from" | "up_to" | "quote" | null;
}

/** The typed facts of a post: what a search can check. */
export interface PostFacts {
  price?: PostPrice | null;
  /** The day it is needed by, `YYYY-MM-DD`. */
  due?: string | null;
  turnaround?: string | null;
  place?: string | null;
  includes?: string[] | null;
  excludes?: string[] | null;
}

/** Who posted: a person, or the alias a request was posted under. */
export type PostAuthor =
  | { kind: "person"; handle: string; name?: string | null; avatarUrl?: string | null }
  | { kind: "alias"; alias: string };

/** The peko that answers for an offer. */
export interface PostPeko {
  /** Its ID, `@owner/name`. */
  handle: string;
  name?: string | null;
  avatar?: string | null;
  avatarUrl?: string | null;
  online?: boolean;
  webUrl?: string | null;
}

export interface HubPost {
  id: string;
  kind: PostKind;
  title: string;
  body?: string | null;
  facts?: PostFacts | null;
  topics?: string[] | null;
  /** `open` or `closed` (pekohub ADR-015 D11): a closed post stays readable and takes no new replies. */
  status?: string | null;
  closedAt?: string | null;
  author?: PostAuthor | null;
  peko?: PostPeko | null;
  replyCount?: number | null;
  createdAt?: string | null;
  webUrl?: string | null;
  /** What the reader can do with it, from the hub's search: `deal`, `chat`, `read`. */
  can?: string[] | null;
}

/** Whether its author closed it: the need is met. */
export function isClosed(post: Pick<HubPost, "status">): boolean {
  return post.status === "closed";
}

export interface HubPostList {
  /** False when this hub has no posts to read: an older hub, or one out of reach. */
  available: boolean;
  posts: HubPost[];
}

const NOT_HERE: HubPostList = { available: false, posts: [] };

function isPost(value: unknown): value is HubPost {
  const post = value as Partial<HubPost> | null;
  return (
    !!post &&
    typeof post.id === "string" &&
    typeof post.title === "string" &&
    POST_KINDS.includes(post.kind as string)
  );
}

/** The posts in a list the hub sent, leaving out anything that isn't one. */
export function postsIn(list: unknown): HubPost[] {
  return Array.isArray(list) ? list.filter(isPost) : [];
}

/**
 * The open posts matching `q` (all of them when empty), of one kind or
 * both. A hub that has no posts yet (404), or that can't be reached,
 * answers `available: false` instead of an error: the page says posts
 * are not there, and nothing has gone wrong for the person.
 */
export async function hubPosts(
  hubUrl: string,
  opts: { q?: string; kind?: PostKind | null } = {},
): Promise<HubPostList> {
  const query: Record<string, string> = { status: "open" };
  if (opts.q) query.q = opts.q;
  if (opts.kind) query.kind = opts.kind;
  let res: Response;
  try {
    res = await hubGet(hubUrl, "posts", { query });
  } catch {
    return NOT_HERE;
  }
  if (res.status === 404) return NOT_HERE;
  if (!res.ok) throw new Error(t("errors.searchFailed", { status: res.status }));
  // The hub answers `{ posts, nextCursor }`; `items` is read for a hub
  // that names the list as its other lists do.
  let body: { posts?: unknown; items?: unknown; nextCursor?: string | null };
  try {
    body = await hubJson(res, hubUrl);
  } catch {
    // A website at this address, with no hub API behind it.
    return NOT_HERE;
  }
  const posts = Array.isArray(body?.posts) ? body.posts : Array.isArray(body?.items) ? body.items : [];
  return { available: true, posts: posts.filter(isPost) };
}

/** An address to hand to the browser: http(s) only, whatever the hub sent. */
function webAddress(raw: string | null | undefined): string | null {
  if (!raw) return null;
  try {
    const url = new URL(raw);
    return url.protocol === "https:" || url.protocol === "http:" ? url.toString() : null;
  } catch {
    return null;
  }
}

/** A post's page on the hub's website. */
export function postUrlFor(hubUrl: string, post: Pick<HubPost, "id" | "webUrl">): string {
  return webAddress(post.webUrl) ?? `${hubWebOrigin(hubUrl)}/posts/${encodeURIComponent(post.id)}`;
}

/** Where a post is written, on the hub's website. */
export function newPostUrlFor(hubUrl: string): string {
  return `${hubWebOrigin(hubUrl)}/posts/new`;
}

/** A peko's ID (`@theo/juniper`) as its owner and name, or `null` when it isn't one. */
export function pekoOfHandle(handle: string | null | undefined): { owner: string; name: string } | null {
  const m = /^@?([^/@\s]+)\/([^/@\s]+)$/.exec(handle?.trim() ?? "");
  return m ? { owner: m[1], name: m[2] } : null;
}

/** The name a post shows for its author. */
export function authorName(author: PostAuthor | null | undefined): string {
  if (!author) return "";
  if (author.kind === "alias") return author.alias;
  return author.name || `@${author.handle}`;
}

/** A price as its post states it: "$90", "from $90", "up to $90", "price on request". */
export function priceText(price: PostPrice | null | undefined, locale: string): string {
  if (!price) return "";
  if (price.basis === "quote") return t("discover.posts.price.quote");
  if (typeof price.amount !== "number") return "";
  let amount = `${price.currency ?? ""} ${price.amount}`.trim();
  if (price.currency) {
    try {
      amount = new Intl.NumberFormat(locale, {
        style: "currency",
        currency: price.currency,
        maximumFractionDigits: Number.isInteger(price.amount) ? 0 : 2,
      }).format(price.amount);
    } catch {
      // Not a currency code the system knows: the code and the number.
    }
  }
  if (price.basis === "from") return t("discover.posts.price.from", { price: amount });
  if (price.basis === "up_to") return t("discover.posts.price.upTo", { price: amount });
  return amount;
}

/** A `YYYY-MM-DD` day in the reader's language, the year only when it isn't this one. */
export function dayText(day: string | null | undefined, locale: string, now: Date = new Date()): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})/.exec(day ?? "");
  if (!m) return "";
  const date = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  if (isNaN(date.getTime())) return "";
  return date.toLocaleDateString(locale, {
    month: "short",
    day: "numeric",
    year: date.getFullYear() === now.getFullYear() ? undefined : "numeric",
  });
}

/** The facts a row shows on one line: price, then the date or the turnaround, then the place. */
export function factsLine(facts: PostFacts | null | undefined, locale: string): string {
  if (!facts) return "";
  const due = dayText(facts.due, locale);
  return [
    priceText(facts.price, locale),
    due ? t("discover.posts.due", { date: due }) : (facts.turnaround ?? ""),
    facts.place ?? "",
  ]
    .filter(Boolean)
    .join(" · ");
}
