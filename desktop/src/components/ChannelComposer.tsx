import { useEffect, useMemo, useState, useRef, type KeyboardEvent, type RefObject } from "react";
import { Paperclip } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useChannelPost } from "../hooks/useChannelPost";
import { useChannelInfo } from "../hooks/useChannels";
import { insertMention, mentionCandidates, mentionQuery, mentionsAny } from "../lib/mentions";
import { mentionablePekos, mentionablePeople } from "../lib/channelPeople";
import { isChannelForbidden } from "../lib/channelErrors";
import { ReplyingBar } from "./chat/Reactions";
import Composer from "./chat/Composer";
import ScheduledMessages from "./chat/ScheduledMessages";
import { useScheduled } from "../hooks/useScheduled";
import { saveDraft, useDraft } from "../hooks/useDraft";
import { useTypeToFocus } from "../hooks/useTypeToFocus";
import { useFileDrop } from "../hooks/useFileDrop";
import { attachmentStage, channelTyping, pickAttachments, type RuntimeId } from "../lib/api";
import { MAX_ATTACHMENTS } from "./chat/Attachments";
import { useTypingSender } from "../hooks/useTypingSender";
import { useTypingSettings } from "../hooks/useTypingSettings";
import { nextTypingSeq, WINDOW_SOURCE } from "../lib/typing";
import { ChannelTypingLine } from "./TypingLine";

/**
 * PR-2a post composer. Mounts at the bottom of `<ChannelView>`. The
 * submit path is `useChannelPost` (a TanStack Query mutation) — the
 * mutation invalidates `["channel-events", channelId]` on success so
 * the new message appears in the list without a manual refresh.
 *
 * Enter submits and Shift+Enter adds a line, like the chat composer
 * (`src/components/chat/Composer.tsx`): the text grows with what you
 * write, spelling is checked, and Escape cancels a reply. Submit is
 * disabled while the mutation is pending; the textarea is read-only
 * then but keeps the focus, so you carry on typing once it commits.
 *
 * You post as yourself (ADR-082): a human post is what wakes the
 * group's pekos. Posting as a peko would wake no one. Typing `@` lists
 * the group's pekos; a peko that replies on mentions answers `@name`.
 *
 * A post wakes only the peko it addresses (runtime ADR-128). In a group
 * with several pekos, a draft that mentions none says so before it is
 * sent, unless it is a reply or one of your pekos here takes posts that
 * address no one.
 *
 * The "+" attaches files, as do pasting and dropping them: the engine
 * reads them from this computer and the post carries them to everyone in
 * the conversation (runtime ADR-094). A post may be files alone.
 *
 * The "+" also schedules the draft for later (this computer's engine sends
 * it then, as you); the messages waiting show over the composer. The
 * smiley opens the emoji.
 */
