import { useState, type ReactNode } from "react";
import { Clock, Paperclip, Pencil, Send, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";
import { useScheduled } from "../../hooks/useScheduled";
import { whenLabel } from "../../lib/schedule";
import type { ScheduledMessage } from "../../lib/api";
import ScheduleModal from "./ScheduleModal";

/**
 * Messages waiting to be sent, one row each: when it goes out, what it
 * says, and four things to do with it — send it now, change what it
 * says, change when it goes, or cancel it. A message the engine could
 * not send shows the reason in place of its time.
 *
 * `destination` names where a message goes, for a list that spans
 * conversations.
 */
export default function ScheduledList({
  messages,
  destination,
  className = "",
}: {
  messages: ScheduledMessage[];
  destination?: (message: ScheduledMessage) => ReactNode;
  className?: string;
}) {
  const { update, cancel, sendNow } = useScheduled("all");
  const [retiming, setRetiming] = useState<ScheduledMessage | null>(null);
  const { t } = useTranslation();
  const busy = update.isPending || cancel.isPending || sendNow.isPending;
  const error = (update.error ?? cancel.error ?? sendNow.error)?.message;

  return (
    <>
      <ul className={`divide-y divide-line ${className}`}>
        {messages.map((m) => (
          <Row
            key={m.id}
            message={m}
            destination={destination?.(m)}
            busy={busy}
            onSendNow={() => sendNow.mutate(m.id)}
            onSaveText={(text) => update.mutateAsync({ id: m.id, text })}
            onRetime={() => setRetiming(m)}
            onCancel={() => cancel.mutate(m.id)}
          />
        ))}
      </ul>
      {error && (
        <p className="border-t border-line px-3 py-1.5 text-xs text-danger" role="alert">
          {error}
        </p>
      )}
      <ScheduleModal
        open={!!retiming}
        title={t("chat.schedule.changeTime")}
        confirmLabel={t("chat.schedule.update")}
        initial={retiming && !retiming.error ? new Date(retiming.deliver_at) : undefined}
        onCancel={() => setRetiming(null)}
        onSchedule={(at) => {
          if (retiming) update.mutate({ id: retiming.id, deliverAt: at });
          setRetiming(null);
        }}
      />
    </>
  );
}

function Row({
  message,
  destination,
  busy,
  onSendNow,
  onSaveText,
  onRetime,
  onCancel,
}: {
  message: ScheduledMessage;
  destination?: ReactNode;
  busy: boolean;
  onSendNow: () => void;
  onSaveText: (text: string) => Promise<unknown>;
  onRetime: () => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const [draft, setDraft] = useState<string | null>(null);
  const editing = draft !== null;
  const files = message.attachments;
  // A message is its text or its files: text may go only if files stay.
  const canSave = editing && (draft.trim().length > 0 || files.length > 0);

  async function save() {
    if (!canSave || draft === null) return;
    const text = draft.trim();
    if (text !== message.text) {
      try {
        await onSaveText(text);
      } catch {
        // The list says why; the text stays open to try again.
        return;
      }
    }
    setDraft(null);
  }

  return (
    <li className="px-3 py-2 text-xs" data-testid="scheduled-message">
      <div className="flex items-center gap-1">
        <div className="min-w-0 flex-1">
          {destination && <p className="truncate font-medium text-fg-soft">{destination}</p>}
          {message.error ? (
            <p className="text-2xs text-danger">
              {t("chat.schedule.notSentBecause", { reason: message.error })}
            </p>
          ) : (
            <p className="text-2xs text-fg-subtle">
              {whenLabel(new Date(message.deliver_at), currentLocale())}
            </p>
          )}
        </div>
        <Act label={t("chat.schedule.sendNow")} disabled={busy} onClick={onSendNow}>
          <Send className="h-3.5 w-3.5" />
        </Act>
        <Act
          label={t("chat.schedule.editMessage")}
          disabled={busy || editing}
          onClick={() => setDraft(message.text)}
        >
          <Pencil className="h-3.5 w-3.5" />
        </Act>
        <Act label={t("chat.schedule.changeTime")} disabled={busy} onClick={onRetime}>
          <Clock className="h-3.5 w-3.5" />
        </Act>
        <Act label={t("chat.schedule.cancel")} disabled={busy} onClick={onCancel} danger>
          <X className="h-3.5 w-3.5" />
        </Act>
      </div>
      {editing ? (
        <div className="mt-1.5">
          <textarea
            autoFocus
            rows={2}
            value={draft}
            aria-label={t("chat.schedule.editMessage")}
            // Carry on from the end of what is written.
            onFocus={(e) => {
              const end = e.currentTarget.value.length;
              e.currentTarget.setSelectionRange(end, end);
            }}
            onChange={(e) => setDraft(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Escape") {
                // Only the edit closes, not the panel around it.
                e.stopPropagation();
                e.nativeEvent.stopImmediatePropagation();
                setDraft(null);
              } else if (e.key === "Enter" && !e.shiftKey) {
                e.preventDefault();
                void save();
              }
            }}
            className="textarea input-sm"
          />
          <div className="mt-1.5 flex items-center justify-end gap-1.5">
            <span className="mr-auto text-2xs text-fg-subtle">{t("chat.schedule.editHint")}</span>
            <button type="button" onClick={() => setDraft(null)} className="btn-ghost btn-xs">
              {t("common.cancel")}
            </button>
            <button
              type="button"
              disabled={!canSave || busy}
              onClick={() => void save()}
              className="btn-secondary btn-xs"
            >
              {t("common.save")}
            </button>
          </div>
        </div>
      ) : (
        <p className="mt-1 flex items-start gap-1.5 text-sm text-fg-soft">
          {message.text && (
            <span className="line-clamp-2 min-w-0 whitespace-pre-wrap break-words">
              {message.text}
            </span>
          )}
          {files.length > 0 && (
            <span
              className="inline-flex shrink-0 items-center gap-0.5 pt-0.5 text-xs text-fg-muted"
              title={files.map(fileName).join(", ")}
            >
              <Paperclip className="h-3 w-3" aria-hidden="true" />
              {files.length}
            </span>
          )}
        </p>
      )}
    </li>
  );
}

/** One of a row's icon buttons. */
function Act({
  label,
  disabled,
  onClick,
  danger = false,
  children,
}: {
  label: string;
  disabled: boolean;
  onClick: () => void;
  danger?: boolean;
  children: ReactNode;
}) {
  return (
    <button
      type="button"
      aria-label={label}
      title={label}
      disabled={disabled}
      onClick={onClick}
      className={`btn-icon shrink-0 ${danger ? "hover:bg-danger-soft hover:text-danger" : ""}`}
    >
      {children}
    </button>
  );
}

/** The last part of a path, on either kind of computer. */
function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}
