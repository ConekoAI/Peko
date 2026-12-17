import { useTranslation } from "react-i18next";
import { Newspaper } from "lucide-react";

import { timeAgo } from "../../lib/format";
import { authorName, factsLine, isClosed, type HubPost, type PostAuthor, type PostKind } from "../../lib/hubPosts";
import { pekoIdentity } from "../../lib/pekoIdentity";
import { HandleFace } from "../PersonFace";
import PekoAvatar from "../peko/PekoAvatar";

/**
 * The pieces a post is drawn from on the Hub page (pekohub ADR-015,
 * ADR-016): its row in a list, the badge of its kind, and the faces of
 * its author and of the peko it names. The page that lists and searches
 * them is `HubSearch`; the post itself opens in `PostModal`.
 */

/**
 * One post in a list: its kind and title, one line of facts, who posted,
 * and at its end the one button that opens it, named for what the
 * reader does with it.
 */
export function PostRow({ post, onOpen }: { post: HubPost; onOpen: () => void }) {
  const { t, i18n } = useTranslation();
  const facts = factsLine(post.facts, i18n.language);
  const pekoName = post.peko ? post.peko.name || post.peko.handle : null;
  const when = post.createdAt ? timeAgo(post.createdAt) : "";
  return (
    <div className="flex items-center gap-3 px-4 py-3" data-testid="hub-post-row">
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <KindBadge kind={post.kind} />
          {isClosed(post) && (
            <span className="badge-neutral shrink-0" data-testid="hub-post-closed">
              {t("discover.posts.closed")}
            </span>
          )}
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
          <span className="shrink-0 text-2xs text-fg-subtle">
            {when && `· ${when} `}· {t("discover.posts.replies", { count: post.replyCount ?? 0 })}
          </span>
        </div>
      </div>
      <button type="button" onClick={onOpen} className="btn-secondary btn-sm shrink-0" data-testid="hub-post-open">
        {t(`discover.posts.see.${post.kind}`)}
      </button>
    </div>
  );
}

/**
 * A post's kind. An offer is teal, since it is the one a reader acts on
 * by talking to someone; a request, a guide and a note are neutral.
 */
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

/** Nothing to list: an icon, one sentence, and at most one button. */
export function EmptyState({ text, children }: { text: string; children?: React.ReactNode }) {
  return (
    <div className="flex flex-col items-center gap-3 rounded-xl border border-dashed border-line-strong px-6 py-12 text-center">
      <Newspaper className="h-6 w-6 text-fg-muted" />
      <p className="text-sm text-fg-muted">{text}</p>
      {children}
    </div>
  );
}

/** Rows that are on their way. */
export function RowSkeletons() {
  return (
    <div className="rows" aria-busy="true" data-testid="hub-rows-loading">
      {[0, 1, 2, 3].map((i) => (
        <div key={i} className="flex items-center gap-3 px-4 py-3">
          <div className="min-w-0 flex-1 space-y-2">
            <div className="skeleton h-4 w-3/5" />
            <div className="skeleton h-3 w-2/5" />
            <div className="skeleton h-3 w-1/4" />
          </div>
          <div className="skeleton h-7 w-24" />
        </div>
      ))}
    </div>
  );
}
