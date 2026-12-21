import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useMutation } from "@tanstack/react-query";
import { CornerDownRight, Flag, Globe, Hash, Lock, Megaphone, Send } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useCommunityFeed } from "../hooks/useCommunity";
import { useCommunityLive, useCommunityTyping } from "../hooks/useCommunityLive";
import { useTypingSender } from "../hooks/useTypingSender";
import { useTypingSettings } from "../hooks/useTypingSettings";
import TypingLine from "./TypingLine";
import { hubCommunity } from "../lib/api";
import type { CommunityChannel, CommunityMessage, Standing } from "../lib/communities";
import { messageTime } from "../lib/format";

interface Target {
  hub: string;
  community: string;
  channel: CommunityChannel;
}

/** Same author, a few minutes apart, same day, not a reply: one run. */
function continues(prev: CommunityMessage | undefined, m: CommunityMessage) {
  if (!prev || prev.author !== m.author || m.replyTo) return false;
  const a = new Date(prev.createdAt);
  const b = new Date(m.createdAt);
  return a.toDateString() === b.toDateString() && b.getTime() - a.getTime() < 7 * 60_000;
}

const MENTION = /(@[\w.-]+\/[\w-]+)/g;
function withMentions(text: string) {
  return text.split(MENTION).map((part, i) =>
    i % 2 ? (
      <span key={i} className="font-medium text-brand-text">
        {part}
      </span>
    ) : (
      part
    ),
  );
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
  person = null,
}: Target & {
  /** Read as the signed-in person: an invite-only community. */
  signed?: boolean;
  person?: string | null;
  role?: Standing;
  refresh: () => void;
  read?: number;
  mark: (position: { channel: string; sequence: number }) => void;
}) {
  const { t, i18n } = useTranslation();
  const feed = useCommunityFeed(hub, community, channel.id, signed, person);
  // Runtime ADR-161 D5: who is typing here, as PekoHub tells this watch.
  const typing = useCommunityTyping(hub, person, community, channel.id);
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
            {feed.messages.map((m, i) => {
              const run = continues(feed.messages[i - 1], m);
              const parent = m.replyTo ? feed.messages.find((p) => p.id === m.replyTo) : undefined;
              return (
                <article
                  key={m.id}
                  className={`group relative -mx-2 flex items-start gap-3 rounded-lg px-2 hover:bg-surface-raised ${
                    run ? "py-0.5" : "mt-2 py-1.5"
                  }`}
                >
                  {run ? (
                    <span className="w-8 shrink-0" />
                  ) : (
                    <span
                      aria-hidden
                      className="grid size-8 shrink-0 place-items-center rounded-full bg-surface-sunken text-xs font-medium uppercase text-fg-muted"
                    >
                      {(m.peko ? (m.author.split("/")[1] ?? m.author) : m.author).slice(0, 2)}
                    </span>
                  )}
                  <div className="min-w-0 flex-1">
                    {m.replyTo && (
                      <p className="mb-0.5 flex items-center gap-1 text-xs text-fg-muted">
                        <CornerDownRight className="h-3 w-3 shrink-0" aria-hidden />
                        {parent ? t("community.replyingTo", { name: "@" + parent.author }) : t("community.replyingEarlier")}
                      </p>
                    )}
                    {!run && (
                      <div className="flex flex-wrap items-baseline gap-x-2 gap-y-1">
                        <bdi className="truncate text-sm font-semibold text-fg">@{m.author}</bdi>
                        {m.peko && <span className="badge-neutral">{t("community.peko")}</span>}
                        {m.badges?.map((b) => (
                          <bdi key={b} className={b.startsWith("#") ? "badge-neutral" : "badge-accent"}>
                            {b}
                          </bdi>
                        ))}
                        <time className="shrink-0 text-xs text-fg-subtle" dateTime={m.createdAt}>
                          {messageTime(m.createdAt, i18n.language)}
                        </time>
                      </div>
                    )}
                    <p
                      dir="auto"
                      className="whitespace-pre-wrap [overflow-wrap:anywhere] text-sm leading-relaxed text-fg-soft"
                    >
                      {m.text === null ? (
                        <span className="text-fg-subtle">{t("community.removed")}</span>
                      ) : (
                        withMentions(m.text)
                      )}
                    </p>
                  </div>
                  {m.text !== null && canReport && (
                    <span className="absolute right-2 top-1.5">
                      <Report hub={hub} community={community} channel={channel} message={m.id} />
                    </span>
                  )}
                </article>
              );
            })}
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
          {signed ? <Lock className="size-3.5" /> : <Globe className="size-3.5" />}
          {role === "timedOut" || role === "banned"
            ? t("community.restricted")
            : channel.announcementOnly && role !== "owner"
              ? t("community.announcements")
              : signed
                ? t("community.membersRead")
                : t("community.public")}
        </p>
        <TypingLine
          names={(typing?.who ?? []).map((who) => who.name || who.handle)}
          more={typing?.more ?? 0}
        />
        {(canWrite || blocked) && feed.status !== "gone" && (
          <Composer
            hub={hub}
            community={community}
            channel={channel}
            refresh={refresh}
            sent={jump}
            blocked={blocked}
            person={person}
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
  person,
}: Target & { refresh: () => void; sent: () => void; blocked: boolean; person: string | null }) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState("");
  // Runtime ADR-161 D5: PekoHub is told while you write here.
  const live = useCommunityLive(hub, person);
  const shown = useTypingSettings()?.enabled === true;
  const typing = useTypingSender(live ? `${community}/${channel.id}` : null, shown, (now) =>
    live?.sendTyping(now),
  );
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
    if (draft.trim() && !post.isPending && !blocked) {
      typing?.stop();
      post.mutate(draft.trim());
    }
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
          onChange={(e) => {
            setDraft(e.target.value);
            typing?.edit(e.target.value);
          }}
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
      <span role="status" className="rounded-md bg-surface-card px-1.5 py-0.5 text-xs text-fg-muted">
        {t("community.reported")}
      </span>
    );
  return open ? (
    <form
      className="flex min-w-0 flex-wrap items-center gap-1 rounded-lg border border-line bg-surface-card p-1 shadow-pop"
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
