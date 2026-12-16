import ConversationFiles from "../components/chat/ConversationFiles";
import { DayDivider, ThreadSkeleton } from "../components/chat/DayDivider";
import { Fragment, useState, useRef, useEffect, useLayoutEffect, useMemo, type ReactNode, type KeyboardEvent } from "react";
import { useNavigate, useRouterState } from "@tanstack/react-router";
import { Trans, useTranslation } from "react-i18next";
import {
  usePrincipals,
  usePrincipalSend,
  usePrincipalLog,
  usePrincipalLogWatch,
  usePrincipalApprovals,
  usePekoBrowser,
  usePrincipalSecretRequests,
  usePrincipalTurnChanges,
  useDecideApproval,
  useCallerSubject,
  useYou,
  useYourName,
  newestLogCursor,
  fetchOlderPrincipalLog,
} from "../hooks/usePrincipals";
import { useChannelInfo, useRemoveGroupMember } from "../hooks/useChannels";
import { findPerson, managedHere } from "../lib/channelPeople";
import CreatePrincipalModal from "../components/modals/CreatePrincipalModal";
import { requestMessagePerson, requestPekohubSignIn } from "../lib/pekohubSignIn";
import { usePekohubBundle } from "../hooks/useRuntimes";
import Composer from "../components/chat/Composer";
import ScheduledMessages from "../components/chat/ScheduledMessages";
import { useScheduled } from "../hooks/useScheduled";
import { inputsOf } from "../lib/model-spec";
import {
  MAX_ATTACHMENTS,
  MessageAttachments,
  baseName,
} from "../components/chat/Attachments";
import { PageSendContext } from "../components/chat/pageSend";
import { useFileDrop } from "../hooks/useFileDrop";
import { useStickToBottom } from "../hooks/useStickToBottom";
import { useDraft } from "../hooks/useDraft";
import { useTypeToFocus } from "../hooks/useTypeToFocus";
import JumpToLatest from "../components/chat/JumpToLatest";
import { attachmentStage, pickAttachments } from "../lib/api";
import { usePeople } from "../components/PeopleSection";
import { useModels } from "../hooks/useModels";
import {
  useRemotePeko,
  useRemotePrincipals,
  useUndeliveredMessages,
} from "../hooks/useRemotePrincipals";
import { useNetworkStatus } from "../hooks/useNetwork";
import { useAnsweringLine } from "../hooks/useAnswering";
import { workStatusLine, type WorkPhase } from "../lib/answering";
import PekoAvatar from "../components/peko/PekoAvatar";
import PekoFaceButton from "../components/peko/PekoFaceButton";
import { PersonFaceButton } from "../components/PersonFace";
import SetupPanel from "../components/peko/SetupPanel";
import PrincipalProfileModal from "../components/modals/PrincipalProfileModal";
import PekoProfileModal from "../components/modals/PekoProfileModal";
import ChatSearch from "../components/chat/ChatSearch";
import { useMessageJump } from "../lib/messageJump";
import { channelOf, unreadKey } from "../lib/unread";
import { continuesRun, type RunPost } from "../lib/messageRuns";
import RunTime from "../components/chat/RunTime";
import { openSettings } from "../lib/settingsModal";
import UsageMeter from "../components/peko/UsageMeter";
import { pekoIdentity, pekoTitle, type PekoIdentity } from "../lib/pekoIdentity";
import { messageTime, shownAddress } from "../lib/format";
import type { PrincipalStatusValue } from "../hooks/usePrincipalStatus";
import {
  Loader2,
  MessageCircle,
  X,
  Plus,
  Paperclip,
  Clock,
  AlertTriangle,
  FileClock,
  Play,
} from "lucide-react";
import Markdown from "../components/chat/Markdown";
import NoticeLine from "../components/chat/NoticeLine";
import type {
  Answers,
  ApprovalRequest,
  Ask,
  ChatLogAttachment,
  ChatLogMessage,
  PostNotice,
  RunFailure,
  StreamEvent,
} from "../types";
import QuestionCard from "../components/chat/QuestionCard";
import {
  QuotedLine,
  ReactionChips,
  ReplyingBar,
} from "../components/chat/Reactions";
import { showsQuote, type Reaction } from "../lib/reactions";
import { principalReact } from "../lib/api";
import PekoBrowser from "../components/chat/PekoBrowser";
import SelectionBar from "../components/chat/SelectionBar";
import { useMessageActions } from "../components/chat/MessageActions";
import { MessageNotes, NoteInput } from "../components/chat/MessageNotes";
import { useAnnotations } from "../hooks/useAnnotations";
import { resolveActor, type ActorDisplay } from "../hooks/usePekoDirectory";
import type { Annotation } from "../lib/api";
import ForwardModal from "../components/chat/ForwardModal";
import {
  conversationKey,
  inChatOrder,
  pekoHandle,
  takeForward,
  type PickedMessage,
} from "../lib/pickedMessages";
import { useMessagePicking } from "../hooks/useMessagePicking";
import SecretRequestCards from "../components/chat/SecretRequestCard";
import TurnChangesPanel, { recentTurns } from "../components/chat/TurnChanges";
import { dmCardStates, type CardState } from "../lib/questions";
import { holdsExchange, newSent, type LiveExchange } from "../lib/liveHandoff";
import type { ChatStreamMsg } from "../lib/api";
import { currentLocale, t as translate } from "../i18n";

interface ChatItem {
  event: StreamEvent;
  isUser: boolean;
  /**
   * The thread's own id for the message, and who sent it as the engine
   * names them: present once the thread holds it, which is when it can
   * be picked to export or forward (issue #817).
   */
  id?: string;
  sender?: string;
  /** A message sent while the peko was working, shown after its reply. */
  queued?: boolean;
  /** Files sent with the message. */
  attachments?: ChatLogAttachment[];
  /** Replies the peko suggested with this message (runtime ADR-093). */
  options?: string[];
  /** The post's own id: answers name it, and undelivered ones match it. */
  msgId?: string;
  /** Questions the peko asks with this message (runtime ADR-114). */
  ask?: Ask;
  /** Your answers to an earlier message's questions (runtime ADR-114). */
  answers?: Answers;
  /** The message this one replies to, by `msg_id` (runtime ADR-126). */
  replyTo?: string;
  /** The emoji on the message (runtime ADR-126). */
  reactions?: Reaction[];
  /** Set on a line the runtime wrote in the peko's place: drawn as a notice. */
  notice?: PostNotice;
}

