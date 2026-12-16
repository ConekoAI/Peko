import { useRef, useState } from "react";
import { ClipboardList, Clock, Minus, Plus } from "lucide-react";
import type { Annotation, ChannelEvent } from "../lib/api";
import RuntimeBadge from "./RuntimeBadge";
import PekoFaceButton from "./peko/PekoFaceButton";
import { PersonFaceButton } from "./PersonFace";
import Markdown from "./chat/Markdown";
import type { ActorDisplay } from "../hooks/usePekoDirectory";
import { useChannelDirectory } from "../hooks/useChannelDirectory";
import { messageTime, shownAddress } from "../lib/format";
import { Trans, useTranslation } from "react-i18next";
import { currentLocale } from "../i18n";
import QuestionCard from "./chat/QuestionCard";
import type { Answers } from "../types";
import type { CardState } from "../lib/questions";
import type { Reaction } from "../lib/reactions";
import { QuotedLine, ReactionChips } from "./chat/Reactions";
import { useMessageActions } from "./chat/MessageActions";
import { MessageAttachments } from "./chat/Attachments";
import { PageSendContext } from "./chat/pageSend";
import NoticeLine from "./chat/NoticeLine";
import RunTime from "./chat/RunTime";
import { AskedLine, MessageNotes, NoteInput } from "./chat/MessageNotes";
import AskPekoPopover, { type AskAbout, type AskablePeko } from "./chat/AskPeko";

/**
 * PR-2a: per-event row, extracted from `ChannelView.tsx` so the
 * composer and the eventual message-bubble variants (PR-3 reply
 * threading, edit/delete) can share the rendering.
 *
 * `Posted` events show the author's face and name (pekos on this
 * runtime by name, the local user by their own name) over the markdown
 * body and the post's files. A post can be picked to export or forward
 * (issue #817), as a message in a peko's chat can.
 * `Created` events get a single-line brand notice (channel birth).
 * A post with a `notice` (written by the runtime in the peko's place) is
 * a centred line from Peko, with no face and nothing to reply or react to.
 * `MemberJoined` / `MemberLeft` events get a muted meta row. The raw
 * actor id stays available as a tooltip.
 *
 * Under a post's text come the notes on it (runtime ADR-155): what one
 * of your pekos, or you, wrote there for you alone. They are not part of
 * the post and nobody else in the conversation has them.
 *
 * The PR-2b live-stream emit feeds new events into the parent list;
 * this component renders whatever it's handed.
 */
