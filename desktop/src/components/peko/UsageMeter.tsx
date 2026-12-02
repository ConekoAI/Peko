import { useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";
import { timeUntil } from "../../lib/format";
import { spendTone, usePekoUsage } from "../../hooks/usePekoUsage";
import { formatTokens, formatUsd } from "./UsagePanel";

const TONE = {
  ok: { pill: "border-line text-fg-muted hover:bg-surface-sunken", bar: "bg-brand" },
  near: { pill: "border-warn bg-warn-soft text-warn", bar: "bg-warn" },
  over: { pill: "border-danger bg-danger-soft text-danger", bar: "bg-danger" },
} as const;

/**
 * A local peko's spend this cycle, in the chat header: what it spent of
 * its budget, amber from 80% and red at the budget. Clicking it opens
 * the usage settings. Nothing shows until there is something to show.
 */
export default function UsageMeter({ name, onOpen }: { name: string; onOpen: () => void }) {
  const { t } = useTranslation();
  const { data } = usePekoUsage(name);
  if (!data) return null;
  const { state, config } = data;
  const spent = state.cost_usd ?? 0;
  const budget = config.budget_per_cycle;
  const tokens = state.input_tokens + state.output_tokens;
  const period = t(`peko.usage.period.${state.cycle}`);
  let text: string;
  if (budget != null) text = t("peko.meter.ofBudget", { spent: formatUsd(spent), budget: formatUsd(budget) });
  else if (spent > 0) text = t("peko.meter.spent", { spent: formatUsd(spent), period: period.toLowerCase() });
  else if (tokens > 0) text = t("peko.meter.tokens", { n: formatTokens(tokens), period: period.toLowerCase() });
  else return null;
  const tone = spendTone(spent, budget);
  const share = budget ? Math.min(1, spent / budget) : undefined;
  const resets = new Date(state.window_end).toLocaleString(currentLocale(), {
    weekday: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
  const soon = timeUntil(state.window_end);
  const title = [
    `${period}: ${text}`,
    t("peko.usage.resets", { date: soon ? `${resets} (${soon})` : resets }),
    tone === "over" ? t("peko.meter.overHint") : t("peko.meter.hint"),
  ].join("\n");
  return (
    <button
      type="button"
      onClick={onOpen}
      title={title}
      aria-label={title}
      data-testid="usage-meter"
      data-tone={tone}
      className={`inline-flex shrink-0 items-center gap-1.5 rounded-full border px-2 py-0.5 text-[11px] tabular-nums transition-colors ${TONE[tone].pill}`}
    >
      {share !== undefined && (
        <span className="h-1.5 w-8 overflow-hidden rounded-full bg-surface-sunken" aria-hidden>
          <span className={`block h-full ${TONE[tone].bar}`} style={{ width: `${Math.round(share * 100)}%` }} />
        </span>
      )}
      {text}
    </button>
  );
}
