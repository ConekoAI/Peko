import { useState } from "react";
import { CalendarClock, ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";

import type { ScheduledMessage } from "../../lib/api";
import ScheduledList from "./ScheduledList";

/**
 * Over the composer: the messages waiting to be sent to this
 * conversation. One line says how many; opened, each can be sent now,
 * reworded, moved or cancelled ({@link ScheduledList}). A message the
 * engine could not send opens the list by itself. With none waiting,
 * nothing is drawn.
 */
export default function ScheduledMessages({ messages }: { messages: ScheduledMessage[] }) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  if (messages.length === 0) return null;
  const notSent = messages.some((m) => m.error);
  // A message that was not sent needs you: show it without a click.
  const shown = open || notSent;

  return (
    <div
      className="mb-1.5 overflow-hidden rounded-xl border border-line bg-surface-raised text-xs"
      data-testid="scheduled-messages"
    >
      <button
        type="button"
        aria-expanded={shown}
        onClick={() => setOpen((o) => !o)}
        className="flex w-full items-center gap-2 px-3 py-1.5 text-left text-fg-muted transition-colors hover:text-fg-soft"
      >
        <CalendarClock className="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
        <span>{t("chat.schedule.waiting")}</span>
        <span className="badge-neutral">{messages.length}</span>
        {notSent && <span className="badge-danger">{t("chat.schedule.notSent")}</span>}
        <ChevronDown
          className={`ml-auto h-3.5 w-3.5 shrink-0 transition-transform ${shown ? "rotate-180" : ""}`}
          aria-hidden="true"
        />
      </button>
      {shown && (
        <div className="max-h-56 overflow-y-auto border-t border-line bg-surface-card">
          <ScheduledList messages={messages} />
        </div>
      )}
    </div>
  );
}
