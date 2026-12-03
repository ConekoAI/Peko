import { useCallback, useMemo, useRef, useState } from "react";
import { CalendarClock, ChevronRight, Mic, Paperclip, Plus } from "lucide-react";
import { useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";
import { useDismiss } from "../../hooks/useDismiss";
import { schedulePresets, timeLabel, weekdayLabel } from "../../lib/schedule";
import ScheduleModal from "./ScheduleModal";

/**
 * The composer's "+" button: what else a message can carry or do. It
 * opens a menu upward — attach files, schedule the message, record a
 * voice message — and shows only what this conversation can do; with
 * nothing to offer it is not drawn.
 *
 * "Schedule message" opens a second menu beside the first with a few
 * times, and "Custom…" for any other.
 */
export default function ComposerMenu({
  onAttach,
  onSchedule,
  canSchedule = false,
  onRecord,
  recordOff,
  className = "",
}: {
  /** Pick files to attach. */
  onAttach?: () => void;
  /** Send what is in the composer at this time instead of now. */
  onSchedule?: (at: Date) => void;
  /** Whether the composer holds anything to schedule. */
  canSchedule?: boolean;
  /** Start recording a voice message. */
  onRecord?: () => void;
  /** Why recording is off here, when it is. */
  recordOff?: string;
  /** Classes for the "+" button. */
  className?: string;
}) {
  const { t } = useTranslation();
  const rootRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [times, setTimes] = useState(false);
  const [custom, setCustom] = useState(false);
  const close = useCallback(() => {
    setOpen(false);
    setTimes(false);
  }, []);
  useDismiss(rootRef, open, close);
  // Read the clock when the menu opens, not on every keystroke.
  const presets = useMemo(() => (open ? schedulePresets(new Date()) : []), [open]);

  if (!onAttach && !onSchedule && !onRecord) return null;
  const locale = currentLocale();
  const pick = (act: () => void) => () => {
    close();
    act();
  };

  return (
    <div ref={rootRef} className="relative shrink-0">
      <button
        type="button"
        aria-label={t("chat.composer.more")}
        title={t("chat.composer.more")}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => (open ? close() : setOpen(true))}
        className={`btn-icon ${className}`}
      >
        <Plus className="h-4 w-4" />
      </button>
      {open && (
        <div
          role="menu"
          aria-label={t("chat.composer.more")}
          className="popover absolute bottom-full left-0 z-20 mb-2 w-max min-w-56"
        >
          {onAttach && (
            <button
              type="button"
              role="menuitem"
              title={t("chat.composer.attachTitle")}
              onMouseEnter={() => setTimes(false)}
              onClick={pick(onAttach)}
              className="menu-item"
            >
              <Paperclip className="h-4 w-4 shrink-0 text-fg-muted" aria-hidden="true" />
              {t("common.attachFiles")}
            </button>
          )}
          {onSchedule && (
            <div className="relative" onMouseLeave={() => setTimes(false)}>
              <button
                type="button"
                role="menuitem"
                aria-haspopup="menu"
                aria-expanded={times}
                disabled={!canSchedule}
                onMouseEnter={() => setTimes(true)}
                onClick={() => setTimes(true)}
                className={`menu-item ${times ? "bg-surface-sunken text-fg" : ""}`}
              >
                <CalendarClock className="h-4 w-4 shrink-0 text-fg-muted" aria-hidden="true" />
                <span className="flex-1">{t("chat.schedule.title")}</span>
                <ChevronRight className="h-4 w-4 shrink-0 text-fg-subtle" aria-hidden="true" />
              </button>
              {times && canSchedule && (
                // `pl-1` bridges the gap, so the pointer can cross to it.
                <div className="absolute bottom-0 left-full z-20 pl-1">
                  <div
                    role="menu"
                    aria-label={t("chat.schedule.title")}
                    className="popover w-max min-w-52"
                  >
                    {presets.map((preset) => (
                      <button
                        key={preset.at.getTime()}
                        type="button"
                        role="menuitem"
                        onClick={pick(() => onSchedule(preset.at))}
                        className="menu-item"
                      >
                        {preset.kind === "tomorrow"
                          ? t("chat.schedule.tomorrowAt", { time: timeLabel(preset.at, locale) })
                          : t("chat.schedule.dayAt", {
                              day: weekdayLabel(preset.at, locale),
                              time: timeLabel(preset.at, locale),
                            })}
                      </button>
                    ))}
                    <div className="my-1 border-t border-line" role="separator" />
                    <button
                      type="button"
                      role="menuitem"
                      onClick={pick(() => setCustom(true))}
                      className="menu-item"
                    >
                      {t("chat.schedule.custom")}
                    </button>
                  </div>
                </div>
              )}
            </div>
          )}
          {onSchedule && !canSchedule && (
            <p className="px-2.5 pb-1.5 text-2xs text-fg-subtle">{t("chat.schedule.writeFirst")}</p>
          )}
          {onRecord && (
            <button
              type="button"
              role="menuitem"
              disabled={!!recordOff}
              onMouseEnter={() => setTimes(false)}
              onClick={pick(onRecord)}
              className="menu-item"
            >
              <Mic className="h-4 w-4 shrink-0 text-fg-muted" aria-hidden="true" />
              {t("chat.voice.record")}
            </button>
          )}
          {onRecord && recordOff && (
            <p className="max-w-56 px-2.5 pb-1.5 text-2xs text-fg-subtle">{recordOff}</p>
          )}
        </div>
      )}
      {onSchedule && (
        <ScheduleModal
          open={custom}
          onCancel={() => setCustom(false)}
          onSchedule={(at) => {
            setCustom(false);
            onSchedule(at);
          }}
        />
      )}
    </div>
  );
}
