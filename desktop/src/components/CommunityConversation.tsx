import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { Flag, Globe, Hash, Megaphone, Send } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useCommunityFeed } from "../hooks/useCommunity";
import { hubCommunity } from "../lib/api";
import type { CommunityChannel, Standing } from "../lib/communities";
import { messageTime } from "../lib/format";

interface Target {
  hub: string;
  community: string;
  channel: CommunityChannel;
}

export default function CommunityConversation({
  hub,
  community,
  channel,
  role,
  refresh,
  read,
  mark,
  signed = false,
}: Target & {
  /** Read as the signed-in person: an invite-only community. */
  signed?: boolean;
  role?: Standing;
  refresh: () => void;
  read?: number;
  mark: (position: { channel: string; sequence: number }) => void;
}) {
  const { t, i18n } = useTranslation();
  const feed = useCommunityFeed(hub, community, channel.id, signed);
  const list = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const [away, setAway] = useState(false);
  // Send the first read immediately, then coalesce bursts in a busy channel.
  const nextRead = useRef(0);
  const latest = feed.messages[feed.messages.length - 1]?.sequence ?? 0;
  const anchor = useRef<{ element: Element; y: number } | null>(null);
  useEffect(() => {
    if (read === undefined || !latest || latest <= read || away || feed.status === "gone") return;
    let timer: ReturnType<typeof setTimeout>;
    function seen() {
      clearTimeout(timer);
      const el = list.current;
      if (
        el &&
        document.visibilityState === "visible" &&
        el.scrollHeight - el.scrollTop - el.clientHeight < 2
      ) {
        const delay = nextRead.current - Date.now();
        if (delay > 0) {
          timer = setTimeout(seen, delay);
          return;
        }
        nextRead.current = Date.now() + 10_000;
        mark({ channel: channel.id, sequence: latest });
      }
    }
    seen();
    document.addEventListener("visibilitychange", seen);
    return () => {
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", seen);
    };
  }, [channel.id, latest, read, away, mark, feed.status]);
  function jump() {
    if (list.current) list.current.scrollTop = list.current.scrollHeight;
    follow.current = true;
    setAway(false);
  }
  useLayoutEffect(() => {
    if (list.current && anchor.current && feed.older !== "loading") {
      list.current.scrollTop += anchor.current.element.getBoundingClientRect().top - anchor.current.y;
      anchor.current = null;
    } else if (follow.current) jump();
  }, [latest, feed.older]);
  const member = role === "member" || role === "admin" || role === "moderator";
  const canWrite = role === "owner" || (member && !channel.announcementOnly);
  // PekoHub takes reports from current members and the owner only.
  const canReport = role === "owner" || member;
  // A refused send must not throw away what was typed: the composer stays,
  // read-only, while the person cannot post.
  const wrote = useRef(false);
  if (canWrite) wrote.current = true;
  const blocked = !canWrite && wrote.current && (role === "timedOut" || role === "banned");
  const Icon = channel.announcementOnly ? Megaphone : Hash;

  return (
    <section className="flex min-w-0 flex-1 flex-col">
      <header className="flex items-center gap-2 border-b border-line px-5 py-4">
        <Icon className="size-5 shrink-0 text-fg-muted" />
        <h2 className="truncate font-semibold">{channel.name}</h2>
      </header>
      {feed.status === "retrying" && (
        <p role="status" className="px-5 pt-2 text-xs">
          {t("community.reconnect")}
        </p>
      )}
      <div
        className="min-h-0 flex-1 select-text overflow-auto px-5 py-4 [overflow-anchor:none]"
        ref={list}
        onScroll={({ currentTarget: el }) => {
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 2;
          setAway(!follow.current);
        }}
      >
        {feed.status === "loading" && <p>{t("common.loading")}</p>}
        {feed.status === "gone" ? (
          <p role="alert">{t("community.unavailable")}</p>
        ) : (
          <>
            {feed.hasOlder && (
              <button
                className="btn-ghost btn-sm"
                disabled={feed.older === "loading"}
                onClick={() => {
                  const first = list.current?.querySelector("article");
                  if (first) anchor.current = { element: first, y: first.getBoundingClientRect().top };
                  follow.current = false;
                  void feed.loadOlder();
                }}
              >
                {feed.older === "error" ? t("common.retry") : t("common.loadEarlier")}
              </button>
            )}
            {feed.status === "live" && !latest && (
              <p className="text-sm text-fg-muted">{t("common.noMessagesYet")}</p>
            )}
            {feed.messages.map((m) => (
              <article key={m.id} className="group py-2">
                <div className="flex items-center gap-2">
                  <bdi className="truncate text-sm font-semibold text-brand-text">@{m.author}</bdi>
                  {m.badges?.map(b => <bdi key={b} className="badge-neutral text-xs">{b}</bdi>)}
                  <time className="shrink-0 text-xs text-fg-muted" dateTime={m.createdAt}>
                    {messageTime(m.createdAt, i18n.language)}
                  </time>
                  {m.text !== null && canReport && (
                    <Report hub={hub} community={community} channel={channel} message={m.id} />
                  )}
                </div>
                <p
                  dir="auto"
                  className="whitespace-pre-wrap [overflow-wrap:anywhere] text-sm leading-relaxed"
                >
                  {m.text ?? <i className="text-fg-muted">{t("community.removed")}</i>}
                </p>
              </article>
            ))}
          </>
        )}
      </div>
      {away && (
        <button className="btn-secondary btn-xs self-center" onClick={jump}>
          {t("common.jumpToLatest")}
        </button>
      )}
      <footer className="space-y-2 px-5 pb-4 pt-2">
        <p className="flex items-center gap-1.5 text-xs text-fg-muted">
          <Globe className="size-3.5" />
          {role === "timedOut" || role === "banned"
            ? t("community.restricted")
            : channel.announcementOnly && role !== "owner"
              ? t("community.announcements")
              : t("community.public")}
        </p>
        {(canWrite || blocked) && feed.status !== "gone" && (
          <Composer
            hub={hub}
            community={community}
            channel={channel}
            refresh={refresh}
            sent={jump}
            blocked={blocked}
          />
        )}
      </footer>
    </section>
  );
}

