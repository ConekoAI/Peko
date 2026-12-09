import { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, Forward, Loader2, Paperclip, Search, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useModalA11y } from "../../hooks/useModalA11y";
import { useForwardDestinations, useForwardTo, type ForwardRow } from "../../hooks/useForward";
import { groupMonogram } from "../../lib/format";
import {
  MAX_FILES_PER_MESSAGE,
  forwardParts,
  missingFiles,
  senderLabel,
  sentAt,
  type PickedMessage,
} from "../../lib/pickedMessages";
import { PersonFace } from "../PersonFace";
import PekoAvatar from "../peko/PekoAvatar";

/** How many chats one forward can go to. */
export const MAX_DESTINATIONS = 5;

/** The conversation the picked messages come from. */
export interface ForwardSource {
  /** Its `conversationKey`: it is not offered as a destination. */
  key: string;
  /** Its name: the peko, the person, or the group. */
  label: string;
  /** A group, not a chat with one peko or person. */
  group?: boolean;
}

interface Props {
  open: boolean;
  /** The picked messages, in the chat's order. */
  messages: PickedMessage[];
  from: ForwardSource;
  /**
   * They went out. To one chat, that chat is opening; to several, none
   * opens and `stayed` names them.
   */
  onForwarded: (stayed?: string[]) => void;
  onCancel: () => void;
}

/**
 * Forward picked messages to another conversation (issue #817): a peko's
 * chat, a group, or a DM with a person, from any of the three. Top to
 * bottom it reads as the act does: find the chat (search, then every
 * chat by kind, each with its face), see what goes (the messages, quoted
 * under a rule, in the chat's order), add a line of your own if you
 * like, and forward. Nothing is sent until a chat is chosen and the
 * button is pressed. Up to `MAX_DESTINATIONS` chats can be chosen: one
 * opens once it has the messages; with several you stay where you are.
 */
export default function ForwardModal(props: Props) {
  // Closed, it asks for nothing: the lists are read when it opens.
  return props.open ? <ForwardDialog {...props} /> : null;
}

