/**
 * "Set a budget" from the Usage page's who table (runtime ADR-141 D8):
 * what one person or peko, or every visitor, may spend on models through
 * one of your pekos per day, week or month. Saved as the `budget` setting
 * of that peko's access matrix; when it runs out, their conversation
 * waits for the next period and you're asked whether to allow more.
 */
import { useState } from "react";
import { Loader2, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { accessSet } from "../../lib/api";
import { usePrincipals } from "../../hooks/usePrincipals";

const PERIODS = ["day", "week", "month"] as const;
type Period = (typeof PERIODS)[number];

export default function BudgetDialog({
  actor,
  name,
  onClose,
}: {
  /** The actor's address (`visitor:local:…`, `user:hub:…`). */
  actor: string;
  /** What to call them. */
  name: string;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const pekos = usePrincipals();
  const local = (pekos.data ?? []).filter((p) => !p.runtimeId || p.runtimeId === "local");
  const [peko, setPeko] = useState<string>("");
  const [who, setWho] = useState<"actor" | "visitors">("actor");
  const [amount, setAmount] = useState("1");
  const [period, setPeriod] = useState<Period>("day");
  const [busy, setBusy] = useState(false);
  const [done, setDone] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const chosen = peko || local[0]?.name || "";
  const usd = Number(amount.replace(/^\$/, ""));
  const valid = Number.isFinite(usd) && usd >= 0.01 && !!chosen;

  async function save(e: React.FormEvent) {
    e.preventDefault();
    if (!valid) return;
    setBusy(true);
    setError(null);
    try {
      const result = await accessSet(chosen, [
        {
          column: who === "actor" ? actor : "visitors",
          setting: "budget",
          value: `${usd.toFixed(2)}/${period}`,
        },
      ]);
      if (result.needs_confirm) {
        setError(t("settings.usage.budget.needsConfirm"));
      } else {
        setDone(result.summary);
      }
    } catch (err) {
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="modal-backdrop">
      <form
        role="dialog"
        aria-labelledby="budget-title"
        onSubmit={(e) => void save(e)}
        className="modal-panel max-w-md p-6"
        data-testid="budget-dialog"
      >
        <div className="flex items-start justify-between gap-4">
          <h2 id="budget-title" className="modal-title">
            {t("settings.usage.budget.title", { name })}
          </h2>
          <button
            type="button"
            onClick={onClose}
            aria-label={t("common.close")}
            title={t("common.close")}
            className="btn-icon -mr-2 -mt-2"
          >
            <X className="h-4 w-4" />
          </button>
        </div>
        <p className="mt-1.5 text-sm leading-relaxed text-fg-muted">{t("settings.usage.budget.intro")}</p>

        {done ? (
          <>
            <p className="mt-4 text-sm text-fg" data-testid="budget-done">
              {done}
            </p>
            <div className="mt-6 flex justify-end">
              <button type="button" onClick={onClose} className="btn-primary">
                {t("common.done")}
              </button>
            </div>
          </>
        ) : (
          <>
            <div className="mt-4 space-y-3">
              <label className="block">
                <span className="field-label">{t("settings.usage.budget.peko")}</span>
                <select
                  value={chosen}
                  onChange={(e) => setPeko(e.target.value)}
                  className="select mt-1"
                  data-testid="budget-peko"
                >
                  {local.map((p) => (
                    <option key={p.name} value={p.name}>
                      {p.name}
                    </option>
                  ))}
                </select>
              </label>
              <fieldset>
                <legend className="field-label">{t("settings.usage.budget.for")}</legend>
                <div className="mt-1 space-y-1 text-sm text-fg-soft">
                  <label className="flex items-center gap-2">
                    <input type="radio" checked={who === "actor"} onChange={() => setWho("actor")} />
                    {t("settings.usage.budget.forActor", { name })}
                  </label>
                  <label className="flex items-center gap-2">
                    <input
                      type="radio"
                      checked={who === "visitors"}
                      onChange={() => setWho("visitors")}
                      data-testid="budget-for-visitors"
                    />
                    {t("settings.usage.budget.forVisitors")}
                  </label>
                </div>
              </fieldset>
              <div className="flex items-end gap-2">
                <label className="block">
                  <span className="field-label">{t("settings.usage.budget.amount")}</span>
                  <div className="mt-1 flex items-center rounded-lg border border-line-strong bg-surface-card focus-within:border-accent focus-within:ring-2 focus-within:ring-accent-soft">
                    <span className="pl-3 text-sm text-fg-subtle">$</span>
                    <input
                      inputMode="decimal"
                      value={amount}
                      onChange={(e) => setAmount(e.target.value)}
                      className="w-24 bg-transparent px-2 py-2 text-sm text-fg outline-none"
                      data-testid="budget-amount"
                    />
                  </div>
                </label>
                <select
                  aria-label={t("settings.usage.budget.period")}
                  value={period}
                  onChange={(e) => setPeriod(e.target.value as Period)}
                  className="select w-auto"
                  data-testid="budget-period"
                >
                  {PERIODS.map((p) => (
                    <option key={p} value={p}>
                      {t(`settings.usage.budget.per.${p}`)}
                    </option>
                  ))}
                </select>
              </div>
              {!valid && amount.trim() !== "" && (
                <p className="text-2xs text-danger">{t("settings.usage.budget.invalid")}</p>
              )}
              {error && (
                <p className="text-2xs text-danger" data-testid="budget-error">
                  {error}
                </p>
              )}
            </div>
            <div className="mt-6 flex justify-end gap-2">
              <button type="button" onClick={onClose} className="btn-secondary">
                {t("common.cancel")}
              </button>
              <button type="submit" disabled={!valid || busy} className="btn-primary">
                {busy && <Loader2 className="h-4 w-4 animate-spin" />}
                {t("settings.usage.budget.save")}
              </button>
            </div>
          </>
        )}
      </form>
    </div>
  );
}
