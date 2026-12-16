import { useEffect, useRef, useState } from "react";
import { StickyNote, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import type { Annotation } from "../../lib/api";
import { pekoIdentity } from "../../lib/pekoIdentity";
import type { ActorDisplay } from "../../hooks/usePekoDirectory";
import { PersonFace } from "../PersonFace";
import PekoAvatar from "../peko/PekoAvatar";

/** What the engine said, as a sentence: its `[code]` is for programs. */
export function engineSentence(err: unknown): string {
  const text = err instanceof Error ? err.message : String(err);
  return text
    .replace(/^Couldn't send the message: /, "")
    .replace(/^receive failed: /, "")
    .replace(/^\[[a-z_]+\]\s*/, "");
}

/**
 * The notes on a message (runtime ADR-155 D1), under it: what one of
 * your pekos, or you, wrote there for you alone. Each is a quiet line:
 * its author's face, its label if it has one, and its text, whole. The
 * face's tooltip says whose it is and that nobody else sees it. Pointing
 * at a note, or reaching it with the keyboard, shows the button that
 * removes it.
 */
export function MessageNotes({
  notes,
  resolve,
  onRemove,
}: {
  notes: Annotation[];
  /** Who an address is: one of your pekos, or you. */
  resolve: (address: string) => ActorDisplay;
  /** Remove a note; absent: read only. */
  onRemove?: (id: string) => Promise<void>;
}) {
  const [error, setError] = useState<string | null>(null);
  if (notes.length === 0) return null;
  return (
    <>
      <ul className="mt-1 space-y-1" data-testid="message-notes">
        {notes.map((note) => (
          <NoteLine
            key={note.id}
            note={note}
            who={resolve(note.by)}
            onRemove={
              onRemove
                ? () => {
                    setError(null);
                    onRemove(note.id).catch((err) => setError(engineSentence(err)));
                  }
                : undefined
            }
          />
        ))}
      </ul>
      {error && (
        <p role="alert" className="mt-0.5 text-xs text-danger">
          {error}
        </p>
      )}
    </>
  );
}

function NoteLine({
  note,
  who,
  onRemove,
}: {
  note: Annotation;
  who: ActorDisplay;
  onRemove?: () => void;
}) {
  const { t } = useTranslation();
  // A peko of yours by the name it shows; one that is gone by the name the engine kept.
  const name = who.isYou || who.peko ? who.label : (note.byName ?? who.label);
  const whose = who.isYou ? t("chat.notes.yours") : t("chat.notes.whose", { name });
  return (
    <li className="group/note flex items-start gap-1.5 text-sm text-fg-muted" data-testid="message-note">
      <span title={whose} className="mt-0.5 inline-flex shrink-0" data-testid="message-note-face">
        {who.isYou ? (
          <PersonFace name={who.label} isYou size="xs" />
        ) : (
          <PekoAvatar peko={who.peko ?? pekoIdentity({ name })} size="xs" />
        )}
        <span className="sr-only">{whose}</span>
      </span>
      {note.label && <span className="badge-neutral shrink-0">{note.label}</span>}
      <p className="min-w-0 whitespace-pre-wrap break-words">{note.text}</p>
      {onRemove && (
        <button
          type="button"
          onClick={onRemove}
          aria-label={t("chat.notes.remove")}
          title={t("chat.notes.remove")}
          data-testid="message-note-remove"
          className="inline-flex h-5 w-5 shrink-0 items-center justify-center rounded text-fg-subtle opacity-0 transition-colors hover:bg-surface-sunken hover:text-fg focus-visible:opacity-100 group-hover/note:opacity-100"
        >
          <X className="h-3.5 w-3.5" />
        </button>
      )}
    </li>
  );
}

/**
 * Where you write a note of your own, right under the message: one
 * line. Enter saves it, Escape puts it away, and so does a click on
 * anything else while it is empty. You have one note of your own on a
 * message, so the field starts with it (`initial`) when there is one,
 * and saving replaces it.
 */
export function NoteInput({
  initial = "",
  onSave,
  onClose,
}: {
  /** Your note already on this message, to change. */
  initial?: string;
  onSave: (text: string) => Promise<void>;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const [text, setText] = useState(initial);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Left empty for something else, it goes away: once the click that
  // left it has landed, so nothing moves under the pointer on its way.
  const box = useRef<HTMLDivElement>(null);
  const empty = !text.trim() && !saving;
  useEffect(() => {
    if (!empty) return;
    const away = (e: MouseEvent) => {
      if (!box.current?.contains(e.target as Node)) onClose();
    };
    document.addEventListener("click", away, true);
    return () => document.removeEventListener("click", away, true);
    // `onClose` is the row's own closure.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [empty]);

  async function save() {
    const note = text.trim();
    if (!note || saving) return;
    setSaving(true);
    setError(null);
    try {
      await onSave(note);
      onClose();
    } catch (err) {
      setError(engineSentence(err));
      setSaving(false);
    }
  }

  return (
    <div ref={box} className="mt-1" data-testid="message-note-input">
      <div className="flex items-center gap-1.5">
        {/* As wide as a note's face, so its words begin where theirs do. */}
        <span className="inline-flex w-4 shrink-0 justify-center text-fg-muted">
          <StickyNote className="h-3.5 w-3.5" aria-hidden />
        </span>
        <input
          autoFocus
          type="text"
          value={text}
          maxLength={2000}
          disabled={saving}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              e.preventDefault();
              void save();
            } else if (e.key === "Escape") {
              e.stopPropagation();
              onClose();
            }
          }}
          placeholder={t("chat.notes.placeholder")}
          aria-label={t("chat.notes.add")}
          aria-invalid={!!error}
          className={`input input-sm max-w-md ${error ? "border-danger" : ""}`}
        />
      </div>
      {error && (
        <p role="alert" className="ml-[1.375rem] mt-1 text-xs text-danger">
          {error}
        </p>
      )}
    </div>
  );
}

/** How long "Asked …" stays under a message (ms). */
const ASKED_MS = 6000;

/**
 * Under a message you just asked a peko about: that it was asked, and a
 * way to its chat, for a few seconds.
 */
export function AskedLine({
  name,
  onOpenChat,
  onDone,
}: {
  name: string;
  onOpenChat: () => void;
  onDone: () => void;
}) {
  const { t } = useTranslation();
  useEffect(() => {
    const timer = window.setTimeout(onDone, ASKED_MS);
    return () => window.clearTimeout(timer);
    // `onDone` is the row's own closure; the line is shown once.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return (
    <p role="status" className="mt-1 flex items-center gap-2 text-xs text-fg-muted" data-testid="message-asked">
      <span>{t("chat.ask.asked", { name })}</span>
      <button type="button" onClick={onOpenChat} className="link">
        {t("chat.ask.openChat")}
      </button>
    </p>
  );
}
