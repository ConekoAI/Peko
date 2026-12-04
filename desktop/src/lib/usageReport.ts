/**
 * The Usage page's arithmetic (runtime ADR-141 D4): which days a range
 * covers, and how a day-by-something report becomes stacked bars.
 *
 * Colors follow the entity, never its rank: a series keeps its slot for
 * as long as it is drawn, whatever else is in the range. Past
 * `MAX_SERIES` the smallest series fold into one "other" bar segment.
 */
import type { UsageGrouping, UsageRow } from "../types";

/** The ranges the page offers. */
export type UsageRange = "7d" | "30d" | "month" | "lastMonth";

/** What the bars measure. */
export type UsageMetric = "spend" | "tokens";

/** Categorical slots drawn in order (CSS `--series-1` … `--series-7`). */
export const MAX_SERIES = 7;

/** The key of the folded series. */
export const OTHER = "__other";

/** `YYYY-MM-DD` of a local date. */
export function isoDay(d: Date): string {
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${d.getFullYear()}-${m}-${day}`;
}

/** The first and last day (both included) of `range`, seen from `today`. */
export function rangeDays(range: UsageRange, today: Date): { from: string; to: string } {
  const y = today.getFullYear();
  const m = today.getMonth();
  switch (range) {
    case "7d":
    case "30d": {
      const days = range === "7d" ? 7 : 30;
      const from = new Date(y, m, today.getDate() - (days - 1));
      return { from: isoDay(from), to: isoDay(today) };
    }
    case "month":
      return { from: isoDay(new Date(y, m, 1)), to: isoDay(today) };
    case "lastMonth":
      return { from: isoDay(new Date(y, m - 1, 1)), to: isoDay(new Date(y, m, 0)) };
  }
}

/** Every day from `from` to `to`, `YYYY-MM-DD`. */
export function daysBetween(from: string, to: string): string[] {
  const [fy, fm, fd] = from.split("-").map(Number);
  const [ty, tm, td] = to.split("-").map(Number);
  const end = new Date(ty, tm - 1, td);
  const out: string[] = [];
  for (let d = new Date(fy, fm - 1, fd); d <= end; d = new Date(d.getFullYear(), d.getMonth(), d.getDate() + 1)) {
    out.push(isoDay(d));
  }
  return out;
}

/** A row's measure. */
export function measure(row: UsageRow, metric: UsageMetric): number {
  return metric === "spend" ? row.cost_usd : row.input + row.output;
}

export interface Series {
  key: string;
  /** What to call it: the engine's label, else the key. */
  label: string;
  /** 1-based categorical slot; 0 for the folded "other" series. */
  slot: number;
  total: number;
}

export interface DayBar {
  day: string;
  /** Segments bottom-up, in series order; empty days have none. */
  segments: { key: string; value: number; row: UsageRow }[];
  total: number;
}

/**
 * Turn a report grouped by `day` and `by` into series and one bar per
 * day of `days`. `order` lists every key the app knows, in a fixed order
 * (the model catalog, the peko list): it decides each series' slot, so a
 * color stays with its model or peko from one range to the next. Keys
 * it doesn't list come after, by name.
 */
export function stack(
  rows: UsageRow[],
  by: UsageGrouping,
  days: string[],
  metric: UsageMetric,
  order: string[] = [],
): { series: Series[]; bars: DayBar[] } {
  const totals = new Map<string, Series>();
  for (const row of rows) {
    const key = row.keys?.[by] ?? "";
    const s = totals.get(key) ?? { key, label: row.labels?.[by] ?? key, slot: 0, total: 0 };
    s.total += measure(row, metric);
    totals.set(key, s);
  }
  const all = [...totals.values()].filter((s) => s.total > 0);
  // The largest series are drawn on their own; the rest fold.
  const kept = new Set(
    [...all]
      .sort((a, b) => b.total - a.total || a.key.localeCompare(b.key))
      .slice(0, all.length > MAX_SERIES ? MAX_SERIES - 1 : MAX_SERIES)
      .map((s) => s.key),
  );
  const rank = (key: string) => {
    const i = order.indexOf(key);
    return i === -1 ? order.length : i;
  };
  const series = all
    .filter((s) => kept.has(s.key))
    .sort((a, b) => rank(a.key) - rank(b.key) || a.key.localeCompare(b.key))
    .map((s, i) => ({ ...s, slot: i + 1 }));
  const folded = all.filter((s) => !kept.has(s.key));
  if (folded.length > 0) {
    series.push({
      key: OTHER,
      label: OTHER,
      slot: 0,
      total: folded.reduce((sum, s) => sum + s.total, 0),
    });
  }
  const seriesOf = (key: string) => (kept.has(key) ? key : OTHER);
  const byDay = new Map<string, Map<string, UsageRow>>();
  for (const row of rows) {
    const day = row.keys?.day;
    if (!day) continue;
    const key = seriesOf(row.keys?.[by] ?? "");
    const cells = byDay.get(day) ?? new Map<string, UsageRow>();
    const sum = cells.get(key);
    cells.set(key, sum ? addRows(sum, row) : { ...row, keys: undefined, labels: undefined });
    byDay.set(day, cells);
  }
  const bars = days.map((day) => {
    const cells = byDay.get(day);
    const segments = series
      .map((s) => {
        const row = cells?.get(s.key);
        return row ? { key: s.key, value: measure(row, metric), row } : null;
      })
      .filter((seg): seg is DayBar["segments"][number] => seg !== null && seg.value > 0);
    return { day, segments, total: segments.reduce((sum, seg) => sum + seg.value, 0) };
  });
  return { series, bars };
}

function addRows(a: UsageRow, b: UsageRow): UsageRow {
  return {
    calls: a.calls + b.calls,
    input: a.input + b.input,
    cached: a.cached + b.cached,
    output: a.output + b.output,
    cost_usd: a.cost_usd + b.cost_usd,
    unpriced_calls: a.unpriced_calls + b.unpriced_calls,
  };
}

/** A round top for the scale, so gridlines land on plain numbers. */
export function niceMax(value: number): number {
  if (value <= 0) return 1;
  const exp = Math.pow(10, Math.floor(Math.log10(value)));
  for (const step of [1, 2, 2.5, 5, 10]) {
    if (value <= step * exp) return step * exp;
  }
  return 10 * exp;
}
