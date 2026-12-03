import { useCallback, useRef, useState } from "react";
import { useNavigate } from "@tanstack/react-router";
import { CalendarClock } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useChannel } from "../hooks/useChannels";
import { useDismiss } from "../hooks/useDismiss";
import { useScheduled } from "../hooks/useScheduled";
import type { ScheduledMessage, ScheduledTarget } from "../lib/api";
import ScheduledList from "./chat/ScheduledList";

/**
 * The title bar's "Scheduled" button: every message waiting to be sent,
 * whichever conversation it is for, in one panel. Each names where it
 * goes (choosing the name opens that conversation) and can be sent now,
 * reworded, moved or cancelled. With nothing waiting, nothing is drawn.
 */
export default function ScheduledButton() {
  const { t } = useTranslation();
  const { messages } = useScheduled("all");
  const rootRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const close = useCallback(() => setOpen(false), []);
  useDismiss(rootRef, open, close);
  if (messages.length === 0) return null;
  const notSent = messages.some((m) => m.error);

  return (
    <div ref={rootRef} className="relative" data-no-drag>
      <button
        type="button"
        aria-haspopup="dialog"
        aria-expanded={open}
        title={t("chat.schedule.all")}
        onClick={() => setOpen((o) => !o)}
        data-testid="scheduled-button"
        className="flex h-7 items-center gap-1.5 rounded-md px-2 text-xs font-medium text-fg-muted transition-colors hover:bg-surface-sunken hover:text-fg"
      >
        <CalendarClock className="h-3.5 w-3.5" aria-hidden="true" />
        {t("chat.schedule.waiting")}
        <span className={notSent ? "badge-danger" : "badge-neutral"}>{messages.length}</span>
      </button>
      {open && (
        <div
          role="dialog"
          aria-label={t("chat.schedule.all")}
          className="popover absolute right-0 top-full z-40 mt-1 w-96 p-0"
        >
          <h2 className="h-section border-b border-line px-3 py-2.5">{t("chat.schedule.all")}</h2>
          <div className="max-h-[60vh] overflow-y-auto">
            <ScheduledList
              messages={messages}
              destination={(m: ScheduledMessage) => (
                <Destination target={m.target} onOpen={close} />
              )}
            />
          </div>
        </div>
      )}
    </div>
  );
}

/** Where a message goes, as a link to that conversation. */
function Destination({ target, onOpen }: { target: ScheduledTarget; onOpen: () => void }) {
  const navigate = useNavigate();
  const { data: channel } = useChannel(target.kind === "channel" ? target.channel : undefined);
  const name = target.kind === "peko" ? target.name : channel?.name || target.channel;
  return (
    <button
      type="button"
      className="max-w-full truncate text-left hover:text-brand-text hover:underline"
      onClick={() => {
        onOpen();
        if (target.kind === "peko") {
          void navigate({
            to: "/chat/$pekoName",
            params: { pekoName: target.name },
            search: { runtimeId: "local" },
          });
        } else {
          void navigate({
            to: "/channels/$channelId",
            params: { channelId: target.channel },
            search: { runtimeId: "local" },
          });
        }
      }}
    >
      {name}
    </button>
  );
}
