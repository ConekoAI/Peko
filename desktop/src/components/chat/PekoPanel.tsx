import { Fragment, useEffect, useId, useMemo, useRef, useState, type RefObject } from "react";
import { Check, Loader2, MoreHorizontal, X } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";

import { useAnnotations } from "../../hooks/useAnnotations";
import { useAnsweringLine } from "../../hooks/useAnswering";
import { resolveActor } from "../../hooks/usePekoDirectory";
import {
  fetchOlderPrincipalLog,
  newestLogCursor,
  nextRequestId,
  useCallerSubject,
  usePrincipalLog,
  usePrincipalLogWatch,
  useYou,
  type PrincipalSummary,
} from "../../hooks/usePrincipals";
import { useStickToBottom } from "../../hooks/useStickToBottom";
import {
  channelSitIn,
  channelSitInSet,
  principalReact,
  principalSendStream,
  type ChatStreamMsg,
  type SitIn,
  type SitInMark,
  type SitInOn,
} from "../../lib/api";
import { continuesRun, type RunPost } from "../../lib/messageRuns";
import { setPekoBeside } from "../../lib/pekoBeside";
import { pekoIdentity, pekoTitle } from "../../lib/pekoIdentity";
import { dmCardStates } from "../../lib/questions";
import { quoteText } from "../../lib/reactions";
import { noteSitIn } from "../../lib/unread";
import type { Answers, ChatLogMessage } from "../../types";
import ContextMenu, { MenuDivider, MenuItem } from "../ContextMenu";
import PekoAvatar from "../peko/PekoAvatar";
import { ChatMessage, chatLogMessagesToChatItems, type ChatItem } from "./ChatMessage";
import Composer from "./Composer";
import { DayDivider } from "./DayDivider";
import { engineSentence } from "./MessageNotes";
import NoticeLine from "./NoticeLine";

/** The longest the engine keeps your words for a conversation. */
const BRIEF_MAX = 4000;

/** A message of the open chat you are asking the peko about. */
export interface PanelReference {
  msgId: string;
  /** Who wrote it. */
  author: string;
  text: string;
}

interface Props {
  /** The chat this column stands beside. */
  channelId: string;
  /** With a person: their name, for the example. A group has none. */
  person?: string;
  /** The chat's members, by address: a member's answers are for everyone. */
  members: string[];
  peko: PrincipalSummary;
  /** Your pekos on this computer, to put another one here. */
  pekos: PrincipalSummary[];
  /** The peko reading this chat's new messages, if one does. */
  sitIn: SitInMark | null;
  /** The message the next thing you write is about, shown over the input. */
  reference: PanelReference | null;
  onDropReference: () => void;
  /** What you wrote about a message went to the peko. */
  onAsked: (msgId: string, peko: { name: string; title: string }) => void;
  onClose: () => void;
  /** Laid over the chat (a narrow window) instead of beside it. */
  overlay?: boolean;
  /** The input, for the page to focus. */
  inputRef?: RefObject<HTMLTextAreaElement | null>;
}

/** What a turn you started here is doing, from what its stream reports. */
function phaseOf(msg: ChatStreamMsg): "thinking" | "working" | "writing" | null {
  switch (msg.kind) {
    case "toolStart":
      return "working";
    case "chunk":
      return "writing";
    case "queued":
      return null;
    default:
      return "thinking";
  }
}

/**
 * Your peko, beside a chat (runtime ADR-155 §2b): your own conversation
 * with it in a column next to the one with other people. Only you see
 * it. It is the same conversation as the peko's own chat, whole: what
 * was about another chat is quieter, never hidden. What you write here
 * goes to the peko as an ordinary message that carries which chat you
 * have open, and which message when you pointed at one.
 *
 * Over the conversation, one switch: whether the peko reads this chat's
 * new messages as they arrive (the engine's "sitting in"), with your
 * words for what it does then. A peko that is a member of the group
 * needs no such thing: it answers there, for everyone.
 */
