import { useEffect, useMemo, useState, useRef, type KeyboardEvent, type RefObject } from "react";
import { Send, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useChannelPost } from "../hooks/useChannelPost";
import { useChannelInfo } from "../hooks/useChannels";
import { insertMention, mentionCandidates, mentionQuery, mentionsAny } from "../lib/mentions";
import { mentionablePekos } from "../lib/channelPeople";
import { isChannelForbidden } from "../lib/channelErrors";
import { ReplyingBar } from "./chat/Reactions";
import ComposerMenu from "./chat/ComposerMenu";
import EmojiPicker from "./chat/EmojiPicker";
import ScheduledMessages from "./chat/ScheduledMessages";
import { useScheduled } from "../hooks/useScheduled";
import { insertAt } from "../lib/emoji";
import { useAutoGrow } from "../hooks/useAutoGrow";
import { saveDraft, useDraft } from "../hooks/useDraft";
import { useTypeToFocus } from "../hooks/useTypeToFocus";
import { useFileDrop } from "../hooks/useFileDrop";
import { attachmentStage, pickAttachments, type RuntimeId } from "../lib/api";
import { MAX_ATTACHMENTS, PendingAttachments } from "./chat/Attachments";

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
  useAutoGrow(textareaRef, draft, 200);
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
  // The group's pekos: those here, and those on other computers.
  const pekoNames = useMemo(() => {
    const names = (info?.pekos ?? []).map((p) => p.name);
    for (const name of mentionablePekos(info?.people)) {
      if (!names.includes(name)) names.push(name);
    }
    return names;
  }, [info]);
  // The `@word` under the caret, and which suggestion is highlighted.
  const [caret, setCaret] = useState(0);
  const [highlight, setHighlight] = useState(0);
  const [dismissedAt, setDismissedAt] = useState<number | null>(null);
  const query = mentionQuery(draft, caret);
  const suggestions =
    query && query.start !== dismissedAt ? mentionCandidates(pekoNames, query.query) : [];
  const menuOpen = suggestions.length > 0;

  function track(el: HTMLTextAreaElement) {
    setCaret(el.selectionStart ?? el.value.length);
  }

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

  /** Put an emoji where the caret is, and leave the caret after it. */
  function addEmoji(emoji: string) {
    const el = textareaRef.current;
    const next = insertAt(
      draft,
      emoji,
      el?.selectionStart ?? draft.length,
      el?.selectionEnd ?? draft.length,
    );
    setDraft(next.text);
    setCaret(next.caret);
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(next.caret, next.caret);
    });
  }

  function onKeyDown(e: KeyboardEvent<HTMLTextAreaElement>) {
    // While mentioning: arrows pick, Enter/Tab insert, Escape closes.
    if (menuOpen && !e.nativeEvent.isComposing) {
      if (e.key === "ArrowDown" || e.key === "ArrowUp") {
        e.preventDefault();
        const step = e.key === "ArrowDown" ? 1 : -1;
        setHighlight((h) => (h + step + suggestions.length) % suggestions.length);
        return;
      }
      if ((e.key === "Enter" && !e.shiftKey) || e.key === "Tab") {
        e.preventDefault();
        choose(suggestions[Math.min(highlight, suggestions.length - 1)]);
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        setDismissedAt(query?.start ?? null);
        return;
      }
    }
    if (e.key === "Escape" && replying && onReplyDone && !e.nativeEvent.isComposing) {
      e.preventDefault();
      onReplyDone();
      return;
    }
    // Enter sends; Shift+Enter adds a line; never mid-IME-composition.
    if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
    e.preventDefault();
    void submit();
  }

  return (
    <div className="bg-surface px-4 pb-4 pt-2">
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
      <div
        className={[
          "relative rounded-xl border bg-surface-card transition-colors focus-within:border-accent focus-within:ring-2 focus-within:ring-accent-soft",
          dragging ? "border-accent ring-2 ring-accent-soft" : "border-line-strong",
        ].join(" ")}
      >
      <PendingAttachments paths={files} onRemove={(path) => setFiles((prev) => prev.filter((p) => p !== path))} />
      <div className="flex items-end gap-2 p-1.5">
        {menuOpen && (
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
        )}
        <ComposerMenu
          onAttach={canAttach ? () => void attach(pickAttachments) : undefined}
          onSchedule={scheduleTarget ? (at) => void schedule(at) : undefined}
          canSchedule={trimmed.length > 0 || files.length > 0}
          className="h-9 w-9"
        />
        <textarea
          ref={textareaRef}
          value={draft}
          onChange={(e) => {
            setDraft(e.target.value);
            track(e.target);
            setHighlight(0);
          }}
          onSelect={(e) => track(e.currentTarget)}
          onKeyDown={onKeyDown}
          onPaste={(e) => {
            const pasted = Array.from(e.clipboardData.files);
            if (pasted.length === 0 || !canAttach) return;
            e.preventDefault();
            void attach(() => Promise.all(pasted.map(attachmentStage)));
          }}
          placeholder={
            withPerson
              ? channelName
                ? t("channel.composer.messagePerson", { name: channelName })
                : t("channel.composer.messageThem")
              : channelName
                ? t("channel.composer.messageGroupNamed", { name: channelName })
                : t("channel.composer.messageGroup")
          }
          rows={1}
          spellCheck
          readOnly={mutation.isPending}
          aria-busy={mutation.isPending}
          data-testid="channel-composer-input"
          className="block max-h-[200px] min-h-[36px] flex-1 resize-none bg-transparent px-2.5 py-2 text-sm leading-relaxed text-fg outline-none placeholder:text-fg-subtle read-only:opacity-50"
        />
        <EmojiPicker onPick={addEmoji} className="h-9 w-9" />
        <button
          type="button"
          onClick={() => {
            void submit();
            textareaRef.current?.focus();
          }}
          disabled={!canSubmit}
          data-testid="channel-composer-send"
          className="btn-primary h-9 w-9 shrink-0 p-0"
          aria-label={t("channel.composer.send")}
        >
          {mutation.isPending ? (
            <Loader2 className="h-4 w-4 animate-spin" />
          ) : (
            <Send className="h-4 w-4" />
          )}
        </button>
      </div>
      </div>
      {addressesNoOne && (
        <p className="mt-1.5 px-1 text-2xs text-fg-muted" data-testid="channel-composer-no-mention">
          {t("channel.composer.noMention")}
        </p>
      )}
    </div>
  );
}