/** The peko a `/chat/<name>` path opens; none for `/` and `/chat`. */
export function pekoNameFromPath(pathname: string): string | undefined {
  const m = /^\/chat\/([^/?#]+)/.exec(pathname);
  if (!m) return undefined;
  try {
    return decodeURIComponent(m[1]);
  } catch {
    return m[1];
  }
}

/** The error a stream ends with when the run was stopped (`peko stop`). */
const STOPPED_BY_USER = "stopped by user";

/** What the live items show: your messages, and replies with text. */
function liveExchange(items: ChatItem[], queued: ChatItem[]): LiveExchange {
  return {
    sent: items.filter((i) => i.isUser).length + queued.length,
    replies: items.filter((i) => !i.isUser && !!i.event.content).length,
  };
}

/**
 * When to read the thread after a reply ends, to hand the live exchange
 * over to it: at once, then again if the read failed or didn't have it.
 */
const HANDOFF_LOOKS_MS = [0, 1000, 3000];

function ChatMessage({
  item,
  peko,
  pekoProfile,
  onRetry,
  onPick,
  onPageSend,
  waitingFor,
  waitsForNetwork,
  card,
  onAnswer,
  quote,
  onJumpToQuote,
  onReply,
  onReact,
  onForward,
  onSelect,
  selecting,
  selection,
  continued = false,
  notes,
  resolveNote,
  onRemoveNote,
  onNote,
}: {
  /** The notes on this message that only you see (runtime ADR-155 D1). */
  notes?: Annotation[];
  /** Who wrote a note: one of your pekos, or you. */
  resolveNote?: (address: string) => ActorDisplay;
  /** Remove one of them. */
  onRemoveNote?: (id: string) => Promise<void>;
  /** Write a note of your own on this message. */
  onNote?: (text: string) => Promise<void>;
  item: ChatItem;
  /**
   * The message continues its author's run (`lib/messageRuns`): no face
   * or name, its time beside it on hover.
   */
  continued?: boolean;
  /** Forward this message by itself. */
  onForward?: () => void;
  /** Start picking messages, with this one (issue #817). */
  onSelect?: () => void;
  /** Messages are being picked: a message's own actions are away. */
  selecting?: boolean;
  /** While picking, on a message that can be picked. */
  selection?: { picked: boolean; onToggle: () => void };
  /**
   * The message this one replies to, when its quote shows (runtime
   * ADR-126 D6): `null` is one this copy does not hold.
   */
  quote?: { author: string; text: string } | null;
  onJumpToQuote?: () => void;
  /** Reply to this message; absent where you can't. */
  onReply?: () => void;
  /** Put an emoji on this message or take yours off. */
  onReact?: (emoji: string, remove: boolean) => void;
  /** The state of this message's question card, if it asks any. */
  card?: CardState;
  /** Present while you may answer this message's card. */
  onAnswer?: (text: string, answers: Answers) => Promise<void> | void;
  /**
   * Set on your message that hasn't reached the peko yet: the computer it
   * waits for (asleep or off), named as it names itself.
   */
  waitingFor?: string;
  /**
   * Runtime ADR-125 D7: it waits because there is no direct link and
   * PekoHub is not used (Direct only): it goes when you are on the same
   * network again.
   */
  waitsForNetwork?: boolean;
  /** The reply's author. */
  peko: PekoIdentity;
  /** Where the reply's author runs; its face opens its profile. */
  pekoProfile?: { name: string; runtimeId: string };
  /** Present on the latest reply: send the message before it again. */
  onRetry?: () => void;
  /**
   * Present while this reply is the thread's latest: send one of its
   * suggested replies as your own message.
   */
  onPick?: (reply: string) => void;
  /**
   * Send what a button in one of this message's pages holds, as your
   * reply to it (runtime ADR-149); absent where you can't.
   */
  onPageSend?: (text: string) => void;
}) {
  const { event, isUser } = item;
  const isError = event.type === "error";
  const { t } = useTranslation();
  const yourName = useYourName();
  const text = event.content ?? "";
  // The field for a note of your own, under the message while you write.
  // You have one on a message: writing again replaces it.
  const [noting, setNoting] = useState(false);
  const editing = noting && !!onNote && !selecting;
  const ownNote = notes?.find((n) => !n.label && resolveNote?.(n.by).isYou);
  // The quick bar on hover, and the menu a right-click opens. Neither
  // while picking, nor on a message still waiting to go.
  const actions = useMessageActions(
    {
      text: text || undefined,
      onRetry,
      onReply,
      onReact: onReact ? (emoji) => onReact(emoji, false) : undefined,
      onForward,
      onSelect,
      onNote: onNote ? () => setNoting(true) : undefined,
    },
    !!item.queued || !!selecting,
  );

  const author = isUser ? yourName : isError ? t("common.error") : peko.name;

  return (
    <div
      // While picking, the whole message is the target; the checkbox is
      // what a keyboard and a screen reader use.
      onClick={selection?.onToggle}
      onContextMenu={actions.onContextMenu}
      data-picked={selection ? selection.picked : undefined}
      className={[
        "group relative flex w-full gap-3 rounded-lg px-3 transition-colors",
        continued ? "py-0.5" : "mt-2 py-1",
        selection?.picked
          ? "bg-brand-soft"
          : actions.menuOpen
            ? "bg-surface-raised"
            : "hover:bg-surface-raised",
        selection ? "cursor-pointer" : "",
        selecting && !selection ? "opacity-50" : "",
      ].join(" ")}
    >
      {selection && (
        <input
          type="checkbox"
          checked={selection.picked}
          onChange={selection.onToggle}
          onClick={(e) => e.stopPropagation()}
          aria-label={t("chat.select.pick", { name: author })}
          className="mt-2.5 h-4 w-4 shrink-0 accent-brand"
        />
      )}
      {continued ? (
        <RunTime at={event.timestamp} />
      ) : (
      <div className="mt-0.5 shrink-0 self-start">
        {isUser ? (
          <PersonFaceButton name={yourName} isYou />
        ) : isError ? (
          <div className="flex h-8 w-8 items-center justify-center rounded-full bg-danger-soft">
            <X className="h-4 w-4 text-danger" />
          </div>
        ) : pekoProfile ? (
          <PekoFaceButton peko={peko} principalName={pekoProfile.name} runtimeId={pekoProfile.runtimeId} />
        ) : (
          <PekoAvatar peko={peko} size="md" />
        )}
      </div>
      )}
      {/* While picking, nothing inside a message acts on its own. */}
      <div className={`min-w-0 flex-1 overflow-hidden ${selecting ? "pointer-events-none" : ""}`}>
        {!continued && (
          <div className="flex items-baseline gap-2">
            <span className="text-sm font-semibold text-fg">{author}</span>
            <span className="text-2xs text-fg-subtle">
              {messageTime(event.timestamp, currentLocale())}
            </span>
          </div>
        )}
        {quote !== undefined && <QuotedLine quoted={quote} onJump={onJumpToQuote} />}
        <div className={`${continued ? "" : "mt-0.5 "}text-sm text-fg`}>
          {isUser ? (
            text && <p className="whitespace-pre-wrap break-words">{text}</p>
          ) : isError ? (
            <p className="whitespace-pre-wrap break-words text-danger">{text}</p>
          ) : (
            // A page may be named in the text or attached.
            <PageSendContext.Provider value={onPageSend ?? null}>
              <Markdown>{text}</Markdown>
              {item.attachments && <MessageAttachments attachments={item.attachments} />}
            </PageSendContext.Provider>
          )}
          {(isUser || isError) && item.attachments && <MessageAttachments attachments={item.attachments} />}
        </div>
        {waitingFor && (
          <p
            className="mt-0.5 flex items-center gap-1 text-2xs text-fg-subtle"
            data-testid="message-waiting"
          >
            <Clock className="h-3 w-3" />
            {waitsForNetwork
              ? t("chat.waitsSameNetwork")
              : t("chat.waitingFor", { name: waitingFor })}
          </p>
        )}
        {notes && notes.length > 0 && resolveNote && (
          <MessageNotes
            // The note you are changing is in the field below.
            notes={editing && ownNote ? notes.filter((n) => n !== ownNote) : notes}
            resolve={resolveNote}
            onRemove={selecting ? undefined : onRemoveNote}
          />
        )}
        {editing && onNote && (
          <NoteInput initial={ownNote?.text} onSave={onNote} onClose={() => setNoting(false)} />
        )}
        {item.ask && card && (
          <QuestionCard
            ask={item.ask}
            msgId={item.msgId}
            open={card.open}
            answered={card.answered}
            onSend={onAnswer}
          />
        )}
        {item.reactions && item.reactions.length > 0 && (
          <ReactionChips
            reactions={item.reactions}
            isMine={(a) => a.startsWith("user:")}
            nameOf={() => peko.name}
            onToggle={onReact ? (emoji, mine) => onReact(emoji, mine) : undefined}
          />
        )}
        {onPick && item.options && item.options.length > 0 && (
          <SuggestedReplies replies={item.options} onPick={onPick} />
        )}
        {/* Floats over the message on hover: it takes no room, so
            messages sit close together. */}
        {actions.bar}
        {actions.menu}
      </div>
    </div>
  );
}

/**
 * Replies the peko suggested (runtime ADR-093), under its latest
 * message. A tap sends the reply's text as your message, exactly as if
 * you typed it; the composer stays free for anything else. Plain
 * outlined pills, unlike the approval card: they decide nothing.
 *
 * They stack on the right, the side your own messages read from, one
 * per line, and ↑/↓ move between them. One is lit at a time, marked and
 * filled: the one the pointer or the keyboard moved to last. When focus
 * is among them, the pointer takes it along, so Enter sends what is lit.
 */
function SuggestedReplies({
  replies,
  onPick,
}: {
  replies: string[];
  onPick: (reply: string) => void;
}) {
  const { t } = useTranslation();
  const [lit, setLit] = useState<number | null>(null);
  const hovered = useRef<number | null>(null);

  function onKeyDown(e: KeyboardEvent<HTMLDivElement>) {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    const buttons = Array.from(e.currentTarget.querySelectorAll("button"));
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (at < 0) return;
    e.preventDefault();
    const step = e.key === "ArrowDown" ? 1 : -1;
    buttons[(at + step + buttons.length) % buttons.length].focus();
  }

  function onPointerMove(i: number, button: HTMLButtonElement) {
    hovered.current = i;
    setLit(i);
    const focused = document.activeElement;
    if (focused !== button && button.parentElement?.contains(focused)) button.focus();
  }

  // The pointer gone, the lit one is where the keyboard left focus, if
  // anywhere here.
  function onPointerLeave(group: HTMLDivElement) {
    hovered.current = null;
    const focused = document.activeElement;
    const at = Array.from(group.querySelectorAll("button")).indexOf(focused as HTMLButtonElement);
    setLit(at >= 0 && focusShown(focused!) ? at : null);
  }

  return (
    <div
      role="group"
      aria-label={t("chat.suggestedReplies")}
      data-testid="suggested-replies"
      onKeyDown={onKeyDown}
      onPointerLeave={(e) => onPointerLeave(e.currentTarget)}
      onBlur={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget)) setLit(hovered.current);
      }}
      // Room for the focus outline: the message column clips what overflows.
      className="mt-3 flex flex-wrap justify-end gap-2 pb-1 pr-1"
    >
      {replies.map((reply, i) => (
        <button
          key={reply}
          type="button"
          onClick={() => onPick(reply)}
          onPointerMove={(e) => onPointerMove(i, e.currentTarget)}
          onFocus={(e) => {
            if (focusShown(e.currentTarget)) setLit(i);
          }}
          data-lit={lit === i || undefined}
          className="chip data-lit:chip-on group/reply relative max-w-[85%]"
        >
          <Play
            aria-hidden="true"
            className="pointer-events-none absolute -left-6 top-1/2 h-3.5 w-3.5 -translate-y-1/2 fill-current text-brand-text opacity-0 transition-opacity duration-150 group-data-lit/reply:opacity-100"
          />
          {reply}
        </button>
      ))}
    </div>
  );
}

/** Focus the keyboard put there; a click focuses a button too, unseen. */
function focusShown(el: Element): boolean {
  try {
    return el.matches(":focus-visible");
  } catch {
    return true;
  }
}

/**
 * Fold the streamed text of one agentic iteration into the reply. A
 * reply is one bubble: a new iteration's text replaces the previous
 * one's (the engine records only the last iteration's text as the
 * reply), so what streams is what the thread keeps.
 */
export function foldReplyText(current: string, delta: string, newIteration: boolean): string {
  return newIteration ? delta : current + delta;
}

/** A short, plain phrase for why a run is waiting or failed. */
export function runFailureLine(failure: RunFailure, now: Date = new Date()): string {
  const reason =
    failure.kind === "peko_limit" ||
    failure.kind === "provider_quota" ||
    failure.kind === "provider_unreachable"
      ? translate(`chat.runFailure.reason.${failure.kind}`)
      : failure.message;
  if (failure.nextAttemptAt) {
    const next = new Date(failure.nextAttemptAt);
    const sameDay = next.toDateString() === now.toDateString();
    const when = next.toLocaleString(currentLocale(), {
      ...(sameDay ? {} : { month: "short", day: "numeric" }),
      hour: "2-digit",
      minute: "2-digit",
    });
    return translate("chat.runFailure.waiting", { reason, when });
  }
  return translate("chat.runFailure.failed", { reason });
}

