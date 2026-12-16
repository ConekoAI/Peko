import { useEffect, useState } from "react";
import { keepPreviousData, useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { AlertTriangle, ExternalLink, Newspaper, Search as SearchIcon } from "lucide-react";

import { timeAgo } from "../../lib/format";
import {
  authorName,
  factsLine,
  hubPosts,
  newPostUrlFor,
  type HubPost,
  type PostAuthor,
  type PostKind,
} from "../../lib/hubPosts";
import { pekoIdentity } from "../../lib/pekoIdentity";
import { HandleFace } from "../PersonFace";
import PekoAvatar from "../peko/PekoAvatar";
import PostModal from "./PostModal";

const KINDS = [
  ["all", null],
  ["requests", "request"],
  ["offers", "offer"],
] as const;

/** How long typing rests before the hub is asked. */
const SEARCH_DELAY_MS = 300;

/**
 * The posts on the selected PekoHub (pekohub ADR-015): what people need
 * and what they offer, searched by words and told apart by kind. A row
 * opens the post; writing one, replying and agreeing on a deal happen on
 * the hub's website.
 *
 * A hub with no posts to read (an older one, or one out of reach) is not
 * an error here: the page says posts are not on it yet.
 */
export default function HubPosts({ hubUrl }: { hubUrl: string }) {
  const { t } = useTranslation();
  const [input, setInput] = useState("");
  const [q, setQ] = useState("");
  const [kind, setKind] = useState<PostKind | null>(null);
  const [open, setOpen] = useState<HubPost | null>(null);

  useEffect(() => {
    const next = input.trim();
    if (!next) {
      setQ("");
      return;
    }
    const timer = setTimeout(() => setQ(next), SEARCH_DELAY_MS);
    return () => clearTimeout(timer);
  }, [input]);

  const list = useQuery({
    queryKey: ["hub-posts", { hubUrl, q, kind }] as const,
    queryFn: () => hubPosts(hubUrl, { q, kind }),
    // The list stays while the next search loads: no flash per word typed.
    placeholderData: keepPreviousData,
    staleTime: 30_000,
    retry: false,
  });
  const data = list.data;

  return (
    <div>
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-48 flex-1">
          <SearchIcon className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-subtle" />
          <input
            type="search"
            autoFocus
            value={input}
            onChange={(e) => setInput(e.target.value)}
            placeholder={t("discover.posts.placeholder")}
            aria-label={t("discover.posts.label")}
            className="input pl-10"
          />
        </div>
        <div role="radiogroup" aria-label={t("discover.posts.filter")} className="segmented">
          {KINDS.map(([label, value]) => (
            <button
              key={label}
              type="button"
              role="radio"
              aria-checked={kind === value}
              onClick={() => setKind(value)}
              className={["segment", kind === value ? "segment-active" : ""].join(" ")}
            >
              {t(`discover.posts.${label}`)}
            </button>
          ))}
        </div>
      </div>

      <section className="pt-4" data-testid="hub-posts">
        {list.isLoading ? (
          <PostSkeletons />
        ) : list.error ? (
          <div className="note-warn">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0" />
            <div>
              {t("discover.unreachable")}
              <p className="mt-1 text-xs">
                {list.error instanceof Error ? list.error.message : t("errors.unknown")}
              </p>
            </div>
          </div>
        ) : !data?.available ? (
          <EmptyState text={t("discover.posts.notHere")} />
        ) : data.posts.length === 0 ? (
          <EmptyState text={q || kind ? t("discover.posts.noMatch") : t("discover.posts.none")}>
            <button
              type="button"
              className="btn-secondary btn-sm"
              onClick={() => void openUrl(newPostUrlFor(hubUrl))}
            >
              <ExternalLink className="h-3.5 w-3.5" />
              {t("discover.newPost")}
            </button>
          </EmptyState>
        ) : (
          <ul className="rows">
            {data.posts.map((post) => (
              <li key={post.id}>
                <PostRow post={post} onOpen={() => setOpen(post)} />
              </li>
            ))}
          </ul>
        )}
      </section>

      {open && <PostModal post={open} hubUrl={hubUrl} onClose={() => setOpen(null)} />}
    </div>
  );
}

function PostRow({ post, onOpen }: { post: HubPost; onOpen: () => void }) {
  const { t, i18n } = useTranslation();
  const facts = factsLine(post.facts, i18n.language);
  const pekoName = post.peko ? post.peko.name || post.peko.handle : null;
  return (
    <button
      type="button"
      onClick={onOpen}
      className="flex w-full items-start gap-3 px-4 py-3 text-left transition-colors hover:bg-surface-sunken"
      data-testid="hub-post-row"
    >
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <KindBadge kind={post.kind} />
          <span className="truncate text-sm font-medium text-fg">{post.title}</span>
        </div>
        {facts && <p className="mt-1 truncate text-xs text-fg-muted">{facts}</p>}
        <div className="mt-1.5 flex min-w-0 items-center gap-1.5 text-xs text-fg-muted">
          <AuthorFace author={post.author} />
          <span className="truncate">{authorName(post.author)}</span>
          {pekoName && (
            <span className="truncate text-fg-subtle">
              · {t("discover.posts.answeredBy", { peko: pekoName })}
            </span>
          )}
        </div>
      </div>
      <div className="shrink-0 text-right text-2xs leading-4 text-fg-subtle">
        {post.createdAt && <div>{timeAgo(post.createdAt)}</div>}
        <div>{t("discover.posts.replies", { count: post.replyCount ?? 0 })}</div>
      </div>
    </button>
  );
}

/** A request is neutral and an offer is teal: the two kinds are told apart at a glance. */
export function KindBadge({ kind }: { kind: PostKind }) {
  const { t } = useTranslation();
  return (
    <span className={["shrink-0", kind === "offer" ? "badge-accent" : "badge-neutral"].join(" ")}>
      {t(`discover.posts.kind.${kind}`)}
    </span>
  );
}

/**
 * Who posted, as a small face: a person's as PekoHub has it; an alias's a
 * neutral monogram, since an alias has no face and names no one.
 */
export function AuthorFace({ author }: { author: PostAuthor | null | undefined }) {
  if (!author) return null;
  if (author.kind === "alias") {
    return (
      <span
        aria-hidden="true"
        data-testid="alias-monogram"
        className="inline-flex h-6 w-6 shrink-0 select-none items-center justify-center rounded-full bg-surface-sunken text-2xs font-semibold text-fg-muted"
      >
        {[...author.alias.trim()][0]?.toUpperCase() ?? ""}
      </span>
    );
  }
  return <HandleFace handle={author.handle} name={author.name || author.handle} size="sm" />;
}

/** The face of the peko a post names: its preset or picture when the hub says which, else initials. */
export function PostPekoFace({ peko }: { peko: NonNullable<HubPost["peko"]> }) {
  const named = [peko.avatar, peko.avatarUrl].find((a) => !!a && /^(garden|img):/.test(a));
  return (
    <PekoAvatar
      peko={pekoIdentity({ name: peko.name || peko.handle, avatar: named ?? null, source: { public: true } })}
      size="sm"
    />
  );
}

function EmptyState({ text, children }: { text: string; children?: React.ReactNode }) {
  return (
    <div className="flex flex-col items-center gap-3 rounded-xl border border-dashed border-line-strong px-6 py-12 text-center">
      <Newspaper className="h-6 w-6 text-fg-muted" />
      <p className="text-sm text-fg-muted">{text}</p>
      {children}
    </div>
  );
}

function PostSkeletons() {
  return (
    <div className="rows" aria-busy="true" data-testid="hub-posts-loading">
      {[0, 1, 2, 3].map((i) => (
        <div key={i} className="flex items-start gap-3 px-4 py-3">
          <div className="min-w-0 flex-1 space-y-2">
            <div className="skeleton h-4 w-3/5" />
            <div className="skeleton h-3 w-2/5" />
            <div className="skeleton h-3 w-1/4" />
          </div>
          <div className="skeleton h-3 w-14" />
        </div>
      ))}
    </div>
  );
}