function ForwardDialog({ open, messages, from, onForwarded, onCancel }: Props) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const hintId = useId();
  const sections = useForwardDestinations(from.key);
  const forwardTo = useForwardTo();
  const [search, setSearch] = useState("");
  // The chosen chats, by key, in the order they were chosen.
  const [picked, setPicked] = useState<string[]>([]);
  const [note, setNote] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Whether the dialog is still up when a send settles.
  const mounted = useRef(true);
  useEffect(
    () => () => {
      mounted.current = false;
    },
    [],
  );
  useModalA11y(open, containerRef, onCancel);

  const shown = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return sections;
    return sections
      .map((s) => ({
        ...s,
        rows: s.rows.filter(
          (d) =>
            d.label.toLowerCase().includes(q) || (d.kind === "peko" && d.peko.toLowerCase().includes(q)),
        ),
      }))
      .filter((s) => s.rows.length > 0);
  }, [sections, search]);

  const parts = useMemo(
    () =>
      forwardParts(messages, {
        header: t(from.group ? "chat.select.headerGroup" : "chat.select.header", { name: from.label }),
        continued: (part, of) =>
          t(from.group ? "chat.select.continuedGroup" : "chat.select.continued", {
            name: from.label,
            part,
            of,
          }),
        files: t("chat.select.files"),
        notHere: t("chat.select.notHere"),
      }),
    [messages, from.label, from.group, t],
  );

  const allRows = sections.flatMap((s) => s.rows);
  const destinations = picked
    .map((key) => allRows.find((d) => d.key === key))
    .filter((d): d is ForwardRow => !!d);
  const full = destinations.length >= MAX_DESTINATIONS;
  const missing = missingFiles(messages);

  function toggle(key: string) {
    setError(null);
    setPicked((prev) =>
      prev.includes(key)
        ? prev.filter((k) => k !== key)
        : prev.length >= MAX_DESTINATIONS
          ? prev
          : [...prev, key],
    );
  }

  async function send() {
    if (destinations.length === 0 || sending) return;
    setSending(true);
    setError(null);
    // What you add goes first, above the forwarded messages.
    const own = note.trim();
    const out =
      own && parts.length > 0
        ? [{ ...parts[0], text: `${own}\n\n${parts[0].text}` }, ...parts.slice(1)]
        : parts;
    // One chat opens once it has them. Several are sent in turn and none
    // opens; one that fails does not stop the rest.
    const open = destinations.length === 1;
    const failed: { row: ForwardRow; reason: string }[] = [];
    for (const row of destinations) {
      try {
        await forwardTo(row, out, open);
      } catch (err) {
        failed.push({ row, reason: err instanceof Error ? err.message : String(err) });
      }
    }
    if (failed.length === 0) {
      onForwarded(open ? undefined : destinations.map((d) => d.label));
      return;
    }
    if (!mounted.current) return;
    // Those that went are done: only the ones that didn't stay chosen.
    setPicked(failed.map((f) => f.row.key));
    setError(
      failed
        .map((f) => t("chat.select.forwardFailed", { name: f.row.label, reason: f.reason }))
        .join("\n"),
    );
    setSending(false);
  }

  return createPortal(
    <div
      ref={containerRef}
      className="modal-backdrop"
      onClick={(e) => {
        if (e.target === e.currentTarget) onCancel();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        aria-describedby={hintId}
        className="modal-panel flex max-h-[85vh] w-full max-w-md flex-col"
      >
        <div className="flex shrink-0 items-start gap-3 px-5 pb-3 pt-4">
          <div className="min-w-0 flex-1">
            <h2 id={titleId} className="modal-title">
              {t("chat.select.forwardTitle")}
            </h2>
            <p id={hintId} className="mt-0.5 text-xs text-fg-muted">
              {t("chat.select.forwardHint", { max: MAX_DESTINATIONS })}
            </p>
          </div>
          <button
            type="button"
            onClick={onCancel}
            aria-label={t("common.close")}
            title={t("common.close")}
            className="btn-icon -mr-2 -mt-1"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="shrink-0 px-5 pb-2">
          <div className="relative">
            <Search className="pointer-events-none absolute left-3 top-1/2 h-4 w-4 -translate-y-1/2 text-fg-subtle" />
            <input
              autoFocus
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t("chat.select.search")}
              aria-label={t("chat.select.search")}
              className="input pl-9"
            />
          </div>
        </div>

        <div
          role="group"
          aria-label={t("chat.select.to")}
          data-testid="forward-destinations"
          className="h-72 min-h-24 shrink overflow-y-auto px-3 pb-2"
        >
          {shown.length === 0 ? (
            <p className="px-2 py-10 text-center text-sm text-fg-subtle">
              {sections.length === 0 ? t("chat.select.noPekos") : t("chat.select.noMatch")}
            </p>
          ) : (
            shown.map((s) => (
              <div key={s.id} data-testid={`forward-section-${s.id}`}>
                <p className="eyebrow px-2 pb-1 pt-3">{s.title}</p>
                {s.rows.map((d) => (
                  <DestinationRow
                    key={d.key}
                    row={d}
                    picked={picked.includes(d.key)}
                    disabled={full && !picked.includes(d.key)}
                    onPick={() => toggle(d.key)}
                  />
                ))}
              </div>
            ))
          )}
        </div>

        <div className="shrink-0 border-t border-line px-5 pt-3">
          {full && (
            <p data-testid="forward-limit" className="mb-2 text-xs text-fg-muted">
              {t("chat.select.limit", { max: MAX_DESTINATIONS })}
            </p>
          )}
          {messages.length > 1 && (
            <p className="mb-1.5 text-xs font-medium text-fg-muted">
              {t("chat.select.review", { count: messages.length })}
            </p>
          )}
          <ul
            data-testid="forward-review"
            className="max-h-28 space-y-2 overflow-y-auto border-l-2 border-line-strong pl-3"
          >
            {messages.map((m) => (
              <li key={m.id}>
                <p className="flex items-baseline gap-2 text-xs">
                  <span className="truncate font-semibold text-fg">{senderLabel(m)}</span>
                  <span className="shrink-0 text-2xs text-fg-subtle">{sentAt(m.timestamp)}</span>
                </p>
                {m.text && (
                  <p className="line-clamp-2 whitespace-pre-wrap break-words text-xs text-fg-muted">
                    {m.text}
                  </p>
                )}
                {m.attachments.length > 0 && (
                  <p className="mt-0.5 flex items-center gap-1 text-2xs text-fg-subtle">
                    <Paperclip className="h-3 w-3 shrink-0" />
                    <span className="truncate">{m.attachments.map((a) => a.name).join(", ")}</span>
                  </p>
                )}
              </li>
            ))}
          </ul>
          {missing > 0 && (
            <p data-testid="forward-missing" className="mt-2 text-xs text-warn">
              {t("chat.select.missing", { count: missing })}
            </p>
          )}
          {parts.length > 1 && (
            <p data-testid="forward-parts" className="mt-2 text-xs text-fg-muted">
              {t("chat.select.parts", { max: MAX_FILES_PER_MESSAGE, count: parts.length })}
            </p>
          )}
          {error && (
            <p
              role="alert"
              data-testid="forward-error"
              className="mt-2 whitespace-pre-line break-words text-xs text-danger"
            >
              {error}
            </p>
          )}
        </div>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            void send();
          }}
          className="flex shrink-0 items-center gap-2 px-5 pb-4 pt-3"
        >
          <input
            type="text"
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder={t("chat.select.note")}
            aria-label={t("chat.select.note")}
            className="input min-w-0 flex-1"
          />
          <button
            type="submit"
            disabled={destinations.length === 0 || sending}
            className="btn-primary max-w-[55%] shrink-0"
            data-testid="forward-confirm"
          >
            {sending ? (
              <Loader2 className="h-3.5 w-3.5 shrink-0 animate-spin" />
            ) : (
              <Forward className="h-3.5 w-3.5 shrink-0" />
            )}
            <span className="truncate">
              {destinations.length === 0
                ? t("chat.select.confirmNone")
                : destinations.length === 1
                  ? t("chat.select.confirm", { name: destinations[0].label })
                  : t("chat.select.confirmMany", { count: destinations.length })}
            </span>
          </button>
        </form>
      </div>
    </div>,
    document.body,
  );
}

