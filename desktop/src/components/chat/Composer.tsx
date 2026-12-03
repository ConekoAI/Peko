import { useEffect, useRef, useState, type RefObject } from "react";
import { Check, ChevronUp, Send, Square } from "lucide-react";
import { useTranslation } from "react-i18next";

import { PendingAttachments } from "./Attachments";
import ComposerMenu from "./ComposerMenu";
import EmojiPicker from "./EmojiPicker";
import { useAutoGrow } from "../../hooks/useAutoGrow";
import { useVoiceRecorder } from "../../hooks/useVoiceRecorder";
import { insertAt } from "../../lib/emoji";
import { canRecordVoice } from "../../lib/voice";

/** A configured model the picker offers for one message. */
export interface ComposerModel {
  id: string;
  displayName: string;
}

/** Max textarea height before it scrolls, in px. */
const MAX_HEIGHT = 200;

/**
 * The chat input: a textarea that grows with its text, where Enter
 * sends and Shift+Enter adds a line, plus a per-message model
 * picker. It is always open: a message sent while the peko works
 * reaches it at once, like writing to a person who is busy — there is
 * no Stop; saying "stop" is a message too.
 *
 * The "+" opens what else a message can carry or do: attach files,
 * schedule it for later, record a voice message. Files (picked, dropped
 * on the window, or a recording) show as chips above the text and go
 * with the next message; a message may be files alone. The smiley opens
 * the emoji, which go in where the caret is.
 */
export default function Composer({
  value,
  onChange,
  onSend,
  models,
  model,
  onModelChange,
  attachments = [],
  onAttach,
  onRemoveAttachment,
  onPasteFiles,
  onSchedule,
  onVoice,
  voiceOff,
  onEscape,
  inputRef,
}: {
  value: string;
  onChange: (value: string) => void;
  onSend: () => void;
  models: ComposerModel[];
  /** The model the next message goes to, one of `models`. */
  model: string | null;
  onModelChange: (model: string) => void;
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

  const canSend = value.trim().length > 0 || attachments.length > 0;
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
    requestAnimationFrame(() => {
      el?.focus();
      el?.setSelectionRange(next.caret, next.caret);
    });
  }

  function handleKeyDown(e: React.KeyboardEvent<HTMLTextAreaElement>) {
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
      className="rounded-xl border border-line-strong bg-surface-card transition-colors focus-within:border-accent focus-within:ring-2 focus-within:ring-accent-soft"
    >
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
      <textarea
        ref={ref}
        rows={1}
        aria-label={t("chat.composer.label")}
        spellCheck
        value={value}
        onChange={(e) => onChange(e.target.value)}
        onKeyDown={handleKeyDown}
        onPaste={(e) => {
          const files = Array.from(e.clipboardData.files);
          if (files.length === 0 || !onPasteFiles) return;
          e.preventDefault();
          onPasteFiles(files);
        }}
        placeholder={t("chat.composer.placeholder")}
        className="block max-h-[200px] w-full resize-none bg-transparent px-4 pt-3 pb-1 text-sm text-fg outline-none placeholder:text-fg-subtle"
      />
      <div className="flex items-center gap-2 px-2 pb-2">
        <ComposerMenu
          onAttach={onAttach}
          onSchedule={onSchedule}
          canSchedule={canSend}
          onRecord={canRecord && voice.state === "idle" ? () => void voice.start() : undefined}
          recordOff={voiceOff}
        />
        {models.length > 0 && (
          <ModelPicker models={models} value={model} onChange={onModelChange} />
        )}
        <span className="ml-auto hidden text-2xs text-fg-subtle sm:inline">
          {t("chat.composer.hint")}
        </span>
        <EmojiPicker onPick={addEmoji} />
        <button
          type="submit"
          disabled={!canSend}
          aria-label={t("common.send")}
          title={t("chat.composer.sendTitle")}
          className="btn-primary h-8 w-8 p-0"
        >
          <Send className="h-4 w-4" />
        </button>
      </div>
    </form>
  );
}

/** Seconds as `m:ss`. */
function clock(seconds: number): string {
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}

/**
 * The model for the next message: a small button naming it, opening a
 * menu of the configured models upward, above the composer, so it stays
 * inside the window.
 */
function ModelPicker({
  models,
  value,
  onChange,
}: {
  models: ComposerModel[];
  value: string | null;
  onChange: (model: string) => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const current = models.find((m) => m.id === value) ?? models[0];

  useEffect(() => {
    if (!open) return;
    function onDown(e: MouseEvent) {
      if (!rootRef.current?.contains(e.target as Node)) setOpen(false);
    }
    function onKey(e: KeyboardEvent) {
      if (e.key === "Escape") setOpen(false);
    }
    document.addEventListener("mousedown", onDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <div ref={rootRef} className="relative min-w-0">
      <button
        type="button"
        aria-label={t("chat.composer.modelLabel")}
        aria-haspopup="listbox"
        aria-expanded={open}
        title={t("chat.composer.modelLabel")}
        onClick={() => setOpen((o) => !o)}
        className="inline-flex max-w-[14rem] items-center gap-1 rounded-md px-2 py-1 text-xs text-fg-muted transition-colors hover:bg-surface-sunken hover:text-fg-soft"
      >
        <span className="truncate">{current?.displayName}</span>
        <ChevronUp
          className={`h-3.5 w-3.5 shrink-0 transition-transform ${open ? "" : "rotate-180"}`}
          aria-hidden="true"
        />
      </button>
      {open && (
        <div
          role="listbox"
          aria-label={t("chat.composer.modelLabel")}
          className="popover absolute bottom-full left-0 z-20 mb-2 max-h-64 w-max min-w-48 max-w-xs overflow-y-auto"
        >
          {models.map((m) => {
            const selected = m.id === current?.id;
            return (
              <button
                key={m.id}
                type="button"
                role="option"
                aria-selected={selected}
                onClick={() => {
                  setOpen(false);
                  if (!selected) onChange(m.id);
                }}
                className={`menu-item py-1.5 text-xs ${selected ? "text-fg" : ""}`}
              >
                <span className="min-w-0 flex-1 truncate">{m.displayName}</span>
                <Check
                  className={`h-3.5 w-3.5 shrink-0 text-brand-text ${selected ? "" : "invisible"}`}
                  aria-hidden="true"
                />
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}
