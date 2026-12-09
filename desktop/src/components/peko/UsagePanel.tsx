import { useEffect, useRef, useState, type ReactNode } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { ChartColumn, Loader2, Wallet } from "lucide-react";
import { Trans, useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";

import { spendTone, usePekoUsage } from "../../hooks/usePekoUsage";
import { principalSetLimits } from "../../lib/api";
import { timeUntil } from "../../lib/format";
import type { UsageCycle, UsageLimits } from "../../types";

const CYCLES: UsageCycle[] = ["hourly", "daily", "weekly", "monthly"];

/** The budgets the slider stops at, in dollars; the first is none. */
export const BUDGET_STEPS = [0, 0.5, 1, 2, 5, 10, 20, 50, 100, 200, 500, 1000];

/** The slider stop nearest a typed budget (by ratio); 0 for none. */
export function nearestStep(budget: number | undefined): number {
  if (budget == null || !(budget > 0)) return 0;
  let best = 1;
  for (let i = 1; i < BUDGET_STEPS.length; i++) {
    if (Math.abs(Math.log(budget / BUDGET_STEPS[i])) < Math.abs(Math.log(budget / BUDGET_STEPS[best]))) best = i;
  }
  return best;
}

/** `$0.09`, or more places for small amounts (`$0.0042`). */
export function formatUsd(usd: number): string {
  if (usd === 0) return "$0";
  return usd < 0.01 ? `$${usd.toFixed(4)}` : `$${usd.toFixed(2)}`;
}

/** `81.7K` tokens. */
export function formatTokens(n: number): string {
  if (n < 1000) return String(n);
  if (n < 1_000_000) return `${(n / 1000).toFixed(1)}K`;
  return `${(n / 1_000_000).toFixed(1)}M`;
}

/**
 * What a local peko has used this cycle and what it may spend. Spend is
 * counted for models with a price (Settings → Models); once a cycle's
 * spend reaches the budget, the peko makes no more model calls until
 * the cycle resets.
 */
export default function UsagePanel({
  name,
  priced,
  focused = false,
  onSeeAll,
  modelField,
}: {
  name: string;
  /** Whether the peko's model has a price, so spend is counted. */
  priced: boolean;
  /** Scroll to the panel and put the budget slider in focus (opened from the chat meter). */
  focused?: boolean;
  /** Open Settings → Usage, every peko's use over time ("See all usage"). */
  onSeeAll?: () => void;
  /** Where the peko's preferred model is picked: the model its spend comes from. */
  modelField?: ReactNode;
}) {
  const { t } = useTranslation();
  const queryClient = useQueryClient();
  const usage = usePekoUsage(name);
  const sectionRef = useRef<HTMLElement>(null);
  const sliderRef = useRef<HTMLInputElement>(null);
  const loaded = !!usage.data;
  useEffect(() => {
    if (!focused || !loaded) return;
    sectionRef.current?.scrollIntoView({ block: "center" });
    sliderRef.current?.focus({ preventScroll: true });
  }, [focused, loaded]);
  const save = useMutation({
    mutationFn: (config: UsageLimits) => principalSetLimits(name, config),
    onSuccess: (next) => queryClient.setQueryData(["principal-usage", name], next),
  });
  const [budget, setBudget] = useState("");
  const [cycle, setCycle] = useState<UsageCycle>("daily");

  const config = usage.data?.config;
  useEffect(() => {
    if (!config) return;
    setBudget(config.budget_per_cycle != null ? String(config.budget_per_cycle) : "");
    setCycle(config.cycle);
  }, [config?.budget_per_cycle, config?.cycle]); // eslint-disable-line react-hooks/exhaustive-deps

  if (usage.isLoading) {
    return (
      <div className="flex items-center gap-2 text-xs text-fg-subtle">
        <Loader2 className="h-3.5 w-3.5 animate-spin" /> {t("peko.usage.loading")}
      </div>
    );
  }
  // The model can be picked even when its use can't be read.
  if (!usage.data) {
    return modelField ? (
      <section className="rounded-xl border border-line bg-surface-raised p-3.5">{modelField}</section>
    ) : null;
  }

  const { state } = usage.data;
  const limits = usage.data.config;
  const spent = state.cost_usd ?? 0;
  const cap = limits.budget_per_cycle;
  const tone = spendTone(spent, cap);
  const over = tone === "over";
  const share = cap ? Math.min(1, spent / cap) : 0;
  const parsed = Number(budget.replace(/^\$/, ""));
  const step = nearestStep(budget.trim() === "" ? undefined : parsed);
  const soon = timeUntil(state.window_end);
  const budgetValid = budget.trim() === "" || (Number.isFinite(parsed) && parsed > 0);
  const changed =
    (budget.trim() === "" ? undefined : parsed) !== limits.budget_per_cycle || cycle !== limits.cycle;

  function submit(e: React.FormEvent) {
    e.preventDefault();
    if (!budgetValid || !changed) return;
    const next: UsageLimits = { ...limits, cycle };
    if (budget.trim() === "") delete next.budget_per_cycle;
    else next.budget_per_cycle = parsed;
    save.mutate(next);
  }

  return (
    <section
      ref={sectionRef}
      aria-labelledby="peko-usage"
      className="rounded-xl border border-line bg-surface-raised p-3.5"
    >
      <div className="flex items-baseline justify-between">
        <h3 id="peko-usage" className="flex items-center gap-1.5 text-xs font-semibold text-fg">
          <Wallet className="h-3.5 w-3.5 text-fg-muted" />
          {t("peko.usage.title", { period: t(`peko.usage.period.${state.cycle}`) })}
        </h3>
        <span className="text-2xs text-fg-subtle">
          {t("peko.usage.resets", {
            date: new Date(state.window_end).toLocaleString(currentLocale(), {
              dateStyle: "medium",
              timeStyle: "short",
            }),
          })}
          {soon && <span data-testid="usage-resets-in"> ({soon})</span>}
        </span>
      </div>

      <p className="mt-2 text-sm text-fg" data-testid="usage-spend">
        <Trans
          i18nKey={cap != null ? "peko.usage.spentOfBudget" : "peko.usage.spent"}
          values={{ cap: cap != null ? formatUsd(cap) : "" }}
          components={{
            amount: (
              <span
                className={
                  over ? "font-semibold text-danger" : tone === "near" ? "font-semibold text-warn" : "font-semibold"
                }
              >
                {formatUsd(spent)}
              </span>
            ),
          }}
        />
      </p>
      {cap != null && (
        <div className="mt-1 h-1.5 overflow-hidden rounded-full bg-surface-sunken" aria-hidden>
          <div
            className={over ? "h-full bg-danger" : tone === "near" ? "h-full bg-warn" : "h-full bg-brand"}
            style={{ width: `${Math.round(share * 100)}%` }}
          />
        </div>
      )}
      <p className="mt-1.5 text-2xs text-fg-muted">
        {t("peko.usage.tokensIn", { n: formatTokens(state.input_tokens) })}
        {(state.cache_read_tokens ?? 0) > 0 && (
          <span data-testid="usage-cached">
            {" "}
            {t("peko.usage.cached", { n: formatTokens(state.cache_read_tokens ?? 0) })}
          </span>
        )}{" "}
        · {t("peko.usage.tokensOut", { n: formatTokens(state.output_tokens) })} ·{" "}
        {t("peko.usage.requests", { count: state.request_count })}
      </p>
      {over && (
        <p className="mt-1.5 text-2xs text-danger" data-testid="usage-over-budget">
          {t("peko.usage.over")}
        </p>
      )}
      {!priced && (
        <p className="mt-1.5 text-2xs text-fg-subtle">
          {t("peko.usage.unpriced")}
        </p>
      )}

      <form onSubmit={submit} className="mt-3 flex flex-wrap items-center gap-2">
        <div className="flex w-full items-center gap-2">
          <input
            ref={sliderRef}
            type="range"
            min={0}
            max={BUDGET_STEPS.length - 1}
            step={1}
            value={step}
            aria-label={t("peko.usage.budgetSlider")}
            aria-valuetext={step === 0 ? t("peko.usage.noBudget") : formatUsd(BUDGET_STEPS[step])}
            onChange={(e) => {
              const next = BUDGET_STEPS[Number(e.target.value)];
              setBudget(next ? String(next) : "");
            }}
            data-testid="usage-budget-slider"
            className="h-1.5 min-w-0 flex-1 cursor-pointer"
          />
          <span className="w-16 shrink-0 text-right text-2xs tabular-nums text-fg-muted" aria-hidden>
            {budget.trim() === "" ? t("peko.usage.noBudget") : budgetValid ? formatUsd(parsed) : "—"}
          </span>
        </div>
        <label htmlFor="usage-budget" className="text-2xs text-fg-muted">
          {t("peko.usage.budget")}
        </label>
        <div className="flex items-center rounded-md border border-line-strong bg-surface-card transition-colors focus-within:border-accent focus-within:ring-2 focus-within:ring-accent-soft">
          <span className="pl-2 text-xs text-fg-subtle">$</span>
          <input
            id="usage-budget"
            inputMode="decimal"
            placeholder={t("peko.usage.none")}
            value={budget}
            onChange={(e) => setBudget(e.target.value)}
            className="w-20 bg-transparent px-1.5 py-1 text-xs text-fg outline-none"
          />
        </div>
        <select
          aria-label={t("peko.usage.budgetPeriod")}
          value={cycle}
          onChange={(e) => setCycle(e.target.value as UsageCycle)}
          className="select input-sm w-auto pr-7"
        >
          {CYCLES.map((c) => (
            <option key={c} value={c}>
              {t(`peko.usage.per.${c}`)}
            </option>
          ))}
        </select>
        <button
          type="submit"
          disabled={!budgetValid || !changed || save.isPending}
          className="btn-primary btn-sm"
        >
          {save.isPending ? t("common.saving") : t("common.save")}
        </button>
        {!budgetValid && <span className="text-2xs text-danger">{t("peko.usage.budgetInvalid")}</span>}
      </form>
      {save.error && (
        <p className="mt-1 text-2xs text-danger">
          {save.error instanceof Error ? save.error.message : String(save.error)}
        </p>
      )}
      {modelField && <div className="mt-3 border-t border-line pt-3">{modelField}</div>}
      {onSeeAll && (
        <button
          type="button"
          onClick={onSeeAll}
          data-testid="usage-see-all"
          className="link mt-3 inline-flex items-center gap-1 text-2xs"
        >
          <ChartColumn className="h-3 w-3" />
          {t("peko.meter.seeAll")}
        </button>
      )}
    </section>
  );
}

