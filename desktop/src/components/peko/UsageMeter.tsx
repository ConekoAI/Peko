import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { ChartColumn, SlidersHorizontal, Wallet } from "lucide-react";
import { Trans, useTranslation } from "react-i18next";

import { currentLocale } from "../../i18n";
import { timeUntil } from "../../lib/format";
import { spendTone, usePekoUsage } from "../../hooks/usePekoUsage";
import { formatTokens, formatUsd } from "./UsagePanel";

const TONE = {
  ok: { ring: "stroke-brand", bar: "bg-brand", text: "text-fg-muted" },
  near: { ring: "stroke-warn", bar: "bg-warn", text: "text-warn" },
  over: { ring: "stroke-danger", bar: "bg-danger", text: "text-danger" },
} as const;

/** The ring's radius and length, in its 16-unit drawing. */
const R = 6;
const LENGTH = 2 * Math.PI * R;

/**
 * A peko's spend this cycle, in the chat header: a small ring that
 * fills toward the budget, amber from 80% and red at it. Clicking it
 * opens a card with the numbers (spent, share, when it resets, tokens)
 * and a button to the usage settings. Only its owner sees it. In the chat
 * header (`header`) it always shows, $0 at the start of a cycle, so the
 * way to the numbers is always there; elsewhere nothing shows until there
 * is something to show.
 *
 * One of your pekos on another computer (`runtimeId`) has the same meter,
 * read from that computer: the numbers, and in the buttons' place where
 * its limits are set (`setOn`). Nothing shows while that computer hasn't
 * answered.
 *
 * The card floats over the window, kept inside it, so a narrow column
 * (a group's members) does not cut it off.
 */
