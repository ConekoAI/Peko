/**
 * When a scheduled message can go out: the times the composer offers,
 * and the text of the "Custom…" field.
 */

/** A time the schedule menu offers. */
export interface SchedulePreset {
  /** `tomorrow`: said as "Tomorrow at …"; `day`: by its weekday. */
  kind: "tomorrow" | "day";
  at: Date;
}

function dayAt(from: Date, daysAhead: number, hour: number): Date {
  const at = new Date(from);
  at.setDate(at.getDate() + daysAhead);
  at.setHours(hour, 0, 0, 0);
  return at;
}

/**
 * The times offered: tomorrow morning, tomorrow after lunch, and the
 * start of next week — the first Monday after tomorrow, so it is never
 * the same morning as the first one.
 */
export function schedulePresets(now: Date): SchedulePreset[] {
  // 1 (Monday is the day after tomorrow) to 7 (tomorrow is Monday).
  const fromTomorrow = (8 - ((now.getDay() + 1) % 7)) % 7 || 7;
  return [
    { kind: "tomorrow", at: dayAt(now, 1, 9) },
    { kind: "tomorrow", at: dayAt(now, 1, 13) },
    { kind: "day", at: dayAt(now, 1 + fromTomorrow, 9) },
  ];
}

const two = (n: number) => String(n).padStart(2, "0");

/** A time as a `datetime-local` field holds it, in this computer's zone. */
export function toLocalInput(at: Date): string {
  return (
    `${at.getFullYear()}-${two(at.getMonth() + 1)}-${two(at.getDate())}` +
    `T${two(at.getHours())}:${two(at.getMinutes())}`
  );
}

/** The time a `datetime-local` field holds, or `null` when it holds none. */
export function fromLocalInput(value: string): Date | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(value);
  if (!m) return null;
  const [year, month, day, hour, minute] = m.slice(1).map(Number);
  const at = new Date(year, month - 1, day, hour, minute, 0, 0);
  return Number.isNaN(at.getTime()) ? null : at;
}

/** "9:00 AM", as the person's language writes it. */
export function timeLabel(at: Date, locale: string): string {
  return at.toLocaleTimeString(locale, { hour: "numeric", minute: "2-digit" });
}

/** "Monday", as the person's language writes it. */
export function weekdayLabel(at: Date, locale: string): string {
  return at.toLocaleDateString(locale, { weekday: "long" });
}

/** "Thu, Dec 4, 9:00 AM": a scheduled time in a list. */
export function whenLabel(at: Date, locale: string): string {
  return at.toLocaleString(locale, {
    weekday: "short",
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}