/** Seconds since `since`, ticking once a second while `live`. */
function useElapsed(since: number | null, live: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!live) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [live]);
  return since === null ? 0 : Math.max(0, Math.floor((now - since) / 1000));
}

/** Who is asking, as the card names them. */
function askerName(request: ApprovalRequest): string {
  const address = shownAddress(request.actor);
  return request.actorName
    ? translate("chat.approval.asker", { name: request.actorName, address })
    : address;
}

/** Requests approved once, never *always*: a task run as you. */
const ONCE_ONLY_KINDS = new Set(["owner_task", "access_change", "access_request", "visitor_budget"]);

/**
 * What is about your account rather than this peko's runs (runtime
 * ADR-111 D6): decided once, in Settings → Devices, not on every chat.
 */
const ACCOUNT_KINDS = new Set(["computer", "owner_change", "key_change", "devices_reset"]);

/**
 * The requests waiting for you, the peko's owner: what someone else
 * asked it to do that its policy left to you. Approve runs exactly
 * that call for them; Always also adds a standing rule to POLICY.md.
 */
function ApprovalCards({
  peko,
  runtimeId,
  requests,
}: {
  peko: string;
  runtimeId: string;
  requests: ApprovalRequest[];
}) {
  const { t } = useTranslation();
  const decide = useDecideApproval();
  const [outcome, setOutcome] = useState<string | null>(null);
  useEffect(() => {
    if (!outcome) return;
    const id = window.setTimeout(() => setOutcome(null), 6000);
    return () => window.clearTimeout(id);
  }, [outcome]);

  async function act(id: string, approve: boolean, always = false) {
    try {
      setOutcome(await decide.mutateAsync({ name: peko, id, approve, always, runtimeId }));
    } catch (err) {
      setOutcome(err instanceof Error ? err.message : String(err));
    }
  }

  if (requests.length === 0 && !outcome) return null;
  return (
    <div className="space-y-2 border-t border-line bg-surface px-5 pt-3" data-testid="approval-cards">
      {requests.map((r) => (
        <div key={r.id} className="rounded-xl border border-warn/25 bg-warn-soft p-3.5 text-sm">
          {r.kind === "access_change" || r.kind === "access_request" ? (
            <>
              <p className="text-fg">
                {r.kind === "access_change"
                  ? t("chat.approval.accessChange", { peko })
                  : t("chat.approval.accessRequest", { peko, name: r.actorName ?? r.actor })}
              </p>
              {/* What changes, in the runtime's words. */}
              <p className="mt-1 text-fg-soft" data-testid="access-summary">
                {r.summary}
              </p>
              {r.reason && (
                <p className="mt-1 text-xs text-fg-muted" data-testid="access-reason">
                  {r.reason}
                </p>
              )}
            </>
          ) : r.kind === "visitor_block" ? (
            <>
              <p className="text-fg">{t("chat.approval.visitorBlock", { peko })}</p>
              {/* Who, for how long, and the peko's reason. */}
              <p className="mt-1 text-fg-soft" data-testid="visitor-block-summary">
                {r.summary}
              </p>
            </>
          ) : r.kind === "visitor_budget" ? (
            <>
              <p className="text-fg">{t("chat.approval.visitorBudget", { peko })}</p>
              {/* Who, what they may spend, and until when. */}
              <p className="mt-1 text-fg-soft" data-testid="visitor-budget-summary">
                {r.summary}
              </p>
            </>
          ) : r.kind === "wake_limit" ? (
            <>
              <p className="text-fg">{t("chat.approval.wakeLimit", { peko })}</p>
              {/* The runtime's reason names the command line; the buttons say it here. */}
              <p className="mt-1 text-fg-soft" data-testid="wake-limit-summary">
                {r.summary}
              </p>
            </>
          ) : r.kind === "owner_task" ? (
            <>
              <p className="text-fg">
                {t("chat.approval.ownerTask", {
                  peko,
                  where: r.reason || t("chat.approval.ownerTaskWhere"),
                })}
              </p>
              <p
                className="mt-2 whitespace-pre-wrap rounded-lg border border-line bg-surface p-2.5 text-xs text-fg"
                data-testid="owner-task-brief"
              >
                {r.summary}
              </p>
            </>
          ) : (
            <>
              <p className="text-fg">
                <Trans
                  i18nKey="chat.approval.toolRequest"
                  values={{ peko }}
                  components={{
                    asker: <span className="font-medium">{askerName(r)}</span>,
                    summary: <span className="font-mono text-xs">{r.summary.replace(/`/g, "")}</span>,
                  }}
                />
              </p>
              {r.reason && <p className="mt-1 text-xs text-fg-muted">{r.reason}</p>}
            </>
          )}
          <div className="mt-2 flex gap-2">
            <button
              type="button"
              disabled={decide.isPending}
              onClick={() => void act(r.id, true, r.kind === "access_request")}
              className="btn-primary btn-sm"
            >
              {r.kind === "access_change"
                ? t("chat.approval.accessConfirm")
                : r.kind === "access_request"
                  ? t("chat.approval.accessAllow")
                  : r.kind === "visitor_budget"
                    ? t("chat.approval.visitorBudgetAllow")
                  : r.kind === "wake_limit"
                ? t("chat.approval.wakeLimitContinue")
                : r.kind === "visitor_block"
                  ? t("chat.approval.visitorBlockKeep")
                  : t("chat.approval.approve")}
            </button>
            {!ONCE_ONLY_KINDS.has(r.kind ?? "") && (
              <button
                type="button"
                disabled={decide.isPending}
                onClick={() => void act(r.id, true, true)}
                title={
                  r.kind === "wake_limit"
                    ? t("chat.approval.wakeLimitNoLimitTitle", { peko })
                    : r.kind === "visitor_block"
                      ? t("chat.approval.visitorBlockForeverTitle")
                      : t("chat.approval.alwaysTitle", { name: r.actorName ?? r.actor })
                }
                className="btn-secondary btn-sm"
              >
                {r.kind === "wake_limit"
                  ? t("chat.approval.wakeLimitNoLimit")
                  : r.kind === "visitor_block"
                    ? t("chat.approval.visitorBlockForever")
                    : t("chat.approval.always")}
              </button>
            )}
            <button
              type="button"
              disabled={decide.isPending}
              onClick={() => void act(r.id, false)}
              className="btn-secondary btn-sm"
            >
              {r.kind === "wake_limit" || r.kind === "visitor_budget"
                ? t("chat.approval.wakeLimitNotNow")
                : r.kind === "visitor_block"
                  ? t("chat.approval.visitorBlockLift")
                  : t("chat.approval.deny")}
            </button>
            {r.kind === "visitor_block" && r.group && (
              <RemoveFromGroup group={r.group} actor={r.actor} />
            )}
          </div>
        </div>
      ))}
      {outcome && <p className="text-xs text-fg-muted">{outcome}</p>}
    </div>
  );
}

/**
 * On a stop's card, when the peko stopped someone in a group you manage
 * from here: take them out of the group too (runtime ADR-133 D11).
 * Stopping and removing are separate; this is the second.
 */
function RemoveFromGroup({ group, actor }: { group: string; actor: string }) {
  const { t } = useTranslation();
  const { data: info } = useChannelInfo(group);
  const remove = useRemoveGroupMember(group);
  if (!managedHere(info)) return null;
  const name = info?.name || group;
  if (remove.isSuccess) {
    return (
      <span className="self-center text-xs text-fg-muted" data-testid="visitor-block-removed">
        {t("chat.approval.visitorBlockRemoved", { group: name })}
      </span>
    );
  }
  const member = findPerson(actor, info?.people);
  if (!member) return null;
  return (
    <span className="flex flex-col">
      <button
        type="button"
        disabled={remove.isPending}
        onClick={() => remove.mutate({ member: member.address })}
        className="btn-secondary btn-sm"
        data-testid="visitor-block-remove"
      >
        {t("chat.approval.visitorBlockRemove", { group: name })}
      </button>
      {remove.error && (
        <span role="alert" className="mt-0.5 text-2xs text-danger">
          {remove.error.message}
        </span>
      )}
    </span>
  );
}

/**
 * Map the runtime-owned chat log directly onto chat bubbles. Each
 * `ChatLogMessage` is one immutable line, so the projection is a
 * flat map — no session-internal `kind` filter, no `role` mapping,
 * no merging across `kind` boundaries. The chat log is the only
 * source of truth for what the user and the principal exchanged.
 *
 * Sender identity: a `user:*` sender renders as a user bubble;
 * anything else (typically `principal:<did>`) renders as the
 * principal's bubble. This matches the runtime's `Subject` tagging
 * and keeps the projection safe even for principal-to-principal
 * exchanges the chat page renders as a single timeline.
 *
 * Exported for unit testing so the mapping stays decoupled from
 * React rendering.
 */
export function chatLogMessagesToChatItems(
  messages: ChatLogMessage[],
): ChatItem[] {
  const out: ChatItem[] = [];
  for (const m of messages) {
    const attachments = m.attachments ?? [];
    if (!m.text && attachments.length === 0) continue;
    const isUser = m.sender.startsWith("user:");
    const options = isUser ? [] : (m.options ?? []);
    const ask = isUser ? undefined : m.ask;
    const answers = isUser ? m.answers : undefined;
    out.push({
      event: {
        type: "chunk",
        content: m.text,
        timestamp: m.timestamp,
      } as StreamEvent,
      isUser,
      id: m.id,
      sender: m.sender,
      ...(m.msgId && { msgId: m.msgId }),
      ...(attachments.length > 0 && { attachments }),
      ...(options.length > 0 && { options }),
      ...(ask && ask.questions.length > 0 && { ask }),
      ...(answers && { answers }),
      ...(m.replyTo && { replyTo: m.replyTo }),
      ...(m.reactions && m.reactions.length > 0 && { reactions: m.reactions }),
      ...(!isUser && m.notice && { notice: m.notice }),
    });
  }
  return out;
}

function PrincipalToolbar({
  peko,
  title,
  runtimeId,
  whose,
  presence,
  usageOn,
  status,
  actions,
  search,
}: {
  peko: PekoIdentity;
  /** What it is called on screen, when not its handle (runtime ADR-142 D7). */
  title?: string;
  runtimeId: string;
  /** Whose it is ("Your peko"): the line under its name. */
  whose: string;
  /** Whether it is online: the dot on its face, here or on another computer. */
  presence?: PrincipalStatusValue;
  /** One of yours on another computer: that computer, which its usage is read from. */
  usageOn?: string;
  /** What it is doing right now; shown in place of whose it is. */
  status?: string | null;
  /** Buttons at the header's end. */
  actions?: ReactNode;
  /** The field that searches this chat's messages. */
  search?: ReactNode;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  // Its name opens its profile card; the meter opens its settings on usage.
  const [profileOpen, setProfileOpen] = useState(false);
  const [usageOpen, setUsageOpen] = useState(false);
  const local = !runtimeId || runtimeId === "local";
  return (
    <div className="flex h-16 shrink-0 select-none items-center justify-between border-b border-line bg-surface px-5">
      <button
        type="button"
        onClick={() => setProfileOpen(true)}
        title={t("peko.remote.profileLabel", { name: peko.name })}
        data-testid="peko-chat-header"
        className="-mx-1.5 flex min-w-0 items-center gap-3 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-surface-sunken"
      >
        <PekoAvatar peko={peko} size="xl" presence={presence} />
        <div className="min-w-0">
          <h3 className="h-section truncate leading-tight">{title ?? peko.name}</h3>
          {status ? (
            <p
              data-testid="peko-status"
              role="status"
              className="flex items-center gap-1.5 mt-0.5 truncate text-xs leading-tight text-brand-text"
            >
              <span aria-hidden className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-brand" />
              <span className="truncate tabular-nums">{status}</span>
            </p>
          ) : (
            <p className="mt-0.5 truncate text-xs leading-tight text-fg-muted">
              {whose}
            </p>
          )}
        </div>
      </button>
      <div className="flex shrink-0 items-center gap-2">
        {local && (
          <UsageMeter
            name={peko.name}
            onOpen={() => setUsageOpen(true)}
            onSeeAll={() => openSettings("usage")}
          />
        )}
        {!local && usageOn && <UsageMeter name={peko.name} runtimeId={runtimeId} header setOn={usageOn} />}
        {actions && <div className="flex items-center gap-1">{actions}</div>}
        {search}
      </div>
      <PekoProfileModal
        open={profileOpen}
        principalName={peko.name}
        runtimeId={runtimeId}
        onClose={() => setProfileOpen(false)}
        onRemoved={() => navigate({ to: "/chat", replace: true })}
      />
      <PrincipalProfileModal
        open={usageOpen}
        focus="usage"
        principalName={peko.name}
        onClose={() => setUsageOpen(false)}
        onRemoved={() => navigate({ to: "/chat", replace: true })}
      />
    </div>
  );
}

/**
 * Principal chat surface.
 *
 * The principal sends through `principal_send_stream` IPC. There is no
 * external session concept (ADR-042): the runtime allocates a session
 * id per principal on first send and persists the streamed exchange
 * as a single thread. The `history` route (`peko log <PRINCIPAL>`)
 * reads it back via `principal_log` with the privacy gate.
 */
export default function Chat() {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const routerState = useRouterState();
  // The whole URL's search, not one route match's: this page renders at
  // the `/chat` level (`routes/chat.tsx`), where `runtimeId` and `say` —
  // declared by the child `/chat/$pekoName` — would read as absent, and a
  // peko on another computer would bounce back to `/chat` as a missing
  // local one.
  const search = routerState.location.search as Record<string, string | undefined>;
  const pathname = routerState.location.pathname;
  const [createOpen, setCreateOpen] = useState(false);
  // A fresh computer with no peko of its own: point to signing in, which
  // brings the person's pekos on their other computers here.
  const { data: hubBundle } = usePekohubBundle();
  const signedInToHub = hubBundle !== null && hubBundle !== undefined;

  const runtimeId = search.runtimeId ?? "local";

  const {
    data: principals,
    isLoading,
    isError: principalsFailed,
    error: principalsError,
    isFetching: principalsFetching,
    refetch: refetchPrincipals,
  } = usePrincipals();

  // The peko comes from the same place as `runtimeId`: the URL. The
  // route's params lag it while a navigation settles, and the two mixed
  // named a peko that isn't there — the old peko's name on the new
  // peko's runtime — so leaving a peko on another computer for one of
  // this computer's bounced back on a phantom chat, and took two clicks.
  const principalName = pekoNameFromPath(pathname);

  const selectedPrincipal = principalName ?? principals?.[0]?.name ?? "";
  // A peko on another runtime, reached through a hub: its face comes
  // from the hub's record, and the header names its owner.
  const remote = useRemotePeko(runtimeId, selectedPrincipal);
  const remotePeko = remote.record;
  const { data: remotePrincipals } = useRemotePrincipals();
  const localFace = useMemo(
    () =>
      pekoIdentity(
        principals?.find((p) => p.name === selectedPrincipal) ?? { name: selectedPrincipal },
      ),
    [principals, selectedPrincipal],
  );
  const pekoFace = remotePeko ? remote.identity : localFace;
  const localPeko = principals?.find((p) => p.name === selectedPrincipal);
  const pekoShownAs = remotePeko ? remote.title : localPeko ? pekoTitle(localPeko) : undefined;

  const sendMut = usePrincipalSend();
  const callerSubject = useCallerSubject();
  // ADR-042: scope the chat-history read to the caller's peer thread so
  // the desktop shows only the conversation between `selectedPrincipal`
  // and the active user. The runtime enforces ownership / Chat grants;
  // if the caller is the owner it returns the merged thread, otherwise
  // just the caller's own thread.
  const logQuery = usePrincipalLog(selectedPrincipal || undefined, callerSubject, runtimeId);
  const logData = logQuery.data;
  // Runtime ADR-140: what the peko is doing in this conversation, as its
  // engine tells it. It covers what this window is not streaming: a peko
  // on another computer, and a turn started somewhere else.
  const answeringLine = useAnsweringLine(logData?.channel);
  // Runtime ADR-155: the notes on this chat's messages that only you
  // see, as in any conversation of yours. A peko on this computer only:
  // notes are kept by this computer's engine.
  const notes = useAnnotations(runtimeId === "local" ? logData?.channel : undefined);

  // New DM rows (replies to queued messages, cron posts, approval
  // requests, stop markers) refresh the thread while it is open.
  // It starts once the thread has loaded (or failed to — a new peko
  // has no thread yet), from the newest row already shown.
  const logWatch = usePrincipalLogWatch(
    selectedPrincipal || undefined,
    callerSubject,
    runtimeId,
    logQuery.isSuccess || logQuery.isError ? newestLogCursor(logData?.messages) : undefined,
  );

  // A local peko that no longer exists (removed here or elsewhere):
  // leave its address instead of showing a stale thread. The cached
  // list is the authority: removing and creating update it at once, so
  // this does not wait for a refetch (which a busy engine can hold up).
  const missingLocalPeko =
    runtimeId === "local" &&
    !!principalName &&
    !!principals &&
    !principals.some((p) => p.name === principalName);
  // The same for a peko on another computer that is no longer saved
  // (taken off the list, or gone from your account): its chat would open
  // empty, with nothing to answer it.
  const missingRemotePeko =
    runtimeId !== "local" && !!principalName && !!remotePrincipals && !remotePeko;
  const missingPeko = missingLocalPeko || missingRemotePeko;
  useEffect(() => {
    if (missingPeko) navigate({ to: "/chat", replace: true });
  }, [missingPeko, navigate]);

  useEffect(() => {
    if ((pathname === "/" || pathname === "/chat") && selectedPrincipal) {
      navigate({
        to: "/chat/$pekoName",
        params: { pekoName: selectedPrincipal },
        search: { runtimeId },
      });
    }
  }, [pathname, selectedPrincipal, navigate, runtimeId]);

  // With no peko to open, the app opens on a chat with a person, if you
  // have one: it is a messenger then, and nothing asks for a peko.
  const people = usePeople("");
  const firstPerson =
    (pathname === "/" || pathname === "/chat") &&
    !!principals &&
    principals.length === 0 &&
    !!remotePrincipals &&
    remotePrincipals.length === 0
      ? people[0]?.channelId
      : undefined;
  useEffect(() => {
    if (!firstPerson) return;
    navigate({
      to: "/people/$channelId",
      params: { channelId: firstPerson },
      search: { runtimeId: "local" },
      replace: true,
    });
  }, [firstPerson, navigate]);

  // Each chat keeps its own unsent text, across switches and restarts.
  const [input, setInput] = useDraft(
    selectedPrincipal ? `chat:${runtimeId ?? "local"}:${selectedPrincipal}` : null,
  );
  // The message you are replying to (runtime ADR-126 D6).
  const [replying, setReplying] = useState<{ msgId: string; author: string; text: string } | null>(null);
  const [reactError, setReactError] = useState<string | null>(null);
  // The messages being picked to export or forward, by id; `null` while
  // none are being picked (issue #817). A chat's picks end with the chat.
  const picking = useMessagePicking(`${runtimeId}/${selectedPrincipal}`);
  const picked = picking.picked;
  const carried = picking.carried;
  // Files going with the next message (paths on this computer).
  const [pendingFiles, setPendingFiles] = useState<string[]>([]);
  // The engine reads attachments from this computer; a peko on another
  // computer gets them through PekoHub (runtime ADR-094: at most 10 MB a
  // file and 25 MB a message — the runtime says so when a file is over).
  const canAttach = !!selectedPrincipal && (runtimeId === "local" || !!remotePeko);
  function addFiles(paths: string[]) {
    setPendingFiles((prev) =>
      [...prev, ...paths.filter((p) => !prev.includes(p))].slice(0, MAX_ATTACHMENTS),
    );
  }
  const dragging = useFileDrop(canAttach, addFiles);
  async function pasteFiles(files: File[]) {
    try {
      addFiles(await Promise.all(files.map(attachmentStage)));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }
  async function chooseFiles() {
    try {
      addFiles(await pickAttachments());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  }
  // `chatItems` holds live items (sends + streamed chunks) added during
  // the current session. Historical messages from `principal_log` are
  // merged in `displayItems` below so they survive principal switches
  // and don't clobber in-flight streaming.
  const [chatItems, setChatItems] = useState<ChatItem[]>([]);
  // Messages sent while the peko is busy, shown after the live reply.
  const [queuedItems, setQueuedItems] = useState<ChatItem[]>([]);
  // Number of sends still waiting on the runtime. Only one of them is
  // ever streaming; the rest settle as `queued`.
  const [activeSends, setActiveSends] = useState(0);
  const activeSendsRef = useRef(0);
  const isStreaming = activeSends > 0;
  // When the peko started on the message it is working on.
  const [workStartedAt, setWorkStartedAt] = useState<number | null>(null);
  const workingSecs = useElapsed(workStartedAt, isStreaming);
  const { data: models } = useModels();
  // A peko of yours on another computer runs on that computer's models
  // (runtime ADR-097); other people's pekos offer no pick.
  const ownRemote = runtimeId !== "local" && !!remotePeko?.fromAccount;
  // A peko on another computer works only while that computer is on: say
  // so while it is offline, and mark what you sent that hasn't reached it.
  const hostLabel = remotePeko?.runtimeName || t("chat.pekosComputer", { name: pekoFace.name });
  const hostOffline = !!remotePeko && remote.status.data?.status === "offline";
  // Runtime ADR-125 D7: in Direct only (here or there), a message to a
  // computer on another network waits for a link.
  // The host is known here by its name on PekoHub, which its device-list
  // entry carries too.
  const { data: network } = useNetworkStatus(!!remotePeko);
  const hostWaits =
    !!remotePeko &&
    (network?.connection === "direct" ||
      !!network?.peers.some(
        (p) => p.path === "waiting" && !!p.name && p.name === remotePeko.runtimeName,
      ));
  const undelivered = useUndeliveredMessages(
    runtimeId,
    selectedPrincipal,
    !!remotePeko,
    hostOffline || !!hostWaits,
  );
  const waiting = useMemo(() => new Set(undelivered.data ?? []), [undelivered.data]);
  // A peko answers on its preferred model (its usage settings); a
  // message names a model only here, as a stand-in for one that is
  // unset or gone: the first model this computer has on.
  const preferredModel =
    runtimeId === "local"
      ? (principals?.find((p) => p.name === selectedPrincipal)?.preferredModelId ?? null)
      : null;
  const enabledModels = runtimeId === "local" ? (models ?? []).filter((m) => m.enabled) : [];
  const answeringModel =
    preferredModel && enabledModels.some((m) => m.id === preferredModel)
      ? preferredModel
      : (enabledModels[0]?.id ?? null);
  const overrideModel = answeringModel !== preferredModel ? answeringModel : null;
  // A voice message is an audio file: say so when the model answering
  // is known not to listen. A model nothing is recorded about may.
  const shownSpec =
    runtimeId === "local" ? models?.find((m) => m.id === answeringModel)?.spec : undefined;
  const voiceOff =
    shownSpec && !inputsOf(shownSpec).audio ? t("chat.voice.modelCantListen") : undefined;
  // This computer's engine keeps scheduled messages, for its own pekos.
  const scheduleTarget = useMemo(
    () =>
      runtimeId === "local" && !remotePeko && selectedPrincipal
        ? ({ kind: "peko", name: selectedPrincipal } as const)
        : null,
    [runtimeId, remotePeko, selectedPrincipal],
  );
  const scheduled = useScheduled(scheduleTarget);
  // How the peko works — its thoughts, tool calls, steps — stays inside
  // it; the chat shows only what it is doing, in a word beside its
  // picture: thinking, working (a tool is running) or writing (the
  // reply's text is arriving). `newIterationRef` makes the next step's
  // text replace the reply's instead of adding to it.
  const [phase, setPhase] = useState<WorkPhase>("thinking");
  const newIterationRef = useRef(false);
  const [error, setError] = useState<string | null>(null);
  const scrollRef = useRef<HTMLDivElement>(null);
  // Messages older than the latest page, loaded on demand (oldest
  // first), and the cursor for the next older page.
  const [older, setOlder] = useState<ChatLogMessage[]>([]);
  const [olderCursor, setOlderCursor] = useState<string | null | undefined>(undefined);
  const [loadingOlder, setLoadingOlder] = useState(false);
  // Keeps the view on the same message while older ones are added above.
  const scrollAnchorRef = useRef<number | null>(null);

  // The thread's rows when the live items began (their ids), to tell the
  // exchange's own rows when the thread is read again; null with no live
  // items. `withoutReply` lets them go once the thread holds your
  // messages alone (a reply it never got). `liveGenRef` moves on when the
  // chat changes or closes, which ends a handoff still waiting.
  const [liveBefore, setLiveBefore] = useState<Set<string> | null>(null);
  const [withoutReply, setWithoutReply] = useState(false);
  const liveGenRef = useRef(0);
  const liveRef = useRef({ chatItems, queuedItems, liveBefore });
  liveRef.current = { chatItems, queuedItems, liveBefore };
  useEffect(
    () => () => {
      liveGenRef.current += 1;
    },
    [],
  );

  // Reset live items when the selected principal changes; the historical
  // half is re-derived from `logData` in the `displayItems` memo.
  useEffect(() => {
    setLiveBefore(null);
    setWithoutReply(false);
    liveGenRef.current += 1;
    setChatItems([]);
    setQueuedItems([]);
    setPendingFiles([]);
    setError(null);
    setOlder([]);
    setOlderCursor(undefined);
    // A reply started in another chat points at that chat's message.
    setReplying(null);
  }, [selectedPrincipal, runtimeId]);

  // Until an older page is loaded, the next one starts where the
  // latest page ends.
  const nextOlderCursor = olderCursor === undefined ? (logData?.nextCursor ?? null) : olderCursor;

  async function loadOlder() {
    if (!nextOlderCursor || loadingOlder || !selectedPrincipal) return;
    setLoadingOlder(true);
    try {
      const page = await fetchOlderPrincipalLog({
        name: selectedPrincipal,
        peer: callerSubject,
        cursor: nextOlderCursor,
        runtimeId,
      });
      scrollAnchorRef.current = scrollRef.current
        ? scrollRef.current.scrollHeight - scrollRef.current.scrollTop
        : null;
      setOlder((prev) => [...page.messages, ...prev]);
      setOlderCursor(page.hasMore ? (page.nextCursor ?? null) : null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingOlder(false);
    }
  }

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (el && scrollAnchorRef.current !== null) {
      el.scrollTop = el.scrollHeight - scrollAnchorRef.current;
      scrollAnchorRef.current = null;
    }
  }, [older]);

  // Keep the newest message in view as the thread grows (a streamed
  // reply, a thumbnail loading) or the composer takes another line —
  // unless you have scrolled up to read, when a button brings you back.
  // A chat opens at its newest message; re-bind when the message list
  // replaces the empty state.
  const hasMessages = (logData?.messages?.length ?? 0) + chatItems.length > 0;
  const { atBottom, stick } = useStickToBottom(scrollRef, [selectedPrincipal, runtimeId, hasMessages]);

  // The composer has the focus when a chat opens and when you pick a
  // message to reply to, so you can start typing at once.
  const composerRef = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    composerRef.current?.focus();
  }, [selectedPrincipal, replying]);
  // Typing on the page (after clicking a message, say) goes there too.
  useTypeToFocus(composerRef, scrollRef);

  // What shows below the messages (a run's failure, an error) is in view
  // too when you are at the bottom; reading further up, nothing moves.
  useEffect(() => {
    const el = scrollRef.current;
    if (el && atBottom) el.scrollTop = el.scrollHeight;
  }, [chatItems, queuedItems, isStreaming, logData, error, atBottom]);

  // Map the runtime's chat log directly onto chat bubbles. The
  // chat log is the only consumer-visible source of truth — no
  // session internals (tool calls, thinking, compactions) leak
  // into this view because the runtime doesn't expose them on the
  // `principal_log` IPC anymore. Empty messages are filtered so
  // a streamed reply that collapses to "" doesn't render a blank
  // bubble.
  const historyItems = useMemo<ChatItem[]>(() => {
    const latest = logData?.messages ?? [];
    const seen = new Set(latest.map((m) => m.id));
    return chatLogMessagesToChatItems([...older.filter((m) => !seen.has(m.id)), ...latest]);
  }, [logData, older]);

  /** Send what's in the composer. */
  function handleSend() {
    const message = input.trim();
    const files = pendingFiles;
    if (!message && files.length === 0) return;
    setInput("");
    setPendingFiles([]);
    const replyTo = replying?.msgId;
    setReplying(null);
    void sendText(message, files, undefined, replyTo);
  }

  /** Keep what's in the composer for the engine to send at `at`. */
  async function handleSchedule(at: Date) {
    const message = input.trim();
    const files = pendingFiles;
    if (!message && files.length === 0) return;
    setError(null);
    try {
      await scheduled.add.mutateAsync({
        text: message,
        deliverAt: at,
        attachments: files,
        model: overrideModel,
        replyTo: replying?.msgId,
      });
      setInput("");
      setPendingFiles([]);
      setReplying(null);
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      setError(t("chat.schedule.failed", { reason }));
    }
  }

  /** Put `emoji` on a message of this thread, or take yours off. */
  async function react(msgId: string, emoji: string, remove: boolean) {
    setReactError(null);
    try {
      await principalReact(selectedPrincipal, runtimeId, logData?.channel, msgId, emoji, remove);
      await logQuery.refetch();
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      setReactError(t("chat.message.reactFailed", { reason }));
    }
  }

  /**
   * Send `message` to the peko, streaming its reply — from the
   * composer, or again from a message's Retry.
   */
  async function sendText(message: string, files: string[] = [], answers?: Answers, replyTo?: string) {
    if ((!message && files.length === 0) || !selectedPrincipal) return;
    setError(null);
    // What you send, and the reply, are followed from the bottom.
    stick();
    const shown = (logData?.messages ?? []).map((m) => m.id);
    setLiveBefore((prev) => prev ?? new Set(shown));
    setWithoutReply(false);

    const userItem: ChatItem = {
      event: { type: "chunk", content: message, timestamp: Date.now().toString() },
      isUser: true,
      ...(replyTo && { replyTo }),
      // Shown from the original paths until the thread has the
      // engine's copies.
      ...(files.length > 0 && {
        attachments: files.map((path) => ({
          name: baseName(path),
          path,
          mime: "",
          size: 0,
        })),
      }),
    };
    // A message sent while the peko works reaches it at once (the
    // runtime hands it to the running turn, which reads it next). Show
    // it after the live reply until the thread refetches.
    const sentWhileBusy = activeSendsRef.current > 0;
    if (sentWhileBusy) {
      setQueuedItems((prev) => [...prev, { ...userItem, queued: true }]);
    } else {
      setChatItems((prev) => [...prev, userItem]);
      newIterationRef.current = false;
      setPhase("thinking");
      setWorkStartedAt(Date.now());
    }
    activeSendsRef.current += 1;
    setActiveSends(activeSendsRef.current);
    // The stream renders this reply itself; the log watch waits.
    logWatch.pausedRef.current = true;

    // A send made while busy can still start a run of its own if the
    // previous turn finished in between; promote it on its first event.
    let promoted = !sentWhileBusy;
    const promote = () => {
      if (promoted) return;
      promoted = true;
      setQueuedItems((prev) => prev.filter((q) => q.event !== userItem.event));
      setChatItems((prev) => [...prev, userItem]);
      newIterationRef.current = false;
      setWorkStartedAt(Date.now());
    };

    try {
      await sendMut.mutateAsync({
        name: selectedPrincipal,
        message,
        runtimeId,
        overrideModel: overrideModel ?? undefined,
        attachments: files,
        answers,
        replyTo,
        onEvent: (msg: ChatStreamMsg) => {
          if (msg.kind === "queued" || msg.kind === "runSummary") return;
          promote();
          // Thinking and tool calls are the peko's own business: only
          // that they are happening shows.
          if (msg.kind === "thinking" || msg.kind === "toolEnd") {
            setPhase("thinking");
            return;
          }
          if (msg.kind === "toolStart") {
            setPhase("working");
            return;
          }
          if (msg.kind === "iteration") {
            // A new step: its text becomes the reply.
            newIterationRef.current = true;
            setPhase("thinking");
            return;
          }
          setPhase("writing");
          const delta = msg.delta;
          const newIteration = newIterationRef.current;
          newIterationRef.current = false;
          setChatItems((prev) => {
            const last = prev[prev.length - 1];
            if (last && !last.isUser && last.event.type === "chunk") {
              const updated = [...prev];
              updated[updated.length - 1] = {
                event: {
                  ...last.event,
                  content: foldReplyText(last.event.content ?? "", delta, newIteration),
                },
                isUser: false,
              };
              return updated;
            }
            return [
              ...prev,
              {
                event: { type: "chunk", content: delta, timestamp: Date.now().toString() },
                isUser: false,
              },
            ];
          });
        },
      });
    } catch (err) {
      const text = err instanceof Error ? err.message : String(err);
      // A stop (`peko stop`) is not an error.
      if (!text.includes(STOPPED_BY_USER)) setError(text);
    } finally {
      activeSendsRef.current -= 1;
      setActiveSends(activeSendsRef.current);
      if (activeSendsRef.current === 0) {
        setPhase("thinking");
        setWorkStartedAt(null);
        newIterationRef.current = false;
        logWatch.pausedRef.current = false;
        await handOffLive();
      }
    }
  }

  /**
   * The DM channel is the record: read it once the reply ends, and the
   * live copies go when the thread on screen holds their exchange
   * (`handedOff` below). A read that fails, or comes back from before the
   * exchange was written, leaves them up and looks again shortly (issue
   * #778): the exchange must never vanish from both.
   */
  async function handOffLive() {
    const gen = liveGenRef.current;
    const ended = () => gen !== liveGenRef.current || activeSendsRef.current > 0;
    let last = { holdsSent: false, failed: true };
    for (const wait of HANDOFF_LOOKS_MS) {
      if (wait > 0) await new Promise((resolve) => window.setTimeout(resolve, wait));
      if (ended()) return;
      await logWatch.flush();
      if (ended()) return;
      const { page, failed } = logWatch.read();
      const { chatItems: items, queuedItems: queued, liveBefore: shown } = liveRef.current;
      const before = shown ?? new Set<string>();
      const live = liveExchange(items, queued);
      if (!failed && holdsExchange(page?.messages, before, live)) return;
      last = { holdsSent: newSent(page?.messages, before) >= live.sent, failed };
    }
    // A reply the record never got (a stopped run) can't be waited for:
    // once the thread holds your messages, it is the record.
    if (!last.failed && last.holdsSent) setWithoutReply(true);
  }

  // A first message handed over by onboarding (`?say=`): send it once,
  // then drop it from the URL so a reload doesn't send it again.
  const firstMessageSent = useRef(false);
  const say = search.say;
  useEffect(() => {
    if (!say || firstMessageSent.current || !selectedPrincipal || !principalName) return;
    firstMessageSent.current = true;
    navigate({
      to: "/chat/$pekoName",
      params: { pekoName: selectedPrincipal },
      search: { runtimeId: search.runtimeId },
      replace: true,
    });
    void sendText(say);
    // sendText reads current state; run once per arrival.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [say, selectedPrincipal, principalName]);

  // Messages forwarded here from another chat (issue #817): sent once
  // this thread has been read, like anything you send, so they and the
  // peko's answer show here as they happen.
  const threadRead = logQuery.isSuccess || logQuery.isError;
  useEffect(() => {
    if (!selectedPrincipal || !principalName || !threadRead) return;
    const parts = takeForward(selectedPrincipal, runtimeId);
    if (!parts) return;
    for (const part of parts) void sendText(part.text, part.attachments);
    // sendText reads current state; run once per arrival.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [selectedPrincipal, principalName, runtimeId, threadRead]);

  // Requests someone else made that wait for you, the owner. The
  // peko's notice lands in this thread, so a new row refetches them.
  // One of yours on another computer is asked through its host.
  const ownsApprovals = runtimeId === "local" || ownRemote;
  const approvals = usePrincipalApprovals(
    selectedPrincipal || undefined,
    ownsApprovals,
    runtimeId,
  );
  const refetchApprovals = approvals.refetch;
  useEffect(() => {
    if (ownsApprovals && selectedPrincipal) void refetchApprovals();
  }, [logData, ownsApprovals, selectedPrincipal, refetchApprovals]);

  // Secrets the peko asked you for (runtime ADR-116): only a peko on this
  // computer, since a secret is never sent through PekoHub.
  const ownsSecrets = runtimeId === "local";
  const secretRequests = usePrincipalSecretRequests(selectedPrincipal || undefined, ownsSecrets);
  const refetchSecrets = secretRequests.refetch;
  useEffect(() => {
    if (ownsSecrets && selectedPrincipal) void refetchSecrets();
  }, [logData, ownsSecrets, selectedPrincipal, refetchSecrets]);

  // The peko's browser (runtime ADR-119): yours on this computer, or on
  // another of your computers through its host.
  const pekoBrowser = usePekoBrowser(selectedPrincipal || undefined, runtimeId, ownsApprovals);
  const refetchBrowser = pekoBrowser.refetch;
  useEffect(() => {
    if (ownsApprovals && selectedPrincipal && !isStreaming) void refetchBrowser();
  }, [logData, ownsApprovals, selectedPrincipal, isStreaming, refetchBrowser]);

  // What the peko's last turns here changed in your files (runtime
  // ADR-117), to undo: a peko on this computer only. Shown when asked
  // for from the header, not as a card after every change (issue #774).
  const turnChanges = usePrincipalTurnChanges(selectedPrincipal || undefined, ownsSecrets);
  const refetchTurnChanges = turnChanges.refetch;
  useEffect(() => {
    if (ownsSecrets && selectedPrincipal && !isStreaming) void refetchTurnChanges();
  }, [logData, ownsSecrets, selectedPrincipal, isStreaming, refetchTurnChanges]);
  const [changesOpen, setChangesOpen] = useState(false);
  useEffect(() => setChangesOpen(false), [selectedPrincipal, runtimeId]);
  const changedTurns = ownsSecrets ? (turnChanges.data ?? []) : [];
  const hasRecentChanges = recentTurns(changedTurns).length > 0;

  // Why the last run here didn't go through, shown beside the thread.
  const runFailure = !isStreaming ? (logData?.runFailure ?? null) : null;

  // The live items give way in the same render the thread shows their
  // exchange: never both copies, never neither.
  const liveNow = liveExchange(chatItems, queuedItems);
  const handedOff =
    !isStreaming &&
    liveBefore !== null &&
    holdsExchange(logData?.messages, liveBefore, withoutReply ? { ...liveNow, replies: 0 } : liveNow);
  useEffect(() => {
    if (!handedOff) return;
    setChatItems([]);
    setQueuedItems([]);
    setLiveBefore(null);
    setWithoutReply(false);
  }, [handedOff]);
  const displayItems = useMemo(
    () => (handedOff ? historyItems : [...historyItems, ...chatItems]),
    [handedOff, historyItems, chatItems],
  );
  const shownQueued = handedOff ? [] : queuedItems;
  const lastUserIdx = useMemo(() => {
    for (let i = displayItems.length - 1; i >= 0; i--) if (displayItems[i].isUser) return i;
    return -1;
  }, [displayItems]);
  // Retry sits on the latest reply and re-sends the message before it.
  const retryIdx =
    lastUserIdx >= 0 && lastUserIdx < displayItems.length - 1 ? displayItems.length - 1 : -1;
  const retryText = lastUserIdx >= 0 ? (displayItems[lastUserIdx].event.content ?? "").trim() : "";
  // Suggested replies show only on the thread's latest message, and only
  // while nothing is in flight: once anyone says anything, they're gone.
  const pickIdx =
    !isStreaming && queuedItems.length === 0 && displayItems.length > 0
      ? displayItems.length - 1
      : -1;
  // Question cards (runtime ADR-114) stay open past the peko's other
  // messages, until answered, replaced, or you write again.
  const cardStates = useMemo(() => dmCardStates(displayItems), [displayItems]);
  // Runtime ADR-126 D6: each message by id, for the quote above a reply.
  const byMsgId = useMemo(() => {
    const map = new Map<string, ChatItem>();
    for (const item of displayItems) if (item.msgId) map.set(item.msgId, item);
    return map;
  }, [displayItems]);
  const you = useYou();
  const yourName = you.name;
  // Who wrote a note: one of your pekos on this computer, or you.
  const noteAuthor = (address: string) => resolveActor(address, principals ?? [], null, you.name, you.handle);
  // What is picked, as the thread shows it now and in its order: each
  // message with its sender, time, whole text and files.
  // A peko has no handle of its own: it goes by its owner's and its name.
  const pekoOwnHandle = pekoHandle(
    remotePeko ? remotePeko.owner : you.handle,
    remotePeko?.principalName ?? selectedPrincipal,
  );
  const pickedMessages = useMemo<PickedMessage[]>(() => {
    if (!carried || carried.size === 0) return [];
    const pickable = displayItems.filter((i): i is ChatItem & { id: string } => !!i.id);
    return inChatOrder(pickable, carried).map((i) => ({
      id: i.id,
      sender: i.sender ?? "",
      name: i.isUser ? you.name : pekoFace.name,
      handle: i.isUser ? you.handle : pekoOwnHandle,
      timestamp: i.event.timestamp ?? "",
      text: i.event.content ?? "",
      attachments: i.attachments ?? [],
    }));
  }, [carried, displayItems, you.name, you.handle, pekoFace.name, pekoOwnHandle]);
  function quoteOf(idx: number): { author: string; text: string } | null | undefined {
    const item = displayItems[idx];
    if (!showsQuote(item.replyTo, displayItems[idx - 1]?.msgId)) return undefined;
    const quoted = byMsgId.get(item.replyTo!);
    if (!quoted) return null;
    return { author: quoted.isUser ? yourName : pekoFace.name, text: quoted.event.content ?? "" };
  }
  // Which messages continue their author's run (`lib/messageRuns`): you
  // or the peko; an error or a notice stands alone. Messages waiting to
  // go carry on from the thread.
  const runs = (() => {
    const shown: boolean[] = [];
    const queued: boolean[] = [];
    let previous: RunPost | undefined;
    const step = (item: ChatItem, replies: boolean) => {
      if (item.notice || item.event.type === "error") {
        previous = undefined;
        return false;
      }
      const post = { author: item.isUser ? "you" : "peko", at: item.event.timestamp, replies };
      const joins = continuesRun(previous, post);
      previous = post;
      return joins;
    };
    displayItems.forEach((item, idx) => shown.push(step(item, quoteOf(idx) !== undefined)));
    shownQueued.forEach((item) => queued.push(step(item, false)));
    return { shown, queued };
  })();
  // A quoted message or a search result: go to it, loading back to it if needed.
  const jump = useMessageJump(!!nextOlderCursor, loadOlder);
  function jumpTo(msgId: string) {
    void jump(msgId);
  }
  // The chat with a peko of this computer is searched whole by the engine;
  // one on another computer, in what is loaded.
  const searchChannel = remotePeko ? undefined : channelOf(selectedPrincipal);
  const files = useMemo(() => displayItems.flatMap(item => item.attachments?.length
    ? [{ msgId: item.msgId, at: item.event.timestamp, attachments: item.attachments }]
    : [],
  ), [displayItems]);
  const searchLoaded = useMemo(
    () =>
      displayItems.flatMap((i) =>
        i.event.content
          ? [{ msgId: i.msgId, author: i.sender ?? "", text: i.event.content, at: i.event.timestamp }]
          : [],
      ),
    [displayItems],
  );

  if (isLoading || firstPerson) {
    return (
      <div className="flex h-full items-center justify-center">
        <ThreadSkeleton />
      </div>
    );
  }

  // The list never came (the engine is down, say): show why, not the
  // "no pekos yet" page a fresh profile gets.
  if (principalsFailed && !principals && !remotePeko) {
    return (
      <div
        data-testid="chat-load-failed"
        className="flex h-full animate-fade-in flex-col items-center justify-center gap-4 p-8"
      >
        <div className="tile h-14 w-14 rounded-2xl"><AlertTriangle className="h-6 w-6 text-danger" /></div>
        <div className="max-w-md text-center">
          <p className="h-section">{t("sidebar.loadFailed")}</p>
          {principalsError && (
            <p className="mt-1 break-words text-xs text-fg-muted">
              {principalsError instanceof Error ? principalsError.message : String(principalsError)}
            </p>
          )}
        </div>
        <button
          type="button"
          onClick={() => refetchPrincipals()}
          disabled={principalsFetching}
          className="btn-secondary"
        >
          {t("common.retry")}
        </button>
      </div>
    );
  }

  // No peko of your own: a peko on another computer you added still opens.
  if ((!principals || principals.length === 0) && !remotePeko) {
    if (remotePrincipals && remotePrincipals.length > 0) {
      return (
        <div className="flex h-full animate-fade-in flex-col items-center justify-center gap-4 p-8">
          <div className="tile h-14 w-14 rounded-2xl"><MessageCircle className="h-6 w-6" /></div>
          <p className="text-sm text-fg-muted">{t("chat.selectPeko")}</p>
        </div>
      );
    }
    return (
      <div className="flex h-full animate-fade-in flex-col items-center justify-center gap-4 p-8">
        <div className="tile h-14 w-14 rounded-2xl"><MessageCircle className="h-6 w-6" /></div>
        <div className="text-center">
          <p className="h-section">
            {t("chat.noPekos")}
          </p>
          <p className="mt-1 text-sm text-fg-muted">
            {t("chat.noPekosHint")}
          </p>
        </div>
        <button
          onClick={() => setCreateOpen(true)}
          className="btn-primary"
        >
          <Plus className="h-4 w-4" />
          {t("chat.createPeko")}
        </button>
        {signedInToHub && (
          <button
            type="button"
            onClick={requestMessagePerson}
            className="btn-secondary"
            data-testid="empty-message-person"
          >
            <MessageCircle className="h-4 w-4" />
            {t("sidebar.menu.messagePerson")}
          </button>
        )}
        {!signedInToHub && (
          <p className="text-xs text-fg-subtle">
            <Trans
              i18nKey="chat.signInPrompt"
              components={{
                signIn: (
                  <button
                    type="button"
                    data-testid="empty-sign-in"
                    onClick={requestPekohubSignIn}
                    className="link font-medium"
                  />
                ),
              }}
            />
          </p>
        )}
        <CreatePrincipalModal
          open={createOpen}
          onClose={() => setCreateOpen(false)}
          onCreated={(name) => navigate({ to: "/chat/$pekoName", params: { pekoName: name } })}
        />
      </div>
    );
  }

  if (!selectedPrincipal) {
    return (
      <div className="flex h-full animate-fade-in flex-col items-center justify-center gap-4 p-8">
        <div className="tile h-14 w-14 rounded-2xl"><MessageCircle className="h-6 w-6" /></div>
        <p className="text-sm text-fg-muted">
          {t("chat.selectPeko")}
        </p>
      </div>
    );
  }

  return (
    <div className="relative flex h-full flex-col overflow-hidden">
      {dragging && (
        <div
          data-testid="chat-drop-overlay"
          className="pointer-events-none absolute inset-2 z-20 flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-brand bg-brand-soft/80 text-brand-text"
        >
          <Paperclip className="h-6 w-6" />
          <p className="text-sm font-medium">{t("chat.dropFiles")}</p>
        </div>
      )}
      <PrincipalToolbar
        peko={pekoFace}
        title={pekoShownAs}
        runtimeId={remotePeko ? runtimeId : "local"}
        // One of yours on another computer reads like one of this
        // computer's: where it runs is on its profile.
        whose={
          remotePeko && !remotePeko.fromAccount
            ? t("chat.ownersPeko", { owner: remotePeko.owner })
            : t("chat.yourPeko")
        }
        presence={remote.status.data?.status}
        usageOn={
          ownRemote ? remotePeko?.runtimeName?.trim() || t("peko.remote.yourOtherComputer") : undefined
        }
        status={isStreaming ? workStatusLine(phase, workingSecs) : answeringLine}
        search={
          <ChatSearch
            name={pekoShownAs ?? pekoFace.name}
            channelId={searchChannel}
            loaded={searchLoaded}
            nameOf={(author) => (author.startsWith("user:") ? yourName : (pekoShownAs ?? pekoFace.name))}
            onJump={jumpTo}
          />
        }
        actions={
          <>
            <ConversationFiles key={unreadKey(selectedPrincipal, runtimeId)} onJump={jumpTo}
              messages={files} />
            {ownsSecrets && (hasRecentChanges || changesOpen) && (
              <button
                type="button"
                onClick={() => setChangesOpen((o) => !o)}
                aria-pressed={changesOpen}
                aria-label={t("chat.changes.title")}
                title={t("chat.changes.title")}
                className="btn-icon"
              >
                <FileClock className="h-4 w-4" />
              </button>
            )}
          </>
        }
      />

      <div className="relative flex min-h-0 flex-1 flex-col">
        <div ref={scrollRef} className="flex-1 overflow-y-auto bg-surface px-3 py-4">
          <div className={displayItems.length ? "min-h-full" : "h-full"}>
            {displayItems.length === 0 ? (
              // A refetch puts a thread that never loaded back to pending:
              // one that failed before stays shown as failed while it is
              // tried again, its Retry spinning, not as a first load.
              logQuery.isError || (logQuery.isPending && logQuery.errorUpdatedAt > 0) ? (
                // A read that failed is not an empty conversation (#778).
                <div
                  data-testid="history-failed"
                  className="flex h-full flex-col items-center justify-center gap-3 text-center text-fg-subtle"
                >
                  <AlertTriangle className="h-8 w-8" />
                  <p className="text-sm">{t("chat.historyFailed", { name: pekoFace.name })}</p>
                  <button
                    type="button"
                    onClick={() => void logQuery.refetch()}
                    disabled={logQuery.isFetching}
                    className="btn-secondary btn-sm"
                  >
                    {logQuery.isFetching && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                    {t("common.retry")}
                  </button>
                </div>
              ) : logQuery.isPending && selectedPrincipal ? (
                <div data-testid="history-loading" className="flex h-full items-center justify-center text-fg-subtle">
                  <ThreadSkeleton />
                </div>
              ) : (
                <div className="flex h-full flex-col items-center justify-center text-fg-subtle">
                  <PekoAvatar peko={pekoFace} size="lg" />
                  <p className="mt-2 text-sm">{t("chat.begin")}</p>
                </div>
              )
            ) : (
              <div className="space-y-0.5">
                {nextOlderCursor && (
                  <div className="flex justify-center">
                    <button
                      type="button"
                      onClick={() => void loadOlder()}
                      disabled={loadingOlder}
                      className="btn-secondary btn-xs rounded-full px-3"
                    >
                      {loadingOlder && <Loader2 className="h-3 w-3 animate-spin" />}
                      {t("common.loadEarlier")}
                    </button>
                  </div>
                )}
                {displayItems.map((item, idx) => (
                  // Unique per bubble: a message and its reply can share a
                  // timestamp, and React drops or repeats children whose keys
                  // collide — a bubble could vanish (issue #778).
                  <Fragment key={item.msgId ?? `${item.event.timestamp ?? ""}#${idx}`}>
                    <DayDivider at={item.event.timestamp} previous={displayItems[idx - 1]?.event.timestamp} />
                    <div data-msg-id={item.msgId}>
                    {item.notice ? (
                      <NoticeLine
                        notice={item.notice}
                        text={item.event.content ?? ""}
                        at={item.event.timestamp}
                      />
                    ) : (
                    <ChatMessage
                      item={item}
                      peko={pekoFace}
                      pekoProfile={selectedPrincipal ? { name: selectedPrincipal, runtimeId } : undefined}
                      quote={quoteOf(idx)}
                      continued={runs.shown[idx]}
                      onJumpToQuote={item.replyTo ? () => jumpTo(item.replyTo!) : undefined}
                      onReply={
                        item.msgId && item.event.type !== "error"
                          ? () =>
                              setReplying({
                                msgId: item.msgId!,
                                author: item.isUser ? yourName : pekoFace.name,
                                text: item.event.content ?? "",
                              })
                          : undefined
                      }
                      onReact={item.msgId ? (emoji, remove) => void react(item.msgId!, emoji, remove) : undefined}
                      onForward={
                        item.id && item.event.type !== "error"
                          ? () => picking.forwardOne(item.id!)
                          : undefined
                      }
                      onSelect={
                        item.id && item.event.type !== "error"
                          ? () => picking.toggle(item.id!)
                          : undefined
                      }
                      selecting={picking.picking}
                      selection={
                        picked && item.id && item.event.type !== "error"
                          ? { picked: picked.has(item.id), onToggle: () => picking.toggle(item.id!) }
                          : undefined
                      }
                      onRetry={
                        idx === retryIdx && retryText && !isStreaming
                          ? () => void sendText(retryText)
                          : undefined
                      }
                      onPick={idx === pickIdx ? (reply) => void sendText(reply) : undefined}
                      onPageSend={
                        item.msgId && !item.isUser
                          ? (text) => void sendText(text, [], undefined, item.msgId)
                          : undefined
                      }
                      card={cardStates[idx]}
                      onAnswer={
                        cardStates[idx]?.open && !isStreaming
                          ? (text, answers) => sendText(text, [], answers)
                          : undefined
                      }
                      waitingFor={
                        item.isUser && item.msgId && waiting.has(item.msgId)
                          ? hostLabel
                          : undefined
                      }
                      waitsForNetwork={!!hostWaits}
                      notes={notes.on(item.msgId)}
                      resolveNote={noteAuthor}
                      onRemoveNote={notes.remove}
                      onNote={
                        runtimeId === "local" && logData?.channel && item.msgId && item.event.type !== "error"
                          ? (text) => notes.add(item.msgId!, text)
                          : undefined
                      }
                    />
                    )}
                    </div>
                  </Fragment>
                ))}
                {shownQueued.map((item, idx) => (
                  <ChatMessage
                    key={`queued-${item.event.timestamp ?? idx}`}
                    item={item}
                    peko={pekoFace}
                    selecting={picking.picking}
                    continued={runs.queued[idx]}
                  />
                ))}
              </div>
            )}

            {selectedPrincipal && !remotePeko && (
              <SetupPanel name={selectedPrincipal} runtimeId={runtimeId} />
            )}

            {runFailure && (
              <p data-testid="run-status" className="mt-2 px-4 text-xs text-fg-subtle">
                {runFailureLine(runFailure)}
              </p>
            )}

            {error ? (
              <div className="note-danger mt-3">
                {error}
              </div>
            ) : null}
          </div>
        </div>
        {!atBottom && displayItems.length > 0 && <JumpToLatest onClick={() => stick(true)} />}
      </div>

      <ApprovalCards
        peko={selectedPrincipal}
        runtimeId={runtimeId}
        requests={ownsApprovals ? (approvals.data ?? []).filter((r) => !ACCOUNT_KINDS.has(r.kind ?? "")) : []}
      />

      <SecretRequestCards
        peko={selectedPrincipal}
        requests={ownsSecrets ? (secretRequests.data ?? []) : []}
      />

      <PekoBrowser
        peko={selectedPrincipal}
        runtimeId={runtimeId}
        state={ownsApprovals ? pekoBrowser.data : undefined}
        onChanged={() => void refetchBrowser()}
      />

      {changesOpen && ownsSecrets && !isStreaming && (
        <TurnChangesPanel peko={selectedPrincipal} turns={changedTurns} onClose={() => setChangesOpen(false)} />
      )}

      <div className="bg-surface px-4 pb-4 pt-2">
        {reactError && <p className="mb-1 text-xs text-danger">{reactError}</p>}
        {picking.note && (
          <p
            role="status"
            data-testid="export-note"
            className={`mb-1 break-all text-xs ${picking.note.failed ? "text-danger" : "text-fg-muted"}`}
          >
            {picking.note.text}
          </p>
        )}
        <ScheduledMessages messages={scheduled.messages} />
        {replying && (
          <ReplyingBar
            author={replying.author}
            text={replying.text}
            onCancel={() => setReplying(null)}
          />
        )}
        {picking.picking ? (
          <SelectionBar
            count={pickedMessages.length}
            exporting={picking.exporting}
            onExport={() => void picking.exportMessages(pickedMessages, { name: pekoFace.name })}
            onForward={picking.openForward}
            onCancel={picking.cancel}
          />
        ) : (
        <Composer
          value={input}
          onChange={setInput}
          onSend={handleSend}
          attachments={pendingFiles}
          onAttach={canAttach ? () => void chooseFiles() : undefined}
          onRemoveAttachment={(path) => setPendingFiles((prev) => prev.filter((p) => p !== path))}
          onPasteFiles={canAttach ? (files) => void pasteFiles(files) : undefined}
          onSchedule={scheduleTarget ? (at) => void handleSchedule(at) : undefined}
          onVoice={canAttach ? (file) => void pasteFiles([file]) : undefined}
          voiceOff={voiceOff}
          onEscape={replying ? () => setReplying(null) : undefined}
          inputRef={composerRef}
          placeholder={t("channel.composer.messagePerson", { name: pekoShownAs ?? pekoFace.name })}
        />
        )}
      </div>
      <ForwardModal
        open={picking.forwardOpen}
        messages={pickedMessages}
        from={{
          key: conversationKey({ kind: "peko", peko: selectedPrincipal, runtimeId }),
          label: pekoFace.name,
        }}
        onCancel={picking.closeForward}
        onForwarded={picking.forwarded}
      />
    </div>
  );
}
