import { useRef, type KeyboardEvent, type ReactNode, type RefObject } from "react";
import { Loader2, Mic, Send, Square } from "lucide-react";
import { useTranslation } from "react-i18next";

import { PendingAttachments } from "./Attachments";
import ComposerMenu from "./ComposerMenu";
import EmojiPicker from "./EmojiPicker";
import { useAutoGrow } from "../../hooks/useAutoGrow";
import { useVoiceRecorder } from "../../hooks/useVoiceRecorder";
import { insertAt } from "../../lib/emoji";
import { canRecordVoice } from "../../lib/voice";

/** Max textarea height before it scrolls, in px. */
const MAX_HEIGHT = 200;

/**
 * The chat input: a textarea that grows with its text, where Enter
 * sends and Shift+Enter adds a line. It is always open: a message sent while the peko works
 * reaches it at once, like writing to a person who is busy — there is
 * no Stop; saying "stop" is a message too.
 *
 * One row: the "+" on the left opens what else a message can carry or
 * do (attach files, schedule it for later); the emoji, the microphone
 * and Send sit on the right. Files (picked, dropped on the window, or a
 * recording) show as chips above the text and go with the next message;
 * a message may be files alone. The smiley opens the emoji, which go in
 * where the caret is.
 *
 * Every conversation uses this one input: a chat with a peko, a chat with
 * a person and a group. A group adds its `@` list through `above` and
 * `onKey`.
 */