export default function PekoPanel({
  channelId,
  person,
  members,
  peko,
  pekos,
  sitIn,
  reference,
  onDropReference,
  onAsked,
  onClose,
  overlay = false,
  inputRef,
}: Props) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const title = pekoTitle(peko);
  const identity = useMemo(() => pekoIdentity(peko), [peko]);
  const you = useYou();
  const caller = useCallerSubject();

  // The peko's own chat with you: the same thread its page shows.
  const log = usePrincipalLog(peko.name, caller, "local");
  const page = log.data;
  usePrincipalLogWatch(peko.name, caller, "local", page ? newestLogCursor(page.messages) : undefined);
  const dm = page?.channel ?? null;

  // Earlier pages, asked for with "See earlier".
  const [older, setOlder] = useState<ChatLogMessage[]>([]);
  const [olderCursor, setOlderCursor] = useState<string | null | undefined>(undefined);
  const [loadingOlder, setLoadingOlder] = useState(false);
  useEffect(() => {
    setOlder([]);
    setOlderCursor(undefined);
  }, [peko.name]);
  const nextCursor = olderCursor === undefined ? (page?.hasMore ? page.nextCursor : null) : olderCursor;
  async function seeEarlier() {
    if (!nextCursor || loadingOlder) return;
    setLoadingOlder(true);
    try {
      const earlier = await fetchOlderPrincipalLog({
        name: peko.name,
        peer: caller,
        cursor: nextCursor,
        runtimeId: "local",
      });
      setOlder((have) => [...earlier.messages, ...have]);
      setOlderCursor(earlier.hasMore ? (earlier.nextCursor ?? null) : null);
    } catch {
      // Nothing earlier to be had now; the button stays for another try.
    } finally {
      setLoadingOlder(false);
    }
  }

  // What you sent from here and the thread does not hold yet.
  const [waiting, setWaiting] = useState<{ text: string; at: number; about: ChatItem["about"] }[]>([]);
  const [draft, setDraft] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [phase, setPhase] = useState<"thinking" | "working" | "writing" | null>(null);
  useEffect(() => {
    setWaiting([]);
    setPhase(null);
    setError(null);
  }, [peko.name]);

  const items = useMemo<ChatItem[]>(() => {
    const held = chatLogMessagesToChatItems([...older, ...(page?.messages ?? [])]);
    const yours = held.filter((i) => i.isUser);
    const notYet = waiting.filter(
      (w) =>
        !yours.some(
          (i) => i.event.content === w.text && Date.parse(i.event.timestamp ?? "") >= w.at - 10_000,
        ),
    );
    return [
      ...held,
      ...notYet.map((w) => ({
        event: { type: "chunk", content: w.text, timestamp: new Date(w.at).toISOString() } as ChatItem["event"],
        isUser: true,
        queued: true,
        ...(w.about && { about: w.about }),
      })),
    ];
  }, [older, page, waiting]);

  const cards = useMemo(() => dmCardStates(items), [items]);
  const continued = useMemo(() => {
    let previous: RunPost | undefined;
    return items.map((item) => {
      if (item.notice || item.event.type === "error") {
        previous = undefined;
        return false;
      }
      const post = { author: item.isUser ? "you" : "peko", at: item.event.timestamp, replies: false };
      const joins = continuesRun(previous, post);
      previous = post;
      return joins;
    });
  }, [items]);
  const lastReply = useMemo(() => {
    for (let i = items.length - 1; i >= 0; i--) if (!items[i].notice) return items[i].isUser ? -1 : i;
    return -1;
  }, [items]);

  // The notes on this thread's messages, as in the peko's own chat.
  const notes = useAnnotations(dm);
  const noteAuthor = (address: string) => resolveActor(address, pekos, null, you.name, you.handle);

  const scroller = useRef<HTMLDivElement>(null);
  const { atBottom, stick } = useStickToBottom(scroller, [peko.name, log.isLoading]);
  useEffect(() => {
    const el = scroller.current;
    if (el && atBottom) el.scrollTop = el.scrollHeight;
  }, [items.length, atBottom]);

  /** Send `text` to the peko, about this chat (and `msgId` in it). */
  async function send(text: string, msgId?: string, answers?: Answers): Promise<boolean> {
    if (sending) return false;
    const about = { channelId, ...(msgId && { msgId }) };
    const at = Date.now();
    setSending(true);
    setError(null);
    setWaiting((w) => [...w, { text, at, about }]);
    stick();
    let taken: () => void = () => {};
    const first = new Promise<void>((resolve) => {
      taken = resolve;
    });
    setPhase("thinking");
    const done = principalSendStream(
      peko.name,
      text,
      nextRequestId(),
      (msg) => {
        taken();
        setPhase(phaseOf(msg));
      },
      "local",
      undefined,
      [],
      answers,
      null,
      about,
    );
    try {
      // The peko has it once its turn reports anything; a refusal comes first.
      await Promise.race([first, done]);
    } catch (err) {
      setWaiting((w) => w.filter((x) => x.at !== at));
      setPhase(null);
      setError(engineSentence(err));
      setSending(false);
      return false;
    }
    setSending(false);
    void log.refetch();
    void done
      .catch(() => {
        // A turn that fails later says so in the thread.
      })
      .finally(() => {
        setPhase(null);
        void log.refetch();
      });
    return true;
  }

  async function sendDraft() {
    const text = draft.trim();
    if (!text) return;
    const about = reference;
    if (!(await send(text, about?.msgId))) return;
    setDraft("");
    if (about) {
      onAsked(about.msgId, { name: peko.name, title });
      onDropReference();
    }
  }

  async function react(msgId: string, emoji: string, remove: boolean) {
    try {
      await principalReact(peko.name, "local", dm, msgId, emoji, remove);
      void log.refetch();
    } catch (err) {
      setError(engineSentence(err));
    }
  }

  // The head row's line: what the peko is doing, else that this is yours alone.
  const elsewhere = useAnsweringLine(dm);
  const status = phase ? t(`chat.status.${phase}`) : elsewhere;

  const [menu, setMenu] = useState<{ x: number; y: number } | null>(null);
  function pick(run: () => void) {
    setMenu(null);
    run();
  }

  const isMember = useMemo(() => {
    const ids = new Set(members.map((m) => m.replace(/^principal:(local:)?/, "")));
    return (!!peko.localId && ids.has(peko.localId)) || ids.has(peko.name);
  }, [members, peko]);

  const label = t("chat.panel.open", { name: title });
  const column = (
    <aside
      // Laid over the chat it is a dialog; beside it, a part of the page.
      role={overlay ? "dialog" : undefined}
      aria-modal={overlay ? true : undefined}
      aria-label={label}
      data-testid="peko-panel"
      onClick={(e) => e.stopPropagation()}
      onKeyDown={(e) => {
        if (e.key === "Escape" && !e.defaultPrevented && !menu) {
          e.stopPropagation();
          onClose();
        }
      }}
      className={[
        "flex h-full w-80 shrink-0 flex-col border-l border-line bg-surface-raised",
        overlay ? "shadow-lifted" : "",
      ].join(" ")}
    >
      <div className="flex h-16 shrink-0 items-center gap-3 border-b border-line px-4">
        <PekoAvatar peko={identity} size="md" />
        <div className="min-w-0 flex-1">
          <h2 className="h-section truncate leading-tight">{title}</h2>
          {status ? (
            <p
              role="status"
              className="mt-0.5 flex items-center gap-1.5 truncate text-xs leading-tight text-brand-text"
              data-testid="peko-panel-status"
            >
              <span aria-hidden className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-brand" />
              <span className="truncate">{status}</span>
            </p>
          ) : (
            <p className="mt-0.5 truncate text-xs leading-tight text-fg-subtle">{t("chat.panel.onlyYou")}</p>
          )}
        </div>
        <button
          type="button"
          aria-label={t("chat.message.more")}
          title={t("chat.message.more")}
          aria-haspopup="menu"
          aria-expanded={!!menu}
          data-testid="peko-panel-menu"
          onClick={(e) => {
            const r = e.currentTarget.getBoundingClientRect();
            setMenu((at) => (at ? null : { x: r.right - 224, y: r.bottom + 4 }));
          }}
          className="btn-icon -mr-1.5"
        >
          <MoreHorizontal className="h-4 w-4" />
        </button>
      </div>

      {menu && (
        <ContextMenu at={menu} label={title} onClose={() => setMenu(null)} testId="peko-panel-menu-list">
          {pekos.length > 1 && (
            <>
              <p className="eyebrow px-2.5 pb-1 pt-2">{t("chat.panel.another")}</p>
              {pekos.map((p) => (
                <button
                  key={p.name}
                  type="button"
                  role="menuitemradio"
                  aria-checked={p.name === peko.name}
                  className="menu-item"
                  onClick={() => pick(() => setPekoBeside(channelId, p.name))}
                >
                  <PekoAvatar peko={pekoIdentity(p)} size="xs" />
                  <span className="min-w-0 flex-1 truncate">{pekoTitle(p)}</span>
                  {p.name === peko.name && <Check className="h-4 w-4 shrink-0 text-fg-muted" aria-hidden />}
                </button>
              ))}
              <MenuDivider />
            </>
          )}
          <MenuItem
            onClick={() =>
              pick(() =>
                void navigate({ to: "/chat/$pekoName", params: { pekoName: peko.name }, search: { runtimeId: "local" } }),
              )
            }
          >
            {t("chat.panel.openChat", { name: title })}
          </MenuItem>
          <MenuItem onClick={() => pick(onClose)}>{t("common.close")}</MenuItem>
        </ContextMenu>
      )}

      {isMember ? (
        <p className="shrink-0 border-b border-line px-4 py-3 text-xs leading-relaxed text-fg-muted" data-testid="peko-panel-member">
          {t("chat.panel.member", { name: title })}
        </p>
      ) : (
        <ReadsHere key={`${channelId}:${peko.name}`} channelId={channelId} peko={peko} title={title} person={person} sitIn={sitIn} />
      )}

      <div ref={scroller} className="min-h-0 flex-1 overflow-y-auto px-2 py-3" data-testid="peko-panel-thread">
        <div>
          {log.isLoading ? (
            <div className="space-y-2 px-2" aria-busy="true">
              <div className="skeleton h-4 w-2/3" />
              <div className="skeleton h-4 w-1/2" />
            </div>
          ) : log.isError && !page ? (
            <div className="px-2 text-xs text-fg-muted" role="alert">
              <p>{t("chat.historyFailed", { name: title })}</p>
              <button type="button" className="btn-secondary btn-xs mt-2" onClick={() => void log.refetch()}>
                {t("common.retry")}
              </button>
            </div>
          ) : (
            <>
              {nextCursor && (
                <div className="mb-1 flex justify-center">
                  <button
                    type="button"
                    onClick={() => void seeEarlier()}
                    disabled={loadingOlder}
                    className="btn-secondary btn-xs rounded-full px-3"
                    data-testid="peko-panel-earlier"
                  >
                    {loadingOlder && <Loader2 className="h-3 w-3 animate-spin" />}
                    {t("chat.panel.earlier")}
                  </button>
                </div>
              )}
              {items.length === 0 && (
                <p className="px-2 py-6 text-center text-xs text-fg-subtle">{t("chat.panel.empty", { name: title })}</p>
              )}
              {items.map((item, i) => (
                <Fragment key={item.msgId ?? item.id ?? `${item.event.timestamp ?? ""}#${i}`}>
                  <DayDivider at={item.event.timestamp} previous={items[i - 1]?.event.timestamp} />
                  {item.notice ? (
                    <NoticeLine notice={item.notice} text={item.event.content ?? ""} at={item.event.timestamp} />
                  ) : (
                    <ChatMessage
                      compact
                      item={item}
                      peko={identity}
                      continued={continued[i]}
                      // About another chat of yours: named, and quieter. About this one: as it is.
                      about={
                        item.about && item.about.channelId !== channelId
                          ? { channelId: item.about.channelId, dimmed: true }
                          : undefined
                      }
                      card={cards[i]}
                      onAnswer={
                        cards[i]?.open && !sending
                          ? async (text, answers) => {
                              await send(text, undefined, answers);
                            }
                          : undefined
                      }
                      onPick={i === lastReply && !sending ? (reply) => void send(reply) : undefined}
                      onReact={item.msgId ? (emoji, remove) => void react(item.msgId!, emoji, remove) : undefined}
                      notes={notes.on(item.msgId)}
                      resolveNote={noteAuthor}
                      onRemoveNote={notes.remove}
                      onNote={
                        dm && item.msgId && item.event.type !== "error"
                          ? (text) => notes.add(item.msgId!, text)
                          : undefined
                      }
                    />
                  )}
                </Fragment>
              ))}
            </>
          )}
        </div>
      </div>

      <div className="shrink-0 px-3 pb-3 pt-1">
        {error && (
          <p role="alert" className="mb-1.5 px-1 text-xs text-danger" data-testid="peko-panel-error">
            {error}
          </p>
        )}
        <Composer
          compact
          value={draft}
          onChange={setDraft}
          onSend={() => void sendDraft()}
          busy={sending}
          inputRef={inputRef}
          label={t("chat.panel.placeholder", { name: title })}
          placeholder={t("chat.panel.placeholder", { name: title })}
          inputTestId="peko-panel-input"
          sendTestId="peko-panel-send"
          above={
            reference && (
              <div
                className="mx-1.5 mt-1.5 flex items-center gap-1.5 rounded-lg border border-line bg-surface-raised px-2 py-1 text-xs text-fg-muted"
                data-testid="peko-panel-reference"
              >
                <span className="shrink-0 font-medium text-fg-soft">{reference.author}</span>
                <span className="min-w-0 flex-1 truncate">{quoteText(reference.text, 80)}</span>
                <button
                  type="button"
                  onClick={onDropReference}
                  aria-label={t("chat.panel.dropReference")}
                  title={t("chat.panel.dropReference")}
                  className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-fg-subtle transition-colors hover:bg-surface-sunken hover:text-fg"
                >
                  <X className="h-3.5 w-3.5" />
                </button>
              </div>
            )
          }
        />
      </div>
    </aside>
  );

  if (!overlay) return column;
  return (
    <div
      className="absolute inset-0 z-30 flex animate-fade-in justify-end bg-black/60 backdrop-blur-[2px]"
      onClick={onClose}
      data-testid="peko-panel-backdrop"
    >
      {column}
    </div>
  );
}

