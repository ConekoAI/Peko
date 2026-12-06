import { Laptop } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import {
  LENDABLE_TOOLS,
  lendingDecide,
  lendingList,
  lendingSet,
  lendingWithdraw,
  pickFolder,
  type Lending,
} from "../lib/api";

const KEY = ["lending"];

function message(e: unknown): string {
  return e instanceof Error ? e.message : String(e);
}

/**
 * Lending this computer's tools to your pekos on your other computers
 * (runtime ADR-145): what is lent, calls waiting for you here, lending a
 * peko more, and what your other computers lend the pekos here.
 */
export default function LendingSetting({ className }: { className?: string }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const lending = useQuery({
    queryKey: KEY,
    queryFn: lendingList,
    refetchInterval: 5000,
    retry: false,
  });
  const [peko, setPeko] = useState("");
  const [tools, setTools] = useState<string[]>(["Read", "Glob", "Grep"]);
  const [roots, setRoots] = useState<string[]>([]);
  const [askBash, setAskBash] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = (work: () => Promise<Lending>) => {
    setBusy(true);
    setError(null);
    work()
      .then((body) => qc.setQueryData(KEY, body))
      .catch((e: unknown) => setError(message(e)))
      .finally(() => setBusy(false));
  };

  const data = lending.data;
  const pekos = data?.pekos ?? [];
  const chosen = pekos.find((p) => `${p.peko}@${p.host}` === peko);
  const needsFolder = tools.some((tool) => tool !== "Computer");

  return (
    <div className={className} data-testid="lending-setting">
      <div className="h-section flex items-center gap-1.5">
        <Laptop className="h-4 w-4 text-brand-text" />
        {t("layout.lending.title")}
      </div>
      <p className="field-hint mt-0.5">{t("layout.lending.hint")}</p>

      {data?.waiting.map((w) => (
        <div key={w.call_id} className="mt-3 rounded border border-warn/40 p-2 text-sm" data-testid="lending-waiting">
          <div>{t("layout.lending.waiting", { peko: w.peko, tool: w.tool })}</div>
          <pre className="mt-1 max-h-24 overflow-auto whitespace-pre-wrap text-xs text-fg-soft">
            {JSON.stringify(w.params, null, 1)}
          </pre>
          <div className="mt-2 flex gap-2">
            <button type="button" className="btn-primary btn-sm" disabled={busy} onClick={() => run(() => lendingDecide(w.call_id, true))}>
              {t("layout.lending.allow")}
            </button>
            <button type="button" className="btn-secondary btn-sm" disabled={busy} onClick={() => run(() => lendingDecide(w.call_id, false))}>
              {t("layout.lending.refuse")}
            </button>
          </div>
        </div>
      ))}

      {data && data.lent.length > 0 && (
        <ul className="mt-3 space-y-2 text-sm" data-testid="lending-lent">
          {data.lent.map((l) => (
            <li key={l.peko} className="flex items-start justify-between gap-3">
              <span>
                <span className="font-medium">{l.name}</span>{" "}
                <span className="text-fg-soft">
                  {t("layout.lending.lentLine", {
                    tools: l.tools.join(", "),
                    folders: l.roots.length ? l.roots.join(", ") : t("layout.lending.noFolder"),
                  })}
                </span>
                {l.ask.length > 0 && (
                  <span className="field-hint block">{t("layout.lending.asksBefore", { tools: l.ask.join(", ") })}</span>
                )}
              </span>
              <button
                type="button"
                className="btn-secondary btn-sm shrink-0"
                disabled={busy}
                onClick={() => run(() => lendingWithdraw({ peko: l.peko }))}
              >
                {t("layout.lending.stop")}
              </button>
            </li>
          ))}
        </ul>
      )}

      <div className="mt-3 space-y-2 text-sm">
        {pekos.length === 0 ? (
          <p className="field-hint">{t("layout.lending.noPekos")}</p>
        ) : (
          <>
            <label className="block">
              <span className="text-xs font-semibold text-fg-soft">{t("layout.lending.peko")}</span>
              <select
                className="input mt-1 w-full"
                value={peko}
                onChange={(e) => setPeko(e.target.value)}
                data-testid="lending-peko"
              >
                <option value="">{t("layout.lending.choosePeko")}</option>
                {pekos.map((p) => (
                  <option key={`${p.peko}@${p.host}`} value={`${p.peko}@${p.host}`}>
                    {t("layout.lending.pekoOn", { peko: p.name, computer: p.host_name })}
                  </option>
                ))}
              </select>
            </label>
            <div>
              <span className="text-xs font-semibold text-fg-soft">{t("layout.lending.tools")}</span>
              <div className="mt-1 flex flex-wrap gap-x-4 gap-y-1">
                {LENDABLE_TOOLS.map((tool) => (
                  <label key={tool} className="flex items-center gap-1.5">
                    <input
                      type="checkbox"
                      checked={tools.includes(tool)}
                      onChange={(e) =>
                        setTools((now) => (e.target.checked ? [...now, tool] : now.filter((x) => x !== tool)))
                      }
                    />
                    {tool}
                  </label>
                ))}
              </div>
            </div>
            <div>
              <span className="text-xs font-semibold text-fg-soft">{t("layout.lending.folders")}</span>
              <ul className="mt-1 space-y-1">
                {roots.map((root) => (
                  <li key={root} className="flex items-center justify-between gap-2">
                    <code className="truncate text-xs">{root}</code>
                    <button type="button" className="btn-ghost btn-sm" onClick={() => setRoots((now) => now.filter((r) => r !== root))}>
                      {t("layout.lending.remove")}
                    </button>
                  </li>
                ))}
              </ul>
              <button
                type="button"
                className="btn-secondary btn-sm mt-1"
                onClick={() => {
                  void pickFolder().then((picked) => {
                    if (picked) setRoots((now) => (now.includes(picked) ? now : [...now, picked]));
                  });
                }}
              >
                {t("layout.lending.addFolder")}
              </button>
            </div>
            {tools.includes("Bash") && (
              <>
                <p className="text-xs text-warn" data-testid="lending-bash-warning">
                  {t("layout.lending.bashWarning")}
                </p>
                <label className="flex items-center gap-1.5">
                  <input type="checkbox" checked={askBash} onChange={(e) => setAskBash(e.target.checked)} />
                  {t("layout.lending.askBash")}
                </label>
              </>
            )}
            <button
              type="button"
              className="btn-primary btn-sm"
              disabled={busy || !chosen || tools.length === 0 || (needsFolder && roots.length === 0)}
              data-testid="lending-lend"
              onClick={() => {
                if (!chosen) return;
                run(() =>
                  lendingSet({
                    peko: chosen.peko,
                    on: chosen.host,
                    tools,
                    roots,
                    ask: askBash && tools.includes("Bash") ? ["Bash"] : [],
                  }),
                );
              }}
            >
              {t("layout.lending.lend")}
            </button>
          </>
        )}
      </div>

      {data && data.recent.length > 0 && (
        <div className="mt-3">
          <div className="text-xs font-semibold text-fg-soft">{t("layout.lending.recent")}</div>
          <ul className="mt-1 space-y-0.5 text-xs text-fg-soft">
            {data.recent.slice(0, 5).map((r) => (
              <li key={r.call_id}>
                {t("layout.lending.recentLine", { tool: r.tool, state: r.state, at: new Date(r.at).toLocaleTimeString() })}
              </li>
            ))}
          </ul>
        </div>
      )}

      {data && data.lent_to_mine.length > 0 && (
        <div className="mt-4">
          <div className="text-xs font-semibold text-fg-soft">{t("layout.lending.lentToMine")}</div>
          <ul className="mt-1 space-y-2 text-sm" data-testid="lending-to-mine">
            {data.lent_to_mine.map((m) => (
              <li key={`${m.computer_id}:${m.peko_key}`} className="flex items-start justify-between gap-3">
                <span>
                  {t("layout.lending.toMineLine", { computer: m.computer, peko: m.peko, tools: m.tools.join(", ") })}
                  {!m.online && <span className="field-hint ml-1">{t("layout.lending.offline")}</span>}
                </span>
                <button
                  type="button"
                  className="btn-secondary btn-sm shrink-0"
                  disabled={busy}
                  onClick={() => run(() => lendingWithdraw({ computer: m.computer_id, peko: m.peko_key }))}
                >
                  {t("layout.lending.stop")}
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}

      {(error || lending.error) && (
        <p className="mt-2 text-xs text-danger" role="alert">
          {error ?? message(lending.error)}
        </p>
      )}
    </div>
  );
}
