/**
 * Settings → Usage (runtime ADR-141 D4): what this computer's pekos
 * spent on models, from the engine's usage record. A range, a total,
 * one bar a day stacked by model, peko or whom it was for, and the same
 * figures as tables.
 */
import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";
import { usageReport } from "../../lib/api";
import {
  daysBetween,
  rangeDays,
  stack,
  type UsageMetric,
  type UsageRange,
} from "../../lib/usageReport";
import { useModels } from "../../hooks/useModels";
import { usePrincipals } from "../../hooks/usePrincipals";
import type { UsageGrouping, UsageQuery, UsageReport, UsageRow } from "../../types";
import { formatTokens, formatUsd } from "../peko/UsagePanel";
import BudgetDialog from "./BudgetDialog";
import UsageChart from "./UsageChart";

const RANGES: UsageRange[] = ["7d", "30d", "month", "lastMonth"];
const BREAKDOWNS = ["model", "peko", "who"] as const;
type Breakdown = (typeof BREAKDOWNS)[number];

/** The fixed order (and so the colors) of `who`. */
const WHO_ORDER = ["owner", "person", "peko", "group"] as const;
type Who = (typeof WHO_ORDER)[number];

function isWho(key: string | undefined): key is Who {
  return (WHO_ORDER as readonly string[]).includes(key ?? "");
}

function whoRank(key: string | undefined): number {
  return isWho(key) ? WHO_ORDER.indexOf(key) : WHO_ORDER.length;
}

function timezone(): string | undefined {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || undefined;
  } catch {
    return undefined;
  }
}

function useReport(query: UsageQuery) {
  return useQuery<UsageReport>({
    queryKey: ["usage-report", query],
    queryFn: () => usageReport(query),
    refetchInterval: 60_000,
  });
}

