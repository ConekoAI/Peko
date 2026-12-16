import { useState, useRef, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { useYourName } from "../../hooks/usePrincipals";
import { MessageAttachments } from "./Attachments";
import { PageSendContext } from "./pageSend";
import PekoAvatar from "../peko/PekoAvatar";
import PekoFaceButton from "../peko/PekoFaceButton";
import { PersonFace, PersonFaceButton } from "../PersonFace";
import { aboutOf, type AboutRef } from "../../lib/about";
import AboutLine from "./AboutLine";
import HubLinkCards, { mayHoldLinks } from "./HubLinkCards";
import RunTime from "./RunTime";
import { type PekoIdentity } from "../../lib/pekoIdentity";
import { messageTime } from "../../lib/format";
import { X, Clock, Play } from "lucide-react";
import Markdown from "./Markdown";
import type { Answers, Ask, ChatLogAttachment, ChatLogMessage, PostNotice, StreamEvent } from "../../types";
import QuestionCard from "./QuestionCard";
import { QuotedLine, ReactionChips } from "./Reactions";
import { type Reaction } from "../../lib/reactions";
import { useMessageActions } from "./MessageActions";
import { MessageNotes, NoteInput } from "./MessageNotes";
import { type ActorDisplay } from "../../hooks/usePekoDirectory";
import type { Annotation } from "../../lib/api";
import { type CardState } from "../../lib/questions";
import { currentLocale } from "../../i18n";

/**
 * One message in a chat with a peko, and how the peko's chat log becomes
 * the messages a chat shows. Used by the peko's own chat (`pages/Chat`)
 * and, in its compact form, by the peko's column beside another chat
 * (`PekoPanel`): the same message either way.
 */
export interface ChatItem {
  /** What the message is about: another chat of yours, and one message there (runtime ADR-155 D3). */
  about?: AboutRef;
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

export function ChatMessage({
  compact = false,
  about,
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
  /**
   * Beside another chat (the peko's column): smaller faces, less room
   * around the message, and the same message otherwise.
   */
  compact?: boolean;
  /**
   * The chat this message is about, named over it; `dimmed` when that is
   * not the chat you have open, so what is about this one stands out.
   */
  about?: { channelId: string; dimmed: boolean };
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
      data-about={about ? (about.dimmed ? "elsewhere" : "here") : undefined}
      className={[
        "group relative flex w-full rounded-lg transition-colors",
        compact ? "gap-2 px-2" : "gap-3 px-3",
        continued ? "py-0.5" : "mt-2 py-1",
        selection?.picked
          ? "bg-brand-soft"
          : actions.menuOpen
            ? compact
              ? "bg-surface-sunken"
              : "bg-surface-raised"
            : compact
              ? "hover:bg-surface-sunken"
              : "hover:bg-surface-raised",
        selection ? "cursor-pointer" : "",
        selecting && !selection ? "opacity-50" : "",
        // About another chat: still here, quieter. Pointing at it brings it back.
        about?.dimmed ? "opacity-60 focus-within:opacity-100 hover:opacity-100" : "",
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
        <RunTime at={event.timestamp} compact={compact} />
      ) : (
      <div className="mt-0.5 shrink-0 self-start">
        {compact ? (
          isUser ? (
            <PersonFace name={yourName} isYou size="sm" />
          ) : isError ? (
            <div className="flex h-6 w-6 items-center justify-center rounded-full bg-danger-soft">
              <X className="h-3.5 w-3.5 text-danger" />
            </div>
          ) : (
            <PekoAvatar peko={peko} size="sm" />
          )
        ) : isUser ? (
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
        {about && <AboutLine channelId={about.channelId} />}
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
        {/* What its links to PekoHub name, as cards (hub ADR-016). */}
        {!isError && mayHoldLinks(text) && <HubLinkCards text={text} />}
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
    const about = aboutOf(m);
    out.push({
      ...(about && { about }),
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
