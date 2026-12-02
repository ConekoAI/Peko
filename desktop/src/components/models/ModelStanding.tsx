// src/components/models/ModelStanding.tsx
//
// Where a model's account stands (runtime ADR-132 D4): the balance a
// provider reports, and the request and token limits its last reply
// carried, each as a meter with when it fills up again.

import { useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";
import { timeAgo, timeUntil } from "../../lib/format";
import type { ModelLeft } from "../../types";

/** A share of a limit still left, 0–1, and its meter's colour. */
export function leftTone(share: number): "ok" | "low" | "out" {
  if (share <= 0.05) return "out";
  if (share <= 0.2) return "low";
  return "ok";
}

const TONE_BAR = { ok: "bg-brand", low: "bg-warn", out: "bg-danger" } as const;
const TONE_TEXT = { ok: "text-fg", low: "font-medium text-warn", out: "font-medium text-danger" } as const;

function Meter({
  label,
  left,
  limit,
  resetAt,
  testId,
}: {
  label: string;
  left: number;
  limit?: number;
  resetAt?: string;
  testId: string;
}) {
  const { t } = useTranslation();
  const number = new Intl.NumberFormat(currentLocale(), { notation: "compact", maximumFractionDigits: 1 });
  const share = limit && limit > 0 ? Math.max(0, Math.min(1, left / limit)) : undefined;
  const tone = share === undefined ? "ok" : leftTone(share);
  const reset = resetAt ? timeUntil(resetAt) : "";
  const amount =
    limit !== undefined
      ? t("models.left.leftOf", { left: number.format(left), limit: number.format(limit) })
      : t("models.left.leftOnly", { left: number.format(left) });
  return (
    <div data-testid={testId} className="text-[11px]">
      <div className="flex items-baseline justify-between gap-2">
        <span className="text-fg-muted">{label}</span>
        <span className={`truncate tabular-nums ${TONE_TEXT[tone]}`}>{amount}</span>
      </div>
      {share !== undefined && (
        <div
          role="meter"
          aria-label={label}
          aria-valuemin={0}
          aria-valuemax={limit}
          aria-valuenow={left}
          className="mt-0.5 h-1 w-full overflow-hidden rounded-full bg-surface-sunken"
        >
          <div className={`h-full ${TONE_BAR[tone]}`} style={{ width: `${Math.round(share * 100)}%` }} />
        </div>
      )}
      {reset && <p className="mt-0.5 text-[10px] text-fg-subtle">{t("models.left.resets", { when: reset })}</p>}
    </div>
  );
}

export default function ModelStanding({ id, left }: { id: string; left?: ModelLeft }) {
  const { t } = useTranslation();
  if (!left) return null;
  let balanceText: string | null = null;
  if (left.balance) {
    const { remaining, currency } = left.balance;
    const number = new Intl.NumberFormat(currentLocale());
    try {
      balanceText = currency
        ? new Intl.NumberFormat(currentLocale(), { style: "currency", currency }).format(remaining)
        : number.format(remaining);
    } catch {
      // A currency code the platform does not know.
      balanceText = `${number.format(remaining)} ${currency ?? ""}`.trim();
    }
  }
  const limits = left.limits;
  const hasLimits = limits && (limits.requestsRemaining !== undefined || limits.tokensRemaining !== undefined);
  if (!balanceText && !hasLimits) return null;
  return (
    <div data-testid={`model-card-left-${id}`} className="mb-2 space-y-1.5">
      {balanceText && (
        <p className="text-[11px] text-fg-muted">{t("models.left.balance", { amount: balanceText })}</p>
      )}
      {limits?.requestsRemaining !== undefined && (
        <Meter
          label={t("models.left.requests")}
          left={limits.requestsRemaining}
          limit={limits.requestsLimit}
          resetAt={limits.requestsResetAt}
          testId={`model-card-requests-${id}`}
        />
      )}
      {limits?.tokensRemaining !== undefined && (
        <Meter
          label={t("models.left.tokens")}
          left={limits.tokensRemaining}
          limit={limits.tokensLimit}
          resetAt={limits.tokensResetAt}
          testId={`model-card-tokens-${id}`}
        />
      )}
      {hasLimits && limits && (
        <p className="text-[10px] text-fg-subtle">{t("models.left.asOf", { when: timeAgo(limits.seenAt) })}</p>
      )}
    </div>
  );
}