export default function UsageSection({ today = new Date() }: { today?: Date }) {
  const { t } = useTranslation();
  const [range, setRange] = useState<UsageRange>("30d");
  const [breakdown, setBreakdown] = useState<Breakdown>("model");
  const [metricChoice, setMetricChoice] = useState<UsageMetric | null>(null);
  const [budgetFor, setBudgetFor] = useState<{ actor: string; name: string } | null>(null);
  const tz = useMemo(timezone, []);
  const { from, to } = rangeDays(range, today);
  const base = { from, to, tz };

  const chart = useReport({ ...base, by: ["day", breakdown] });
  const byModel = useReport({ ...base, by: ["model", "provider"] });
  const byPeko = useReport({ ...base, by: ["peko"] });
  const byWho = useReport({ ...base, by: ["who", "actor"] });
  const models = useModels();
  const pekos = usePrincipals();

  const total = chart.data?.total;
  // Spend when anything had a price, else tokens.
  const metric: UsageMetric =
    metricChoice ?? (total && total.cost_usd === 0 && total.calls > 0 ? "tokens" : "spend");
  const order = useMemo(() => {
    if (breakdown === "who") return [...WHO_ORDER];
    if (breakdown === "model") return (models.data ?? []).map((m) => m.id);
    return (pekos.data ?? []).map((p) => p.localId ?? "").filter(Boolean);
  }, [breakdown, models.data, pekos.data]);
  const days = useMemo(() => daysBetween(from, to), [from, to]);
  const stacked = useMemo(
    () => stack(chart.data?.rows ?? [], breakdown, days, metric, order),
    [chart.data, breakdown, days, metric, order],
  );

  const whoLabel = (key: string | undefined): string =>
    isWho(key) ? t(`settings.usage.who.${key}`) : (key ?? "");
  const seriesLabel = (key: string, label: string): string =>
    key === "__other"
      ? t("settings.usage.other")
      : breakdown === "who"
        ? whoLabel(key)
        : label;

  return (
    <div className="space-y-6" data-testid="usage-section">
      <p className="field-hint">{t("settings.usage.intro")}</p>

      <div className="flex flex-wrap items-center gap-3">
        <div className="segmented" role="group" aria-label={t("settings.usage.rangeLabel")}>
          {RANGES.map((r) => (
            <button
              key={r}
              type="button"
              onClick={() => setRange(r)}
              aria-pressed={range === r}
              className={["segment", range === r ? "segment-active" : ""].join(" ")}
            >
              {t(`settings.usage.range.${r}`)}
            </button>
          ))}
        </div>
        <span className="text-2xs text-fg-subtle" data-testid="usage-dates">
          {t("settings.usage.dates", { from: formatDay(from), to: formatDay(to) })}
        </span>
      </div>

      {chart.isError ? (
        <p className="card p-5 text-sm text-danger" data-testid="usage-error">
          {t("settings.usage.error", { message: String(chart.error) })}
        </p>
      ) : !chart.data ? (
        <div className="flex items-center gap-2 text-sm text-fg-muted">
          <Loader2 className="h-4 w-4 animate-spin" />
          {t("settings.usage.loading")}
        </div>
      ) : (
        <>
          <Totals total={chart.data.total} estimatedBefore={chart.data.estimated_before} />

          {chart.data.total.calls === 0 ? (
            <p className="card p-5 text-sm text-fg-muted" data-testid="usage-empty">
              {t("settings.usage.empty")}
            </p>
          ) : (
            <section className="card p-5">
              <div className="mb-4 flex flex-wrap items-center justify-between gap-3">
                <h3 className="h-section">{t("settings.usage.chartTitle")}</h3>
                <div className="flex flex-wrap items-center gap-2">
                  <div className="segmented" role="group" aria-label={t("settings.usage.breakdownLabel")}>
                    {BREAKDOWNS.map((b) => (
                      <button
                        key={b}
                        type="button"
                        onClick={() => setBreakdown(b)}
                        aria-pressed={breakdown === b}
                        className={["segment", breakdown === b ? "segment-active" : ""].join(" ")}
                      >
                        {t(`settings.usage.by.${b}`)}
                      </button>
                    ))}
                  </div>
                  <div className="segmented" role="group" aria-label={t("settings.usage.metricLabel")}>
                    {(["spend", "tokens"] as const).map((m) => (
                      <button
                        key={m}
                        type="button"
                        onClick={() => setMetricChoice(m)}
                        aria-pressed={metric === m}
                        className={["segment", metric === m ? "segment-active" : ""].join(" ")}
                      >
                        {t(`settings.usage.metric.${m}`)}
                      </button>
                    ))}
                  </div>
                </div>
              </div>
              <UsageChart
                bars={stacked.bars}
                series={stacked.series.map((s) => ({ ...s, label: seriesLabel(s.key, s.label) }))}
                metric={metric}
                formatDay={formatDay}
              />
            </section>
          )}

          {chart.data.total.calls > 0 && (
            <>
              <UsageTable
                title={t("settings.usage.tables.model")}
                report={byModel.data}
                first={{
                  header: t("settings.usage.columns.model"),
                  cell: (row) => <Named row={row} grouping="model" />,
                }}
                second={{
                  header: t("settings.usage.columns.provider"),
                  cell: (row) =>
                    row.keys?.provider === "unknown" ? "—" : (row.keys?.provider ?? "—"),
                }}
                testId="usage-by-model"
              />
              <UsageTable
                title={t("settings.usage.tables.peko")}
                report={byPeko.data}
                first={{
                  header: t("settings.usage.columns.peko"),
                  cell: (row) => <Named row={row} grouping="peko" />,
                }}
                testId="usage-by-peko"
              />
              <UsageTable
                title={t("settings.usage.tables.who")}
                note={t("settings.usage.whoNote")}
                report={byWho.data}
                order={(a, b) =>
                  whoRank(a.keys?.who) - whoRank(b.keys?.who) || b.cost_usd - a.cost_usd
                }
                first={{
                  header: t("settings.usage.columns.who"),
                  cell: (row) => whoLabel(row.keys?.who),
                }}
                second={{
                  header: t("settings.usage.columns.actor"),
                  cell: (row) =>
                    row.keys?.actor === "none" ? (
                      <span className="text-fg-muted">{t("settings.usage.upkeep")}</span>
                    ) : (
                      <span className="flex flex-wrap items-center gap-x-2">
                        <Named row={row} grouping="actor" />
                        {/* People and pekos; a group's turns count against its members. */}
                        {(row.keys?.who === "person" || row.keys?.who === "peko") && row.keys?.actor && (
                          <button
                            type="button"
                            className="link text-2xs"
                            onClick={() =>
                              setBudgetFor({
                                actor: row.keys!.actor!,
                                name: row.labels?.actor ?? row.keys!.actor!,
                              })
                            }
                            data-testid="usage-set-budget"
                          >
                            {t("settings.usage.budget.set")}
                          </button>
                        )}
                      </span>
                    ),
                }}
                testId="usage-by-who"
              />
              {budgetFor && (
                <BudgetDialog
                  actor={budgetFor.actor}
                  name={budgetFor.name}
                  onClose={() => setBudgetFor(null)}
                />
              )}
            </>
          )}
        </>
      )}
    </div>
  );
}

/** `Dec 4`, in the app's language. */
function formatDay(day: string): string {
  const [y, m, d] = day.split("-").map(Number);
  return new Date(y, m - 1, d).toLocaleDateString(currentLocale(), {
    month: "short",
    day: "numeric",
  });
}

