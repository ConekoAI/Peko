import { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Forward, Paperclip, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useModalA11y } from "../../hooks/useModalA11y";
import { usePrincipals } from "../../hooks/usePrincipals";
import { useRemotePrincipals } from "../../hooks/useRemotePrincipals";
import {
  MAX_FILES_PER_MESSAGE,
  forwardParts,
  missingFiles,
  senderLabel,
  sentAt,
  type ForwardPart,
  type PickedMessage,
} from "../../lib/pickedMessages";

/** A peko's chat to forward to. */
export interface ForwardDestination {
  peko: string;
  runtimeId: string;
  /** How the list and the button name it. */
  label: string;
}

/**
 * Forward picked messages to another peko's chat (issue #817). The
 * dialog shows what was picked, each message with its sender, time and
 * files, in the chat's order, then asks which chat it goes to: nothing
 * is sent until a destination is chosen and "Forward to …" is pressed.
 */
export default function ForwardModal({
  open,
  messages,
  from,
  onForward,
  onCancel,
}: {
  open: boolean;
  /** The picked messages, in the chat's order. */
  messages: PickedMessage[];
  /** The chat they come from: its peko and where that peko runs. */
  from: { peko: string; runtimeId: string; label: string };
  onForward: (to: ForwardDestination, parts: ForwardPart[]) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const { data: principals } = usePrincipals();
  const { data: remotes } = useRemotePrincipals();
  const [search, setSearch] = useState("");
  const [picked, setPicked] = useState<string | null>(null);
  useModalA11y(open, containerRef, onCancel);
  useEffect(() => {
    if (!open) return;
    setSearch("");
    setPicked(null);
  }, [open]);

  const destinations = useMemo(() => {
    const rows: (ForwardDestination & { key: string; detail: string })[] = [];
    for (const p of principals ?? []) {
      rows.push({
        key: `local/${p.name}`,
        peko: p.name,
        runtimeId: "local",
        label: p.name,
        detail: p.description ?? "",
      });
    }
    for (const r of remotes ?? []) {
      rows.push({
        key: `${r.runtimeId}/${r.principalName}`,
        peko: r.principalName,
        runtimeId: r.runtimeId,
        label: r.displayName || r.principalName,
        detail: r.runtimeName ? t("chat.onComputer", { computer: r.runtimeName }) : (r.description ?? ""),
      });
    }
    // "Another chat": not the one the messages are in.
    return rows.filter((d) => !(d.peko === from.peko && d.runtimeId === from.runtimeId));
  }, [principals, remotes, from.peko, from.runtimeId, t]);

  const shown = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return destinations;
    return destinations.filter(
      (d) => d.label.toLowerCase().includes(q) || d.peko.toLowerCase().includes(q),
    );
  }, [destinations, search]);

  const parts = useMemo(
    () =>
      forwardParts(messages, {
        header: t("chat.select.header", { name: from.label }),
        continued: (part, of) => t("chat.select.continued", { name: from.label, part, of }),
        files: t("chat.select.files"),
        notHere: t("chat.select.notHere"),
      }),
    [messages, from.label, t],
  );

  if (!open) return null;

  const destination = destinations.find((d) => d.key === picked) ?? null;
  const missing = missingFiles(messages);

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
              className="mt-2 max-h-48 overflow-y-auto rounded-lg border border-line"
            >
              {shown.length === 0 ? (
                <p className="px-3 py-4 text-center text-xs text-fg-subtle">
                  {destinations.length === 0 ? t("chat.select.noPekos") : t("chat.select.noMatch")}
                </p>
              ) : (
                shown.map((d) => (
                  <button
                    key={d.key}
                    type="button"
                    role="radio"
                    aria-checked={picked === d.key}
                    onClick={() => setPicked(d.key)}
                    className={[
                      "flex w-full items-baseline gap-2 border-b border-line px-3 py-2 text-left text-sm transition-colors last:border-b-0",
                      picked === d.key
                        ? "bg-brand-soft text-brand-text"
                        : "text-fg-soft hover:bg-surface-sunken",
                    ].join(" ")}
                  >
                    <span className="shrink-0 font-medium">{d.label}</span>
                    {d.detail && <span className="min-w-0 truncate text-xs text-fg-subtle">{d.detail}</span>}
                  </button>
                ))
              )}
            </div>
          </section>
        </div>

        <div className="modal-footer shrink-0">
          <button type="button" onClick={onCancel} className="btn-secondary">
            {t("common.cancel")}
          </button>
          <button
            type="button"
            disabled={!destination}
            onClick={() => destination && onForward(destination, parts)}
            className="btn-primary"
            data-testid="forward-confirm"
          >
            <Forward className="h-3.5 w-3.5" />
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