export default function Composer({
  value,
  onChange,
  onSend,
  attachments = [],
  onAttach,
  onRemoveAttachment,
  onPasteFiles,
  onSchedule,
  onVoice,
  voiceOff,
  onEscape,
  inputRef,
  placeholder,
  busy = false,
  dragging = false,
  above,
  onKey,
  onCaret,
  inputTestId,
  sendTestId,
  compact = false,
  label,
}: {
  /**
   * In a narrow column (the peko beside a chat): the text and Send only.
   * Files, scheduling, emoji and voice are in the peko's own chat.
   */
  compact?: boolean;
  /** What the input is called, where the page has two (the default names the message). */
  label?: string;
  /** What the empty input says; who the message goes to. */
  placeholder?: string;
  /** A send is going out: the text waits, read-only, and keeps the focus. */
  busy?: boolean;
  /** Files are being dragged over the window. */
  dragging?: boolean;
  /** Shown over the input (a list of names to mention). */
  above?: ReactNode;
  /** Sees a key first; `true` means it was handled here. */
  onKey?: (e: KeyboardEvent<HTMLTextAreaElement>) => boolean;
  /** Where the caret is, as it moves. */
  onCaret?: (position: number) => void;
  inputTestId?: string;
  sendTestId?: string;
  value: string;
  onChange: (value: string) => void;
  onSend: () => void;
  /** Paths of the files going with the next message. */
  attachments?: string[];
  /** Pick files to attach; absent where attaching is unavailable. */
  onAttach?: () => void;
  onRemoveAttachment?: (path: string) => void;
  /** Files pasted into the message (e.g. a screenshot). */
  onPasteFiles?: (files: File[]) => void;
  /** Send what is written at this time instead of now; absent where that is unavailable. */
  onSchedule?: (at: Date) => void;
  /** A voice message was recorded; absent where files cannot be attached. */
  onVoice?: (file: File) => void;
  /** Why a voice message cannot be recorded here, when it cannot. */
  voiceOff?: string;
  /** Escape pressed in the text (e.g. to cancel a reply). */
  onEscape?: () => void;
  /** The textarea, for the page to focus. */
  inputRef?: RefObject<HTMLTextAreaElement | null>;
}) {
  const { t } = useTranslation();
  const ownRef = useRef<HTMLTextAreaElement>(null);
  const ref = inputRef ?? ownRef;
  useAutoGrow(ref, value, MAX_HEIGHT);

  const canSend = (value.trim().length > 0 || attachments.length > 0) && !busy;
  const voice = useVoiceRecorder((file) => onVoice?.(file));
  const canRecord = !!onVoice && canRecordVoice();

  /** Put an emoji where the caret is, and leave the caret after it. */
  function addEmoji(emoji: string) {
    const el = ref.current;
    const next = insertAt(
      value,
      emoji,
      el?.selectionStart ?? value.length,
      el?.selectionEnd ?? value.length,
    );
    onChange(next.text);
    onCaret?.(next.caret);
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(next.caret, next.caret);
    });
  }

  function handleKeyDown(e: React.KeyboardEvent<HTMLTextAreaElement>) {
    if (onKey?.(e)) return;
    if (e.key === "Escape" && onEscape && !e.nativeEvent.isComposing) {
      e.preventDefault();
      onEscape();
      return;
    }
    // Enter sends; Shift+Enter adds a line; an IME composition's Enter
    // confirms the candidate and never sends.
    if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
    e.preventDefault();
    if (canSend) onSend();
  }

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (canSend) onSend();
        // A click on Send leaves you in the text, ready for the next one.
        ref.current?.focus();
      }}
      className={[
        "relative rounded-xl border bg-surface-card transition-colors focus-within:border-accent focus-within:ring-2 focus-within:ring-accent-soft",
        dragging ? "border-accent ring-2 ring-accent-soft" : "border-line-strong",
      ].join(" ")}
    >
      {above}
      <PendingAttachments paths={attachments} onRemove={(path) => onRemoveAttachment?.(path)} />
      {voice.state !== "idle" && (
        <div
          role="status"
          className="flex items-center gap-2 px-4 pt-3 text-sm text-fg-soft"
          data-testid="voice-recording"
        >
          <span className="h-2 w-2 shrink-0 rounded-full bg-lime" aria-hidden="true" />
          <span>{t(voice.state === "saving" ? "chat.voice.saving" : "chat.voice.recording")}</span>
          <span className="font-mono text-xs tabular-nums text-fg-muted">
            {clock(voice.seconds)}
          </span>
          <button
            type="button"
            onClick={voice.cancel}
            disabled={voice.state === "saving"}
            className="btn-ghost btn-sm ml-auto"
          >
            {t("common.cancel")}
          </button>
          <button
            type="button"
            onClick={() => void voice.finish()}
            disabled={voice.state === "saving"}
            className="btn-secondary btn-sm"
          >
            <Square className="h-3.5 w-3.5" aria-hidden="true" />
            {t("chat.voice.finish")}
          </button>
        </div>
      )}
      {voice.failed && (
        <p className="flex items-start gap-2 px-4 pt-3 text-xs text-danger" role="alert">
          <span className="flex-1">{t("chat.voice.failed")}</span>
          <button type="button" onClick={voice.dismiss} className="link shrink-0">
            {t("common.close")}
          </button>
        </p>
      )}
      <div className="flex items-end gap-1 p-1.5">
        {!compact && (
          <ComposerMenu
            onAttach={onAttach}
            onSchedule={onSchedule}
            canSchedule={canSend}
            className="size-8"
          />
        )}
        <textarea
          ref={ref}
          rows={1}
          aria-label={label ?? t("chat.composer.label")}
          spellCheck
          value={value}
          onChange={(e) => {
            onChange(e.target.value);
            onCaret?.(e.target.selectionStart ?? e.target.value.length);
          }}
          onSelect={(e) => onCaret?.(e.currentTarget.selectionStart ?? e.currentTarget.value.length)}
          onKeyDown={handleKeyDown}
          readOnly={busy}
          aria-busy={busy}
          data-testid={inputTestId}
          onPaste={(e) => {
            const files = Array.from(e.clipboardData.files);
            if (files.length === 0 || !onPasteFiles) return;
            e.preventDefault();
            onPasteFiles(files);
          }}
          placeholder={placeholder ?? t("chat.composer.placeholder")}
          className="block max-h-[200px] min-w-0 flex-1 resize-none bg-transparent px-2 py-1.5 text-sm text-fg outline-none placeholder:text-fg-subtle read-only:opacity-50"
        />
        {!compact && <EmojiPicker onPick={addEmoji} />}
        {!compact && canRecord && voice.state === "idle" && (
          <button
            type="button"
            className="btn-icon size-8"
            onClick={() => void voice.start()}
            disabled={!!voiceOff}
            aria-label={t("chat.voice.record")}
            title={voiceOff || t("chat.voice.record")}
          >
            <Mic className="size-4" />
          </button>
        )}
        <button
          type="submit"
          disabled={!canSend}
          aria-label={t("common.send")}
          title={t("chat.composer.sendTitle")}
          data-testid={sendTestId}
          className="btn-primary size-8 p-0 disabled:bg-surface-sunken disabled:text-fg-muted disabled:opacity-100"
        >
          {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <Send className="h-4 w-4" />}
        </button>
      </div>
    </form>
  );
}

/** Seconds as `m:ss`. */
function clock(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