function Totals({ total, estimatedBefore }: { total: UsageRow; estimatedBefore?: string | null }) {
  const { t } = useTranslation();
  return (
    <section className="card p-5" data-testid="usage-totals">
      <div className="flex flex-wrap items-end gap-x-8 gap-y-3">
        <div>
          <div className="eyebrow">{t("settings.usage.spend")}</div>
          <div className="mt-1 text-2xl font-semibold tabular-nums text-fg" data-testid="usage-total-spend">
            {formatUsd(total.cost_usd)}
          </div>
        </div>
        <Stat label={t("settings.usage.calls")} value={total.calls.toLocaleString(currentLocale())} />
        <Stat
          label={t("settings.usage.tokensIn")}
          value={formatTokens(total.input)}
          hint={total.cached > 0 ? t("settings.usage.cached", { n: formatTokens(total.cached) }) : undefined}
        />
        <Stat label={t("settings.usage.tokensOut")} value={formatTokens(total.output)} />
      </div>
      <p className="mt-3 text-2xs text-fg-subtle">{t("settings.usage.estimate")}</p>
      {total.unpriced_calls > 0 && (
        <p className="mt-1 text-2xs text-fg-subtle" data-testid="usage-unpriced">
          {t("settings.usage.unpriced", { count: total.unpriced_calls })}
        </p>
      )}
      {estimatedBefore && (
        <p className="mt-1 text-2xs text-fg-subtle" data-testid="usage-started">
          {t("settings.usage.started", {
            date: new Date(estimatedBefore).toLocaleString(currentLocale(), {
              dateStyle: "medium",
              timeStyle: "short",
            }),
          })}
        </p>
      )}
    </section>
  );
}

function Stat({ label, value, hint }: { label: string; value: string; hint?: string }) {
  return (
    <div>
      <div className="eyebrow">{label}</div>
      <div className="mt-1 text-base font-medium tabular-nums text-fg">
        {value}
        {hint && <span className="ml-1.5 text-2xs font-normal text-fg-subtle">{hint}</span>}
      </div>
    </div>
  );
}

/** A key with its name when the engine gave one: `ada`, else the id. */
function Named({ row, grouping }: { row: UsageRow; grouping: UsageGrouping }) {
  const key = row.keys?.[grouping] ?? "";
  const label = row.labels?.[grouping];
  if (!label || label === key) return <span className="break-all">{key}</span>;
  return (
    <span title={key}>
      {label}
    </span>
  );
}

interface Column {
  header: string;
  cell: (row: UsageRow) => React.ReactNode;
}

function UsageTable({
  title,
  note,
  report,
  first,
  second,
  testId,
  order,
}: {
  title: string;
  note?: string;
  report?: UsageReport;
  first: Column;
  second?: Column;
  testId: string;
  /** How to sort the rows; the engine's order (by cost) otherwise. */
  order?: (a: UsageRow, b: UsageRow) => number;
}) {
  const { t } = useTranslation();
  const rows = order ? [...(report?.rows ?? [])].sort(order) : (report?.rows ?? []);
  return (
    <section className="card overflow-hidden" data-testid={testId}>
      <div className="px-5 pt-4">
        <h3 className="h-section">{title}</h3>
        {note && <p className="field-hint mt-1">{note}</p>}
      </div>
      <div className="overflow-x-auto">
        <table className="mt-3 w-full text-sm">
          <thead>
            <tr className="whitespace-nowrap border-b border-line text-left text-2xs uppercase tracking-wide text-fg-subtle">
              <th className="px-5 py-2 font-medium">{first.header}</th>
              {second && <th className="px-3 py-2 font-medium">{second.header}</th>}
              <th className="px-3 py-2 text-right font-medium">{t("settings.usage.calls")}</th>
              <th className="px-3 py-2 text-right font-medium">{t("settings.usage.tokensIn")}</th>
              <th className="px-3 py-2 text-right font-medium">{t("settings.usage.tokensOut")}</th>
              <th className="px-5 py-2 text-right font-medium">{t("settings.usage.spend")}</th>
            </tr>
          </thead>
          <tbody className="divide-y divide-line">
            {rows.map((row) => (
              <tr key={JSON.stringify(row.keys)} className="text-fg-soft">
                <td className="px-5 py-2 text-fg">{first.cell(row)}</td>
                {second && <td className="px-3 py-2">{second.cell(row)}</td>}
                <td className="px-3 py-2 text-right tabular-nums">{row.calls.toLocaleString(currentLocale())}</td>
                <td className="px-3 py-2 text-right tabular-nums">{formatTokens(row.input)}</td>
                <td className="px-3 py-2 text-right tabular-nums">{formatTokens(row.output)}</td>
                <td className="px-5 py-2 text-right tabular-nums">
                  {row.unpriced_calls === row.calls ? "—" : formatUsd(row.cost_usd)}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}
