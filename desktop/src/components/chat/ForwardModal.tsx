import { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Forward, Loader2, Paperclip, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useModalA11y } from "../../hooks/useModalA11y";
import { useForwardDestinations, useForwardTo } from "../../hooks/useForward";
import {
  MAX_FILES_PER_MESSAGE,
  forwardParts,
  missingFiles,
  senderLabel,
  sentAt,
  type PickedMessage,
} from "../../lib/pickedMessages";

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
  /** They went out, and their destination is opening. */
  onForwarded: () => void;
  onCancel: () => void;
}

/**
 * Forward picked messages to another conversation (issue #817): a peko's
 * chat, a group, or a DM with a person, from any of the three. The dialog
 * shows what was picked, each message with its sender, time and files,
 * in the chat's order, then asks where it goes: nothing is sent until a
 * destination is chosen and "Forward to …" is pressed.
 */
export default function ForwardModal(props: Props) {
  // Closed, it asks for nothing: the lists are read when it opens.
  return props.open ? <ForwardDialog {...props} /> : null;
}

function ForwardDialog({ open, messages, from, onForwarded, onCancel }: Props) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const sections = useForwardDestinations(from.key);
  const forwardTo = useForwardTo();
  const [search, setSearch] = useState("");
  const [picked, setPicked] = useState<string | null>(null);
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

  const destination = sections.flatMap((s) => s.rows).find((d) => d.key === picked) ?? null;
  const missing = missingFiles(messages);

  async function send() {
    if (!destination || sending) return;
    setSending(true);
    setError(null);
    try {
      await forwardTo(destination, parts);
      onForwarded();
    } catch (err) {
      const reason = err instanceof Error ? err.message : String(err);
      if (mounted.current) {
        setError(t("chat.select.forwardFailed", { name: destination.label, reason }));
      }
    } finally {
      if (mounted.current) setSending(false);
    }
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
        className="modal-panel flex max-h-[85vh] w-full max-w-lg flex-col"
      >
        <div className="modal-header shrink-0">
          <h2 id={titleId} className="modal-title flex-1">
            {t("chat.select.forwardTitle")}
          </h2>
          <button
            type="button"
            onClick={onCancel}
            aria-label={t("common.close")}
            title={t("common.close")}
            className="btn-icon -mr-2"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto px-5 py-4 text-sm text-fg-soft">
          <section>
            <p className="field-label">{t("chat.select.review", { count: messages.length })}</p>
            <ul
              data-testid="forward-review"
              className="mt-1.5 max-h-48 divide-y divide-line overflow-y-auto rounded-lg border border-line"
            >
              {messages.map((m) => (
                <li key={m.id} className="px-3 py-2">
                  <p className="flex items-baseline gap-2 text-xs">
                    <span className="font-semibold text-fg">{senderLabel(m)}</span>
                    <span className="text-fg-subtle">{sentAt(m.timestamp)}</span>
                  </p>
                  {m.text && (
                    <p className="mt-0.5 line-clamp-2 whitespace-pre-wrap break-words text-xs text-fg-muted">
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
              <p data-testid="forward-missing" className="mt-1.5 text-xs text-warn">
                {t("chat.select.missing", { count: missing })}
              </p>
            )}
            {parts.length > 1 && (
              <p data-testid="forward-parts" className="mt-1.5 text-xs text-fg-muted">
                {t("chat.select.parts", { max: MAX_FILES_PER_MESSAGE, count: parts.length })}
              </p>
            )}
          </section>

          <section>
            <p className="field-label">{t("chat.select.to")}</p>
            <input
              autoFocus
              type="text"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder={t("chat.select.search")}
              aria-label={t("chat.select.search")}
              className="input mt-1.5"
            />
            <div
              role="radiogroup"
              aria-label={t("chat.select.to")}
              data-testid="forward-destinations"
              className="mt-2 max-h-56 overflow-y-auto rounded-lg border border-line"
            >
              {shown.length === 0 ? (
                <p className="px-3 py-4 text-center text-xs text-fg-subtle">
                  {sections.length === 0 ? t("chat.select.noPekos") : t("chat.select.noMatch")}
                </p>
              ) : (
                shown.map((s) => (
                  <div key={s.id} data-testid={`forward-section-${s.id}`}>
                    <p className="border-b border-line bg-surface-raised px-3 py-1 text-2xs font-semibold uppercase tracking-wide text-fg-subtle">
                      {s.title}
                    </p>
                    {s.rows.map((d) => (
                      <button
                        key={d.key}
                        type="button"
                        role="radio"
                        aria-checked={picked === d.key}
                        onClick={() => setPicked(d.key)}
                        className={[
                          "flex w-full items-baseline gap-2 border-b border-line px-3 py-2 text-left text-sm transition-colors",
                          picked === d.key
                            ? "bg-brand-soft text-brand-text"
                            : "text-fg-soft hover:bg-surface-sunken",
                        ].join(" ")}
                      >
                        <span className="shrink-0 font-medium">{d.label}</span>
                        {d.detail && (
                          <span className="min-w-0 truncate text-xs text-fg-subtle">{d.detail}</span>
                        )}
                      </button>
                    ))}
                  </div>
                ))
              )}
            </div>
            {error && (
              <p role="alert" data-testid="forward-error" className="mt-1.5 break-words text-xs text-danger">
                {error}
              </p>
            )}
          </section>
        </div>

        <div className="modal-footer shrink-0">
          <button type="button" onClick={onCancel} className="btn-secondary">
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={!destination || sending}
            onClick={() => void send()}
            className="btn-primary"
            data-testid="forward-confirm"
          >
            {sending ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Forward className="h-3.5 w-3.5" />}
            {destination
              ? t("chat.select.confirm", { name: destination.label })
              : t("chat.select.confirmNone")}
          </button>
        </div>
      </div>
    </div>,
    document.body,
  );
}