/**
 * Whether the peko reads this chat's new messages as they arrive (the
 * engine's "sitting in", runtime ADR-155 D4), and your words for what
 * it does with them. One peko reads a chat at a time: switching this on
 * for another takes over from the one that did.
 */
function ReadsHere({
  channelId,
  peko,
  title,
  person,
  sitIn,
}: {
  channelId: string;
  peko: PrincipalSummary;
  title: string;
  person?: string;
  sitIn: SitInMark | null;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const briefId = useId();
  const hintId = useId();
  const reading = !!sitIn && (sitIn.localId === peko.localId || sitIn.name === peko.name);
  const on: SitInOn = reading && sitIn.on === "all" ? "all" : "others";

  // Your words for this chat, as the engine has them. Asked for again
  // whenever who reads here changes, and not kept between openings.
  const { data: state } = useQuery({
    queryKey: ["channel-sit-in", channelId, sitIn?.localId ?? "", sitIn?.on ?? "off"],
    queryFn: () => channelSitIn(channelId),
    retry: false,
    gcTime: 0,
  });
  const stored = state?.brief ?? "";
  const [brief, setBrief] = useState("");
  useEffect(() => setBrief(stored), [stored]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const changed = brief.trim() !== stored.trim();

  async function set(change: { on: SitInOn | "off"; brief?: string }) {
    if (busy) return;
    setBusy(true);
    setError(null);
    try {
      const result: SitIn = await channelSitInSet(
        channelId,
        change.on === "off" ? { on: "off" } : { principal: peko.name, on: change.on, brief: change.brief ?? null },
      );
      // The header says so now; the next read state says the same.
      noteSitIn(
        channelId,
        result.peko && result.on !== "off"
          ? { localId: result.peko.localId, name: result.peko.name, on: result.on }
          : null,
      );
      qc.setQueryData(
        ["channel-sit-in", channelId, result.peko?.localId ?? "", result.on === "off" ? "off" : result.on],
        result,
      );
      void qc.invalidateQueries({ queryKey: ["read-state"] });
    } catch (err) {
      setError(engineSentence(err));
    } finally {
      setBusy(false);
    }
  }

  const saveBrief = () => {
    if (reading && changed && !busy) void set({ on, brief: brief.trim() });
  };

  return (
    <div className="shrink-0 border-b border-line px-4 py-3" data-testid="peko-panel-reads">
      <label className="flex cursor-pointer items-start gap-2.5">
        <input
          type="checkbox"
          role="switch"
          aria-checked={reading}
          checked={reading}
          disabled={busy}
          aria-describedby={hintId}
          onChange={(e) => void set({ on: e.target.checked ? "others" : "off" })}
          className="mt-0.5 h-4 w-4 shrink-0"
          data-testid="peko-panel-reads-switch"
        />
        <span className="min-w-0">
          <span className="block text-xs font-medium text-fg">{t("chat.panel.reads")}</span>
          <span id={hintId} className="mt-0.5 block text-2xs leading-relaxed text-fg-subtle">
            {t("chat.panel.readsHint", { name: title })}
          </span>
        </span>
      </label>
      {error && (
        <p role="alert" className="mt-2 text-xs text-danger" data-testid="peko-panel-reads-error">
          {error}
        </p>
      )}
      {reading && (
        <div className="mt-3">
          <label htmlFor={briefId} className="field-label mb-1.5 block text-xs">
            {t("chat.sitIn.brief")}
          </label>
          <textarea
            id={briefId}
            rows={2}
            value={brief}
            maxLength={BRIEF_MAX}
            disabled={busy}
            onChange={(e) => setBrief(e.target.value)}
            onBlur={saveBrief}
            placeholder={person ? t("chat.sitIn.exampleDm", { name: person }) : t("chat.sitIn.exampleGroup")}
            className="textarea input-sm"
            data-testid="peko-panel-brief"
          />
          <div className="mt-2 flex items-center justify-between gap-2">
            <button
              type="button"
              role="switch"
              aria-checked={on === "all"}
              disabled={busy}
              onClick={() => void set({ on: on === "all" ? "others" : "all" })}
              className={`btn-ghost btn-xs -ml-2 ${on === "all" ? "text-brand-text" : ""}`}
              data-testid="peko-panel-every"
            >
              {on === "all" && <Check className="h-3 w-3" aria-hidden />}
              {t("chat.panel.everyMessage")}
            </button>
            <button
              type="button"
              disabled={!changed || busy}
              onClick={saveBrief}
              className="btn-secondary btn-xs"
              data-testid="peko-panel-brief-save"
            >
              {busy && <Loader2 className="h-3 w-3 animate-spin" />}
              {t("common.save")}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}