/** One chat to forward to: its face, its name, a line about it, and whether it is chosen. */
function DestinationRow({
  row,
  picked,
  disabled,
  onPick,
}: {
  row: ForwardRow;
  picked: boolean;
  /** As many are chosen as one forward goes to. */
  disabled: boolean;
  onPick: () => void;
}) {
  return (
    <button
      type="button"
      role="checkbox"
      aria-checked={picked}
      disabled={disabled}
      onClick={onPick}
      className={[
        "flex w-full items-center gap-3 rounded-lg px-2 py-1.5 text-left transition-colors disabled:opacity-40",
        picked ? "bg-brand-soft" : "enabled:hover:bg-surface-sunken",
      ].join(" ")}
    >
      <span aria-hidden="true" className="flex shrink-0">
        <DestinationFace row={row} />
      </span>
      <span className="min-w-0 flex-1">
        <span className="block truncate text-sm font-medium text-fg">{row.label}</span>
        {row.detail && <span className="block truncate text-xs text-fg-subtle">{row.detail}</span>}
      </span>
      <span
        aria-hidden="true"
        className={[
          "flex h-5 w-5 shrink-0 items-center justify-center rounded-md border transition-colors",
          picked ? "border-brand bg-brand text-brand-fg" : "border-line-strong",
        ].join(" ")}
      >
        {picked && <Check className="h-3 w-3" strokeWidth={3} />}
      </span>
    </button>
  );
}

function DestinationFace({ row }: { row: ForwardRow }) {
  const face = row.face;
  if (face.kind === "peko") return <PekoAvatar peko={face.identity} size="md" />;
  if (face.kind === "person") return <PersonFace address={face.address} name={row.label} size="md" />;
  return <span className="tile h-8 w-8 text-xs">{groupMonogram(row.label)}</span>;
}