export default function ChannelComposer({
  channelId,
  channelName,
  runtimeId,
  withPerson = false,
  replying = null,
  onReplyDone,
  onSent,
  typeArea,
}: {
  /** The message you reply to (runtime ADR-126 D6), if any. */
  replying?: { msgId: string; author: string; text: string } | null;
  /** The reply went out, or you cancelled it. */
  onReplyDone?: () => void;
  /** A post went out. */
  onSent?: () => void;
  /** Where typing goes to the composer too (the post list). */
  typeArea?: RefObject<HTMLElement | null>;
  channelId: string;
  /** The group's name, for the placeholder. */
  channelName?: string;
  runtimeId?: RuntimeId;
  /** A DM with another person (runtime ADR-095 D6): no peko to mention. */
  withPerson?: boolean;
}) {
  const { t } = useTranslation();
  // Each conversation keeps its own unsent text, across switches and restarts.
  const draftKey = `channel:${runtimeId ?? "local"}:${channelId}`;
  const [draft, setDraft] = useDraft(draftKey);
  const draftKeyRef = useRef(draftKey);
  draftKeyRef.current = draftKey;
  const textareaRef = useRef<HTMLTextAreaElement | null>(null);
  const noArea = useRef<HTMLElement | null>(null);
  useTypeToFocus(textareaRef, typeArea ?? noArea);
  // Picking a message to reply to puts you in the text.
  useEffect(() => {
    if (replying) textareaRef.current?.focus();
  }, [replying]);
  const mutation = useChannelPost(runtimeId);
  // This computer's engine keeps scheduled messages.
  const scheduleTarget = useMemo(
    () =>
      !runtimeId || runtimeId === "local" ? ({ kind: "channel", channel: channelId } as const) : null,
    [runtimeId, channelId],
  );
  const scheduled = useScheduled(scheduleTarget);
  const [scheduleError, setScheduleError] = useState<string | null>(null);
  // Files going with the next post (paths on this computer). The engine
  // reads them here, so a conversation kept on another computer has none.
  const canAttach = !runtimeId || runtimeId === "local";
  const [files, setFiles] = useState<string[]>([]);
  const [attachError, setAttachError] = useState<string | null>(null);
  useEffect(() => {
    setFiles([]);
    setAttachError(null);
  }, [draftKey]);
  function addFiles(paths: string[]) {
    setFiles((prev) => [...prev, ...paths.filter((p) => !prev.includes(p))].slice(0, MAX_ATTACHMENTS));
  }
  const dragging = useFileDrop(canAttach, addFiles);
  async function attach(pick: () => Promise<string[]>) {
    setAttachError(null);
    try {
      addFiles(await pick());
    } catch (err) {
      setAttachError(err instanceof Error ? err.message : String(err));
    }
  }
  const { data: info } = useChannelInfo(channelId);
  // Runtime ADR-161: who else is typing here, and saying that you are.
  // Only a conversation this computer's engine keeps.
  const typingShown = useTypingSettings()?.enabled === true;
  const typing = useTypingSender(canAttach ? channelId : null, typingShown, (now) => {
    void channelTyping(channelId, WINDOW_SOURCE, nextTypingSeq(), now).catch(() => {});
  });
  // The group's pekos: those here, and those on other computers.
  const pekoNames = useMemo(() => {
    const names = (info?.pekos ?? []).map((p) => p.name);
    for (const name of mentionablePekos(info?.people)) {
      if (!names.includes(name)) names.push(name);
    }
    return names;
  }, [info]);
  // Whom `@` offers: the group's pekos, then its other people by handle.
  const mentionable = useMemo(() => {
    const names = [...pekoNames];
    for (const handle of mentionablePeople(info?.people)) {
      if (!names.includes(handle)) names.push(handle);
    }
    return names;
  }, [pekoNames, info]);
  // The `@word` under the caret, and which suggestion is highlighted.
  const [caret, setCaret] = useState(0);
  const [highlight, setHighlight] = useState(0);
  const [dismissedAt, setDismissedAt] = useState<number | null>(null);
  const query = mentionQuery(draft, caret);
  const suggestions =
    query && query.start !== dismissedAt ? mentionCandidates(mentionable, query.query) : [];
  const menuOpen = suggestions.length > 0;

  function choose(name: string) {
    if (!query) return;
    const next = insertMention(draft, query.start, caret, name);
    setDraft(next.text);
    setCaret(next.caret);
    setHighlight(0);
    requestAnimationFrame(() => {
      const el = textareaRef.current;
      if (el) {
        el.focus();
        el.setSelectionRange(next.caret, next.caret);
      }
    });
  }

  const trimmed = draft.trim();
  const canSubmit = (trimmed.length > 0 || files.length > 0) && !mutation.isPending;
  const takesUnaddressed = (info?.pekos ?? []).some((p) => p.wake === "human");
  const addressesNoOne =
    !withPerson &&
    info?.kind === "group" &&
    pekoNames.length > 1 &&
    trimmed.length > 0 &&
    !replying &&
    !takesUnaddressed &&
    !mentionsAny(trimmed, pekoNames);
  // Computed outside the JSX: the `isChannelForbidden` type guard
  // narrows `mutation.error` to `never` in the generic branch.
  const errorMessage = mutation.error?.message ?? t("channel.composer.postFailed");

  async function submit() {
    if (!canSubmit) return;
    typing?.stop();
    const sentFrom = draftKey;
    try {
      await mutation.mutateAsync({
        channelId,
        senderName: null,
        text: trimmed,
        parent: null,
        replyTo: replying?.msgId ?? null,
        attachments: files,
      });
      // Clear the draft it came from, even if you moved on meanwhile.
      if (draftKeyRef.current === sentFrom) {
        setDraft("");
        setFiles([]);
      } else saveDraft(sentFrom, "");
      onReplyDone?.();
      onSent?.();
      textareaRef.current?.focus();
    } catch {
      // Error rendered inline below; keep the draft so the user
      // can edit + retry rather than losing their input.
    }
  }

  /** Keep the draft for the engine to post at `at`. */
  async function schedule(at: Date) {
    if (!trimmed && files.length === 0) return;
    typing?.stop();
    const sentFrom = draftKey;
    setScheduleError(null);
    try {
      await scheduled.add.mutateAsync({
        text: trimmed,
        deliverAt: at,
        attachments: files,
        replyTo: replying?.msgId,
      });
      if (draftKeyRef.current === sentFrom) {
        setDraft("");
        setFiles([]);
      } else saveDraft(sentFrom, "");
      onReplyDone?.();
      textareaRef.current?.focus();
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      setScheduleError(t("chat.schedule.failed", { reason }));
    }
  }

  /** While mentioning: arrows pick, Enter/Tab insert, Escape closes. */
  function onKey(e: KeyboardEvent<HTMLTextAreaElement>): boolean {
    if (!menuOpen || e.nativeEvent.isComposing) return false;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const step = e.key === "ArrowDown" ? 1 : -1;
      setHighlight((h) => (h + step + suggestions.length) % suggestions.length);
      return true;
    }
    if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
      e.preventDefault();
      choose(suggestions[Math.min(highlight, suggestions.length - 1)]);
      return true;
    }
    if (e.key === "Escape") {
      e.preventDefault();
      setDismissedAt(query?.start ?? null);
      return true;
    }
    return false;
  }

  return (
    <div className="bg-surface px-4 pb-4 pt-1">
      <ChannelTypingLine channel={canAttach ? channelId : null} />
      <ScheduledMessages messages={scheduled.messages} />
      {scheduleError && (
        <div className="note-danger mb-2 text-xs" data-testid="channel-composer-schedule-error">
          {scheduleError}
        </div>
      )}
      {attachError && (
        <div className="note-danger mb-2 text-xs" data-testid="channel-composer-attach-error">
          {attachError}
        </div>
      )}
      {replying && onReplyDone && (
        <ReplyingBar author={replying.author} text={replying.text} onCancel={onReplyDone} />
      )}
      {mutation.isError && (
        isChannelForbidden(mutation.error) ? (
          <div
            className="note-warn mb-2 text-xs"
            data-testid="channel-composer-forbidden"
          >
            {t("channel.composer.forbidden")}
          </div>
        ) : (
          <div
            className="note-danger mb-2 text-xs"
            data-testid="channel-composer-error"
          >
            {errorMessage}
          </div>
        )
      )}
      <Composer
        value={draft}
        onChange={(value) => {
          setDraft(value);
          setHighlight(0);
          typing?.edit(value);
        }}
        onSend={() => void submit()}
        attachments={files}
        onAttach={canAttach ? () => void attach(pickAttachments) : undefined}
        onRemoveAttachment={(path) => setFiles((prev) => prev.filter((p) => p !== path))}
        onPasteFiles={
          canAttach ? (pasted) => void attach(() => Promise.all(pasted.map(attachmentStage))) : undefined
        }
        onSchedule={scheduleTarget ? (at) => void schedule(at) : undefined}
        onVoice={canAttach ? (file) => void attach(async () => [await attachmentStage(file)]) : undefined}
        onEscape={replying && onReplyDone ? onReplyDone : undefined}
        inputRef={textareaRef}
        placeholder={
          withPerson
            ? channelName
              ? t("channel.composer.messagePerson", { name: channelName })
              : t("channel.composer.messageThem")
            : channelName
              ? t("channel.composer.messageGroupNamed", { name: channelName })
              : t("channel.composer.messageGroup")
        }
        busy={mutation.isPending}
        dragging={dragging}
        onKey={onKey}
        onCaret={setCaret}
        inputTestId="channel-composer-input"
        sendTestId="channel-composer-send"
        above={
          menuOpen && (
            <ul
              role="listbox"
              aria-label={t("channel.composer.mentionLabel")}
              className="popover absolute bottom-full left-0 mb-2 min-w-48"
            >
              {suggestions.map((name, i) => (
                <li
                  key={name}
                  role="option"
                  aria-selected={i === highlight}
                  onMouseDown={(e) => {
                    e.preventDefault();
                    choose(name);
                  }}
                  className={[
                    "cursor-pointer rounded-lg px-2.5 py-1.5 text-sm",
                    i === highlight ? "bg-brand-soft text-fg" : "text-fg-soft hover:bg-surface-sunken",
                  ].join(" ")}
                >
                  @{name}
                </li>
              ))}
            </ul>
          )
        }
      />
      {dragging && (
        <div
          data-testid="chat-drop-overlay"
          className="pointer-events-none absolute inset-2 z-20 flex flex-col items-center justify-center gap-2 rounded-xl border border-dashed border-brand bg-brand-soft/80 text-brand-text"
        >
          <Paperclip className="h-6 w-6" />
          <p className="text-sm font-medium">{t("chat.dropFiles")}</p>
        </div>
      )}
      {addressesNoOne && (
        <p className="mt-1.5 px-1 text-2xs text-fg-muted" data-testid="channel-composer-no-mention">
          {t("channel.composer.noMention")}
        </p>
      )}
    </div>
  );
}
