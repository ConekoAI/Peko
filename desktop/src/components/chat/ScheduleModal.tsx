import { useEffect, useId, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useModalA11y } from "../../hooks/useModalA11y";
import { fromLocalInput, toLocalInput } from "../../lib/schedule";

/** The field starts an hour from now, on the minute. */
function inAnHour(): string {
  const at = new Date(Date.now() + 60 * 60 * 1000);
  at.setSeconds(0, 0);
  return toLocalInput(at);
}

/**
 * Pick any day and time for a scheduled message: "Custom…" when it is
 * written, and "Change time" afterwards (`initial` is then the time it
 * has). A time that has passed cannot be chosen. Drawn in the body: the composer it opens
 * from is a form, and a form cannot hold another.
 */
export default function ScheduleModal({
  open,
  onSchedule,
  onCancel,
  title,
  confirmLabel,
  initial,
}: {
  open: boolean;
  /** In place of "Schedule message". */
  title?: string;
  /** In place of "Schedule". */
  confirmLabel?: string;
  /** The time the field starts at; an hour from now without it. */
  initial?: Date;
  onSchedule: (at: Date) => void;
  onCancel: () => void;
}) {
  const { t } = useTranslation();
  const containerRef = useRef<HTMLDivElement>(null);
  const titleId = useId();
  const fieldId = useId();
  const [value, setValue] = useState(inAnHour);
  const [past, setPast] = useState(false);
  useModalA11y(open, containerRef, onCancel);
  // Each time it opens it starts afresh, not from the last pick.
  const startAt = initial?.getTime();
  useEffect(() => {
    if (!open) return;
    setValue(startAt === undefined ? inAnHour() : toLocalInput(new Date(startAt)));
    setPast(false);
  }, [open, startAt]);
  if (!open) return null;

  const at = fromLocalInput(value);
  function submit() {
    if (!at) return;
    if (at.getTime() <= Date.now()) {
      setPast(true);
      return;
    }
    onSchedule(at);
  }

  return createPortal(
    <div ref={containerRef} className="modal-backdrop">
      <form
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
        className="modal-panel max-w-md"
        // The hint under the field says a time has passed, in our words.
        noValidate
        onSubmit={(e) => {
          e.preventDefault();
          // The composer's own form must not send the message.
          e.stopPropagation();
          submit();
        }}
      >
        <div className="modal-header">
          <h2 id={titleId} className="modal-title flex-1">
            {title ?? t("chat.schedule.title")}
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
        <div className="space-y-1.5 px-5 py-4">
          <label htmlFor={fieldId} className="field-label">
            {t("chat.schedule.sendAt")}
          </label>
          <input
            id={fieldId}
            type="datetime-local"
            value={value}
            min={toLocalInput(new Date())}
            onChange={(e) => {
              setValue(e.target.value);
              setPast(false);
            }}
            aria-invalid={past}
            className={`input ${past ? "border-danger" : ""}`}
          />
          <p className={`field-hint ${past ? "text-danger" : ""}`}>
            {past ? t("chat.schedule.past") : t("chat.schedule.hint")}
          </p>
        </div>
        <div className="modal-footer">
          <button type="button" onClick={onCancel} className="btn-secondary">
            {t("common.cancel")}
          </button>
          <button type="submit" disabled={!at} className="btn-primary">
            {confirmLabel ?? t("chat.schedule.confirm")}
          </button>
        </div>
      </form>
    </div>,
    document.body,
  );
}
