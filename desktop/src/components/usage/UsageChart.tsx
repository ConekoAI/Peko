/**
 * One bar a day, stacked by series (Settings → Usage). Plain HTML: bars
 * grow from a shared baseline, segments are separated by a 2px gap, the
 * top segment has rounded corners, and the grid stays faint. Hovering or
 * focusing a day shows its figures; the legend names every series, and
 * the page's tables carry the same numbers.
 */
import { useState } from "react";
import { useTranslation } from "react-i18next";

import { niceMax, type DayBar, type Series, type UsageMetric } from "../../lib/usageReport";
import { formatTokens, formatUsd } from "../peko/UsagePanel";

const HEIGHT = 176;

function color(slot: number): string {
  return slot === 0 ? "var(--series-other)" : `var(--series-${slot})`;
}

export default function UsageChart({
  bars,
  series,
  metric,
  formatDay,
}: {
  bars: DayBar[];
  series: Series[];
  metric: UsageMetric;
  formatDay: (day: string) => string;
}) {
  const { t } = useTranslation();
  const [hovered, setHovered] = useState<number | null>(null);
  const top = niceMax(Math.max(0, ...bars.map((b) => b.total)));
  const format = (v: number) => (metric === "spend" ? formatUsd(v) : formatTokens(Math.round(v)));
  const bySlot = new Map(series.map((s) => [s.key, s]));
  // Label about six days along the axis, always the first and last.
  const every = Math.max(1, Math.ceil(bars.length / 6));
  const labelled = (i: number) => i === 0 || i === bars.length - 1 || (i % every === 0 && bars.length - 1 - i >= every / 2);

  return (
    <div data-testid="usage-chart">
      {series.length > 1 && (
        <ul className="mb-3 flex flex-wrap gap-x-4 gap-y-1.5" aria-label={t("settings.usage.legend")}>
          {series.map((s) => (
            <li key={s.key} className="flex items-center gap-1.5 text-2xs text-fg-soft">
              <span className="h-2.5 w-2.5 shrink-0 rounded-sm" style={{ background: color(s.slot) }} aria-hidden />
              {s.label}
              <span className="tabular-nums text-fg-subtle">{format(s.total)}</span>
            </li>
          ))}
        </ul>
      )}
      <div className="flex gap-2">
        <div className="relative w-12 shrink-0 text-right text-2xs tabular-nums text-fg-subtle" style={{ height: HEIGHT }} aria-hidden>
          <span className="absolute right-0 top-0 -translate-y-1/2">{format(top)}</span>
          <span className="absolute right-0 top-1/2 -translate-y-1/2">{format(top / 2)}</span>
          <span className="absolute bottom-0 right-0 translate-y-1/2">{format(0)}</span>
        </div>
        <div className="relative min-w-0 flex-1">
          <div className="pointer-events-none absolute inset-x-0 top-0 border-t border-dashed border-line" aria-hidden />
          <div className="pointer-events-none absolute inset-x-0 border-t border-dashed border-line" style={{ top: HEIGHT / 2 }} aria-hidden />
          <div
            className="relative flex items-end border-b border-line-strong"
            style={{ height: HEIGHT, gap: bars.length > 40 ? 1 : 3 }}
            onMouseLeave={() => setHovered(null)}
          >
            {bars.map((bar, i) => (
              <div
                key={bar.day}
                className="relative flex h-full min-w-0 flex-1 flex-col justify-end outline-none"
                tabIndex={0}
                aria-label={t("settings.usage.barLabel", { day: formatDay(bar.day), value: format(bar.total) })}
                onMouseEnter={() => setHovered(i)}
                onFocus={() => setHovered(i)}
                onBlur={() => setHovered(null)}
                data-testid="usage-bar"
              >
                <div className="flex flex-col-reverse gap-[2px]">
                  {bar.segments.map((seg, j) => (
                    <div
                      key={seg.key}
                      className={j === bar.segments.length - 1 ? "rounded-t" : ""}
                      style={{
                        height: Math.max(1, (seg.value / top) * HEIGHT - 2),
                        background: color(bySlot.get(seg.key)?.slot ?? 0),
                        opacity: hovered === null || hovered === i ? 1 : 0.55,
                      }}
                    />
                  ))}
                </div>
                {hovered === i && (
                  <div
                    role="tooltip"
                    className={[
                      "popover pointer-events-none absolute bottom-full z-10 mb-2 w-max min-w-40 max-w-64 px-3 py-2 text-2xs",
                      i < bars.length / 2 ? "left-0" : "right-0",
                    ].join(" ")}
                  >
                    <div className="mb-1 flex justify-between gap-4 font-medium text-fg">
                      <span>{formatDay(bar.day)}</span>
                      <span className="tabular-nums">{format(bar.total)}</span>
                    </div>
                    {bar.segments.length === 0 ? (
                      <div className="text-fg-subtle">{t("settings.usage.noCalls")}</div>
                    ) : (
                      [...bar.segments].reverse().map((seg) => {
                        const s = bySlot.get(seg.key);
                        return (
                          <div key={seg.key} className="flex items-center justify-between gap-4 text-fg-soft">
                            <span className="flex min-w-0 items-center gap-1.5">
                              <span className="h-2 w-2 shrink-0 rounded-sm" style={{ background: color(s?.slot ?? 0) }} aria-hidden />
                              <span className="truncate">{s?.label}</span>
                            </span>
                            <span className="tabular-nums">{format(seg.value)}</span>
                          </div>
                        );
                      })
                    )}
                  </div>
                )}
              </div>
            ))}
          </div>
          <div className="relative mt-1.5 h-4 text-2xs text-fg-subtle" aria-hidden>
            {bars.map((bar, i) =>
              labelled(i) ? (
                <span
                  key={bar.day}
                  className="absolute whitespace-nowrap"
                  style={
                    i === bars.length - 1
                      ? { right: 0 }
                      : i === 0
                        ? { left: 0 }
                        : { left: `${((i + 0.5) / bars.length) * 100}%`, transform: "translateX(-50%)" }
                  }
                >
                  {formatDay(bar.day)}
                </span>
              ) : null,
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