export default function UsageMeter({
  name,
  runtimeId = "local",
  header: headerProp,
  onOpen,
  onSeeAll,
  setOn,
  extra,
}: {
  name: string;
  /** Where the peko runs: `local` (default), or `hub:<url>`. */
  runtimeId?: string;
  /**
   * Always shown, with the share of the budget, as in a chat's header.
   * Defaults to whether `onSeeAll` is given.
   */
  header?: boolean;
  /** Open its usage settings; a peko on this computer. */
  onOpen?: () => void;
  /** Open Settings → Usage, every peko's use over time. */
  onSeeAll?: () => void;
  /** The computer its limits are set on; a peko on another computer. */
  setOn?: string;
  /**
   * More of this peko's use, under the numbers (in a group: how often
   * other pekos woke it). Given, the meter shows even before any spend.
   * `close` shuts the card.
   */
  extra?: (close: () => void) => ReactNode;
}) {
  const { t } = useTranslation();
  const header = headerProp ?? !!onSeeAll;
  const { data } = usePekoUsage(name, true, runtimeId);
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const card = useRef<HTMLDivElement>(null);
  const [at, setAt] = useState<{ left: number; top: number } | null>(null);

  // Under the ring, its right edge on the ring's; above it when there is
  // no room below; always inside the window.
  useLayoutEffect(() => {
    if (!open) {
      setAt(null);
      return;
    }
    const place = () => {
      const anchor = ref.current?.getBoundingClientRect();
      const box = card.current?.getBoundingClientRect();
      if (!anchor || !box) return;
      const gap = 6;
      const left = Math.max(8, Math.min(anchor.right - box.width, window.innerWidth - box.width - 8));
      const below = anchor.bottom + gap;
      const top =
        below + box.height <= window.innerHeight - 8 ? below : Math.max(8, anchor.top - gap - box.height);
      setAt({ left, top });
    };
    place();
    window.addEventListener("resize", place);
    window.addEventListener("scroll", place, true);
    return () => {
      window.removeEventListener("resize", place);
      window.removeEventListener("scroll", place, true);
    };
  }, [open]);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      const target = e.target as Node;
      if (ref.current?.contains(target) || card.current?.contains(target)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onMouseDown);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onMouseDown);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  if (!data) return null;
  const more = extra?.(() => setOpen(false));
  const { state, config } = data;
  const spent = state.cost_usd ?? 0;
  const budget = config.budget_per_cycle;
  const tokens = state.input_tokens + state.output_tokens;
  const period = t(`peko.usage.period.${state.cycle}`);
  let text: string;
  if (budget != null) text = t("peko.meter.ofBudget", { spent: formatUsd(spent), budget: formatUsd(budget) });
  else if (spent > 0) text = t("peko.meter.spent", { spent: formatUsd(spent), period: period.toLowerCase() });
  else if (tokens > 0) text = t("peko.meter.tokens", { n: formatTokens(tokens), period: period.toLowerCase() });
  else if (more || header) text = t("peko.meter.spent", { spent: formatUsd(0), period: period.toLowerCase() });
  else return null;

  const tone = spendTone(spent, budget);
  const share = budget ? Math.min(1, spent / budget) : undefined;
  const percent = budget ? Math.round((spent / budget) * 100) : undefined;
  const resets = new Date(state.window_end).toLocaleString(currentLocale(), {
    weekday: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
  const soon = timeUntil(state.window_end);
  const resetsLine = t("peko.usage.resets", { date: soon ? `${resets} (${soon})` : resets });
  const summary = `${period}: ${text}`;

  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        onClick={() => setOpen((was) => !was)}
        aria-label={summary}
        title={summary}
        aria-expanded={open}
        data-testid="usage-meter"
        data-tone={tone}
        className={`flex h-8 items-center gap-1.5 rounded-lg px-2 text-xs tabular-nums text-fg-muted transition-colors hover:bg-surface-sunken ${
          open ? "bg-surface-sunken" : ""
        }`}
      >
        <svg viewBox="0 0 16 16" className="h-4 w-4 -rotate-90" fill="none" strokeWidth="2" aria-hidden>
          {/* No budget: a dashed ring, since there is nothing to fill toward. */}
          <circle
            cx="8"
            cy="8"
            r={R}
            className={share === undefined ? "stroke-fg-subtle" : "stroke-line-strong"}
            strokeDasharray={share === undefined ? "2 2.7" : undefined}
          />
          {share !== undefined && share > 0 && (
            <circle
              cx="8"
              cy="8"
              r={R}
              className={TONE[tone].ring}
              strokeLinecap="round"
              strokeDasharray={`${share * LENGTH} ${LENGTH}`}
            />
          )}
        </svg>
        {header && percent !== undefined && <span>{percent}%</span>}
      </button>

      {open &&
        createPortal(
          <div
            ref={card}
            role="dialog"
            aria-label={t("peko.usage.title", { period })}
            data-testid="usage-card"
            // A card it opens from (a profile) stays open around it.
            data-floating
            className="popover fixed z-[60] w-72 space-y-3 p-3.5"
            // Measured unseen first, then placed.
            style={at ?? { left: 0, top: 0, visibility: "hidden" }}
          >
            <h3 className="flex items-center gap-1.5 text-xs font-semibold text-fg">
              <Wallet className="h-3.5 w-3.5 text-fg-muted" />
              {t("peko.usage.title", { period })}
            </h3>

            <div>
              <div className="flex items-baseline justify-between gap-3 text-xs">
                <span className="font-medium text-fg">
                  {budget != null ? (
                    <Trans
                      i18nKey="peko.usage.spentOfBudget"
                      values={{ cap: formatUsd(budget) }}
                      components={{ amount: <span className="tabular-nums">{formatUsd(spent)}</span> }}
                    />
                  ) : (
                    <Trans
                      i18nKey="peko.usage.spent"
                      components={{ amount: <span className="tabular-nums">{formatUsd(spent)}</span> }}
                    />
                  )}
                </span>
                <span className={`shrink-0 tabular-nums ${TONE[tone].text}`} data-testid="usage-percent">
                  {percent !== undefined ? `${percent}%` : t("peko.usage.noBudget")}
                </span>
              </div>
              {share !== undefined && (
                <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-surface-sunken" aria-hidden>
                  <div className={`h-full rounded-full ${TONE[tone].bar}`} style={{ width: `${share * 100}%` }} />
                </div>
              )}
            </div>

            <dl className="space-y-1 text-xs text-fg-muted">
              <div className="flex justify-between gap-3">
                <dt className="first-letter:uppercase">{resetsLine}</dt>
              </div>
              <div className="flex justify-between gap-3 tabular-nums">
                <dt>
                  {t("peko.usage.tokensIn", { n: formatTokens(state.input_tokens) })}
                  {" · "}
                  {t("peko.usage.tokensOut", { n: formatTokens(state.output_tokens) })}
                </dt>
                <dd>{t("peko.usage.requests", { count: state.request_count })}</dd>
              </div>
            </dl>

            {tone === "over" && <p className="note-danger px-2.5 py-2 text-xs">{t("peko.usage.over")}</p>}

            {more}

            {setOn && (
              <p className="text-xs text-fg-subtle" data-testid="usage-set-on">
                {t("peko.meter.setOn", { computer: setOn })}
              </p>
            )}

            {(onSeeAll || onOpen) && (
              <div className="flex justify-end gap-2">
                {onSeeAll && (
                  <button
                    type="button"
                    onClick={() => {
                      setOpen(false);
                      onSeeAll();
                    }}
                    data-testid="usage-see-all"
                    className="btn-ghost btn-sm"
                  >
                    <ChartColumn className="h-3.5 w-3.5" />
                    {t("peko.meter.seeAll")}
                  </button>
                )}
                {onOpen && (
                  <button
                    type="button"
                    onClick={() => {
                      setOpen(false);
                      onOpen();
                    }}
                    data-testid="usage-settings"
                    className="btn-secondary btn-sm"
                  >
                    <SlidersHorizontal className="h-3.5 w-3.5" />
                    {t("peko.meter.settings")}
                  </button>
                )}
              </div>
            )}
          </div>,
          document.body,
        )}
    </div>
  );
}