function Composer({
  hub,
  community,
  channel,
  refresh,
  sent,
  blocked,
}: Target & { refresh: () => void; sent: () => void; blocked: boolean }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState("");
  const retry = useRef<{ text: string; clientId: string } | null>(null);
  const post = useMutation({
    mutationFn: async (text: string) => {
      if (retry.current?.text !== text) retry.current = { text, clientId: crypto.randomUUID() };
      return hubCommunity(hub, { kind: "post", community, channel: channel.id, ...retry.current });
    },
    onSuccess: () => {
      retry.current = null;
      setDraft("");
      sent();
    },
    onError: () => {
      refresh();
    },
  });
  const submit = () => {
    if (draft.trim() && !post.isPending && !blocked) post.mutate(draft.trim());
  };
  return (
    <div>
      {post.error && (
        <p className="note-danger" role="alert">
          {post.error.message}
        </p>
      )}
      <div className="flex items-end gap-2 rounded-xl border border-line-strong bg-surface-card p-2 focus-within:border-brand">
        <textarea
          className="min-w-0 flex-1 resize-none bg-transparent px-2 py-1 text-sm outline-none"
          aria-label={t("community.post")}
          placeholder={t("community.post")}
          rows={2}
          value={draft}
          readOnly={post.isPending || blocked}
          maxLength={4000}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              submit();
            }
          }}
        />
        <button
          className="btn-primary btn-sm"
          aria-label={t("common.send")}
          onClick={submit}
          disabled={post.isPending || blocked || !draft.trim()}
        >
          <Send className="size-4" />
        </button>
      </div>
    </div>
  );
}

function Report({ hub, community, channel, message }: Target & { message: string }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const report = useMutation({
    mutationFn: (reason: string) =>
      hubCommunity(hub, { kind: "report", community, channel: channel.id, message, reason }),
  });
  if (report.isSuccess)
    return (
      <span role="status" className="text-xs">
        {t("community.reported")}
      </span>
    );
  return open ? (
    <form
      className="flex min-w-0 flex-wrap items-center gap-1"
      onSubmit={(e) => {
        e.preventDefault();
        const reason = String(new FormData(e.currentTarget).get("reason")).trim();
        if (reason) report.mutate(reason);
      }}
    >
      <input
        className="input input-sm"
        name="reason"
        autoFocus
        required
        maxLength={500}
        aria-label={t("community.reason")}
        placeholder={t("community.reason")}
      />
      <button className="btn-secondary btn-xs" disabled={report.isPending}>
        {t("common.send")}
      </button>
      <button type="button" className="btn-ghost btn-xs" onClick={() => setOpen(false)}>
        {t("common.cancel")}
      </button>
      {report.error && <p role="alert">{report.error.message}</p>}
    </form>
  ) : (
    <button
      className="ml-auto text-fg-muted opacity-0 hover:text-brand-text focus:opacity-100 group-hover:opacity-100"
      aria-label={t("community.report")}
      title={t("community.report")}
      onClick={() => setOpen(true)}
    >
      <Flag className="size-3.5" />
    </button>
  );
}
