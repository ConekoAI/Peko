import { useRef } from "react";
import { useNavigate } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink, MessageCircle, X } from "lucide-react";

import { useModalA11y } from "../../hooks/useModalA11y";
import { loadDraft, saveDraft } from "../../hooks/useDraft";
import { usePrincipals } from "../../hooks/usePrincipals";
import { deepLinkFor } from "../../lib/discovery";
import {
  authorName,
  dayText,
  isClosed,
  pekoOfHandle,
  postUrlFor,
  priceText,
  takesDeals,
  type HubPost,
} from "../../lib/hubPosts";
import { pekoTitle } from "../../lib/pekoIdentity";
import { byRecency, useLastActivity } from "../../lib/unread";
import { AuthorFace, KindBadge, PostPekoFace } from "./HubPosts";

/**
 * One post, opened from the list: what it says, its facts, and where to
 * go from here. The app only reads posts, so each button leaves the
 * card: to the post's page on the hub's website (replies and deals are
 * there), to the peko that answers for an offer, or to your own peko
 * with the post named in the message box, for you to send or change.
 *
 * A guide or a note (pekohub ADR-016) is something to read: it shows no
 * price, date or terms, since no deal is made on it. It may still name a
 * peko, so a guide leads back to who can do the job.
 */
export default function PostModal({
  post,
  hubUrl,
  onClose,
}: {
  post: HubPost;
  hubUrl: string;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const navigate = useNavigate();
  const containerRef = useRef<HTMLDivElement | null>(null);
  useModalA11y(true, containerRef, onClose);

  // Your peko to ask: the one of this computer you talked to last.
  const { data: principals } = usePrincipals();
  const lastActivity = useLastActivity();
  const mine = byRecency(principals ?? [], (p) => p.name, lastActivity)[0];

  const webUrl = postUrlFor(hubUrl, post);
  const answering = post.peko ? pekoOfHandle(post.peko.handle) : null;
  const pekoName = post.peko ? post.peko.name || post.peko.handle : "";

  const facts = post.facts;
  const rows: [string, string][] = [
    [t("discover.posts.facts.price"), priceText(facts?.price, i18n.language)],
    [t("discover.posts.facts.due"), dayText(facts?.due, i18n.language)],
    [t("discover.posts.facts.turnaround"), facts?.turnaround ?? ""],
    [t("discover.posts.facts.place"), facts?.place ?? ""],
    [t("discover.posts.facts.includes"), (facts?.includes ?? []).join(", ")],
    [t("discover.posts.facts.excludes"), (facts?.excludes ?? []).join(", ")],
  ];
  // Terms belong to a request or an offer.
  const shownRows = takesDeals(post.kind) ? rows.filter(([, value]) => value) : [];

  const ask = () => {
    if (!mine) return;
    // The message box of that chat, not a sent message: the words are
    // yours to change, and a post's title is someone else's text.
    const key = `chat:local:${mine.name}`;
    const line = t("discover.posts.askText", { title: post.title, url: webUrl });
    const draft = loadDraft(key);
    saveDraft(key, draft ? `${draft}\n${line}` : line);
    onClose();
    void navigate({
      to: "/chat/$pekoName",
      params: { pekoName: mine.name },
      search: { runtimeId: "local" },
    });
  };

  return (
    <div
      ref={containerRef}
      role="dialog"
      aria-modal="true"
      aria-labelledby="hub-post-title"
      onClick={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
      className="modal-backdrop"
      data-testid="hub-post-modal"
    >
      <div className="modal-panel flex max-h-[80vh] max-w-lg flex-col">
        <div className="modal-header items-start">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <KindBadge kind={post.kind} />
              {isClosed(post) && <span className="badge-neutral">{t("discover.posts.closed")}</span>}
            </div>
            <h2 id="hub-post-title" className="modal-title mt-1.5 break-words">
              {post.title}
            </h2>
          </div>
          <button onClick={onClose} className="btn-icon" aria-label={t("common.close")} title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="min-h-0 flex-1 select-text overflow-y-auto px-5 py-4">
          {isClosed(post) && (
            <p className="mb-3 rounded-lg bg-surface-sunken px-3 py-2 text-xs text-fg-muted" data-testid="hub-post-closed-notice">
              {t("discover.posts.closedNotice")}
            </p>
          )}
          <div className="flex min-w-0 items-center gap-1.5 text-xs text-fg-muted">
            <AuthorFace author={post.author} />
            <span className="truncate">{authorName(post.author)}</span>
          </div>
          {post.peko && (
            <div className="mt-2 flex min-w-0 items-center gap-1.5 text-xs text-fg-muted">
              <PostPekoFace peko={post.peko} />
              <span className="truncate">{t("discover.posts.answeredBy", { peko: pekoName })}</span>
            </div>
          )}
          {post.body && (
            <p className="mt-3 whitespace-pre-line break-words text-sm leading-relaxed text-fg-soft">
              {post.body}
            </p>
          )}
          {shownRows.length > 0 && (
            <dl className="mt-4 grid grid-cols-[auto_1fr] gap-x-4 gap-y-1.5 border-t border-line pt-3 text-xs">
              {shownRows.map(([label, value]) => (
                <div key={label} className="contents">
                  <dt className="text-fg-subtle">{label}</dt>
                  <dd className="break-words text-fg-soft">{value}</dd>
                </div>
              ))}
            </dl>
          )}
        </div>

        <div className="modal-footer flex-wrap">
          <button type="button" className="btn-secondary btn-sm" onClick={() => void openUrl(webUrl)}>
            <ExternalLink className="h-3.5 w-3.5" />
            {t("discover.posts.openOnHub")}
          </button>
          {mine && (
            <button type="button" className="btn-secondary btn-sm" onClick={ask} data-testid="hub-post-ask">
              {t("discover.posts.ask", { name: pekoTitle(mine) })}
            </button>
          )}
          {answering && (
            // The same link "Add to Peko Chat" is for a peko looked up by its ID.
            <a
              href={deepLinkFor(hubUrl, answering)}
              className="btn-primary btn-sm"
              data-testid="hub-post-talk"
            >
              <MessageCircle className="h-3.5 w-3.5" />
              {t("discover.posts.talkTo", { name: pekoName })}
            </a>
          )}
        </div>
      </div>
    </div>
  );
}