export default function ChannelEventRow({
  event,
  showRuntimeBadge = true,
  people,
  channelId,
  card,
  onAnswer,
  reactions,
  quote,
  onJumpToQuote,
  onReply,
  onReact,
  onPageSend,
  onForward,
  onSelect,
  selecting = false,
  selection,
  waitingFor,
  continued = false,
  notes,
  onRemoveNote,
  onNote,
  ask,
}: {
  /** The notes on this post that only you see (runtime ADR-155 D1). */
  notes?: Annotation[];
  /** Remove one of them. */
  onRemoveNote?: (id: string) => Promise<void>;
  /** Write a note of your own on this post. */
  onNote?: (text: string) => Promise<void>;
  /** Ask one of your pekos about this post (runtime ADR-155 D3); absent with no peko to ask. */
  ask?: AskAbout;
  /**
   * The post continues its author's run (`lib/messageRuns`): no face or
   * name, its time beside it on hover.
   */
  continued?: boolean;
  /**
   * Set on your post that hasn't reached the other person yet: who it
   * waits for (their computer is asleep or off).
   */
  waitingFor?: string;
  event: ChannelEvent;
  /** Forward this post by itself; absent where it can't be picked. */
  onForward?: () => void;
  /** Start picking posts, with this one; absent where it can't be picked. */
  onSelect?: () => void;
  /** Posts are being picked: a post's own actions are away. */
  selecting?: boolean;
  /** While picking, on a post that can be picked. */
  selection?: { picked: boolean; onToggle: () => void };
  /** Runtime ADR-126: the emoji on this post. */
  reactions?: Reaction[];
  /**
   * The message this post replies to, when its quote shows (D6):
   * `null` is one this copy does not hold.
   */
  quote?: { author: string; text: string } | null;
  onJumpToQuote?: () => void;
  /** Reply to this post; absent where you can't post. */
  onReply?: () => void;
  /**
   * Send what a button in one of a peko's pages holds, as your reply to
   * this post (runtime ADR-149); absent where you can't post.
   */
  onPageSend?: (text: string) => void;
  /** Put an emoji on this post or take yours off. */
  onReact?: (emoji: string, remove: boolean) => void;
  /** This post's question card state (runtime ADR-114), if it asks. */
  card?: CardState;
  /** Answer a card as you; absent when you can't post here. */
  onAnswer?: (text: string, answers: Answers) => Promise<void>;
  showRuntimeBadge?: boolean;
  /** The channel, so members on other computers read by name. */
  channelId?: string;
  /**
   * Set in a DM with another person (runtime ADR-095 D6): what to call
   * people by address (`user:hub:<account>`). Its birth reads as a
   * conversation, not a group.
   */
  people?: Record<string, string>;
}) {
  const { t } = useTranslation();
  const directory = useChannelDirectory(channelId ?? event.channel, people);
  // Under the post while you use them: the field for a note of your own,
  // the popover that asks a peko, and for a moment that it was asked.
  const row = useRef<HTMLDivElement>(null);
  const [noting, setNoting] = useState(false);
  const [asking, setAsking] = useState(false);
  const [asked, setAsked] = useState<AskablePeko | null>(null);
  // A post's quick bar on hover and the menu a right-click opens; neither
  // while picking.
  const actions = useMessageActions(
    {
      text: event.kind === "posted" && !event.board && event.text ? event.text : undefined,
      onReply,
      onReact: onReact ? (emoji) => onReact(emoji, false) : undefined,
      onForward,
      onSelect,
      onAsk: ask ? () => setAsking(true) : undefined,
      askLabel: ask?.pekos.length === 1 ? t("chat.ask.one", { name: ask.pekos[0].title }) : undefined,
      onNote: onNote ? () => setNoting(true) : undefined,
    },
    selecting,
  );
  switch (event.kind) {
    case "posted": {
      // Runtime ADR-126 D2: a reaction is not a message; it shows on its
      // post's chips.
      if (event.react) return null;
      // Written by the runtime in the peko's place: a notice from Peko,
      // not the peko's message.
      if (event.notice) {
        return <NoticeLine notice={event.notice} text={event.text} at={event.at} />;
      }
      const who = directory.resolve(event.author);
      // You have one note of your own on a post: writing again replaces it,
      // so the field starts from it.
      const editing = noting && !!onNote && !selecting;
      const ownNote = notes?.find((n) => !n.label && directory.resolve(n.by).isYou);
      // Runtime ADR-101: a board change reads as a compact line, not a
      // message; the board itself is above the conversation.
      if (event.board) {
        return (
          <div
            className="flex items-center gap-2 px-2 py-0.5 pl-[3.25rem] text-xs text-fg-muted"
            data-testid="channel-event-row-board"
          >
            <ClipboardList className="h-3.5 w-3.5 shrink-0 text-brand-text" />
            <span className="min-w-0 break-words" title={shownAddress(event.author)}>
              {directory.named(boardLine(event.text, who.label))}
            </span>
            <span className="shrink-0 text-fg-subtle">· {messageTime(event.at, currentLocale())}</span>
          </div>
        );
      }
      return (
        <div
          ref={row}
          // While picking, the whole post is the target; the checkbox is
          // what a keyboard and a screen reader use.
          onClick={selection?.onToggle}
          onContextMenu={actions.onContextMenu}
          data-picked={selection ? selection.picked : undefined}
          className={[
            "group relative flex gap-3 rounded-lg px-2 transition-colors",
            continued ? "py-0.5" : "mt-2 py-1",
            selection?.picked
              ? "bg-brand-soft"
              : actions.menuOpen
                ? "bg-surface-raised"
                : "hover:bg-surface-raised",
            selection ? "cursor-pointer" : "",
            selecting && !selection ? "opacity-50" : "",
          ].join(" ")}
          data-testid="channel-event-row-posted"
        >
          {selection && (
            <input
              type="checkbox"
              checked={selection.picked}
              onChange={selection.onToggle}
              onClick={(e) => e.stopPropagation()}
              aria-label={t("chat.select.pick", { name: who.label })}
              className="mt-2.5 h-4 w-4 shrink-0 accent-brand"
            />
          )}
          {continued ? (
            <RunTime at={event.at} />
          ) : (
            <div className="mt-0.5 shrink-0 self-start">
              <ActorFace who={who} address={event.author} />
            </div>
          )}
          <div className="min-w-0 flex-1">
            {!continued && (
              <div className="flex items-baseline gap-2 text-xs">
                <span
                  className="text-sm font-semibold text-fg"
                  title={who.handle ? `@${who.handle}` : shownAddress(event.author)}
                >
                  {who.label}
                </span>
                <span className="text-2xs text-fg-subtle">{messageTime(event.at, currentLocale())}</span>
              </div>
            )}
            {/* Under the name, as in a DM (Chat.tsx). */}
            {quote !== undefined && <QuotedLine quoted={quote} onJump={onJumpToQuote} />}
            {/* A page a peko answered with may send its reader's reply (not a page a person attached). */}
            <PageSendContext.Provider value={(event.author.startsWith("principal:") && onPageSend) || null}>
              {/* A post may be files alone. */}
              {event.text && (
                <div className={`${continued ? "" : "mt-0.5 "}text-sm text-fg-soft`}>
                  {who.isYou ? (
                    <p className="whitespace-pre-wrap break-words">{directory.named(event.text)}</p>
                  ) : (
                    <Markdown>{directory.named(event.text)}</Markdown>
                  )}
                </div>
              )}
              {event.attachments && event.attachments.length > 0 && (
                <MessageAttachments attachments={event.attachments} />
              )}
            </PageSendContext.Provider>
            {waitingFor && (
              <p
                className="mt-0.5 flex items-center gap-1 text-2xs text-fg-subtle"
                data-testid="message-waiting"
              >
                <Clock className="h-3 w-3" />
                {t("chat.waitingFor", { name: waitingFor })}
              </p>
            )}
            {notes && notes.length > 0 && (
              <MessageNotes
                // The note you are changing is in the field below.
                notes={editing && ownNote ? notes.filter((n) => n !== ownNote) : notes}
                resolve={directory.resolve}
                onRemove={selecting ? undefined : onRemoveNote}
              />
            )}
            {editing && onNote && (
              <NoteInput initial={ownNote?.text} onSave={onNote} onClose={() => setNoting(false)} />
            )}
            {asked && ask && (
              <AskedLine
                name={asked.title}
                onOpenChat={() => ask.openChat(asked.name)}
                onDone={() => setAsked(null)}
              />
            )}
            {reactions && reactions.length > 0 && (
              <ReactionChips
                reactions={reactions}
                isMine={(a) => directory.resolve(a).isYou}
                nameOf={(a) => directory.resolve(a).label}
                onToggle={onReact}
              />
            )}
            {event.ask && card && (() => {
              // A card for someone else reads as theirs to answer.
              const forWho = event.ask.for ? directory.resolve(event.ask.for) : undefined;
              const mine = !forWho || forWho.isYou;
              return (
                <QuestionCard
                  ask={event.ask}
                  msgId={event.msg_id}
                  open={card.open}
                  answered={card.answered}
                  forLabel={forWho && !forWho.isYou ? forWho.label : undefined}
                  onSend={mine ? onAnswer : undefined}
                />
              );
            })()}
          </div>
          {actions.bar}
          {actions.menu}
          {asking && ask && !selecting && row.current && (
            <AskPekoPopover
              anchor={row.current}
              ask={ask}
              onClose={() => setAsking(false)}
              onAsked={(peko) => {
                setAsking(false);
                setAsked(peko);
              }}
            />
          )}
        </div>
      );
    }
    case "created":
      // A chat with a person begins with its first message, as a chat
      // with a peko does: either side's copy starts when they open or
      // accept it, so there is no birth to show.
      if (people) return null;
      return (
        <div
          className="mb-2 px-4 py-2 text-center text-xs text-fg-muted"
          data-testid="channel-event-row-created"
        >
            <Trans
              i18nKey="channel.event.groupCreated"
              components={{
                name: <span className="font-semibold text-fg">{event.name}</span>,
                creator: <span title={event.creator}>{directory.resolve(event.creator).label}</span>,
              }}
            />{" "}
          · {new Date(directory.createdAt || event.at).toLocaleString(currentLocale(), { dateStyle: "medium", timeStyle: "short" })}
        </div>
      );
    case "member_joined":
      if (people) return null;
      return (
        <div
          className="flex items-center gap-2 px-2 pl-[3.25rem] text-xs text-fg-subtle"
          data-testid="channel-event-row-member-joined"
        >
          <Plus className="h-3.5 w-3.5 text-ok" />
          <span className="font-medium text-fg-muted" title={shownAddress(event.member)}>{directory.resolve(event.member).label}</span>
          <span>{t("channel.event.joined")}</span>
          {showRuntimeBadge && <RuntimeBadge runtimeId="local" />}
          <span>· {messageTime(event.at, currentLocale())}</span>
        </div>
      );
    case "member_left":
      if (people) return null;
      return (
        <div
          className="flex items-center gap-2 px-2 pl-[3.25rem] text-xs text-fg-subtle"
          data-testid="channel-event-row-member-left"
        >
          <Minus className="h-3.5 w-3.5" />
          <span className="font-medium text-fg-muted" title={shownAddress(event.member)}>{directory.resolve(event.member).label}</span>
          <span>{t("channel.event.left")}</span>
          <span>· {messageTime(event.at, currentLocale())}</span>
        </div>
      );
  }
}

/**
 * A board post's line without its `board:` prefix, naming its author as
 * the reader knows them (the runtime writes the author's own name).
 */
function boardLine(text: string, label: string): string {
  if (!text.startsWith("board:")) return label + " · " + text;
  const body = text.replace(/^board:\s*/, "");
  const cut = body.search(/[ :]/);
  return cut > 0 ? `${label}${body.slice(cut)}` : body;
}

function ActorFace({ who, address }: { who: ActorDisplay; address: string }) {
  // Only pekos on this computer are named in the directory with a face.
  if (who.peko) return <PekoFaceButton peko={who.peko} principalName={who.peko.name} />;
  return (
    <PersonFaceButton address={address} name={who.label} handle={who.handle} isYou={who.isYou} />
  );
}
