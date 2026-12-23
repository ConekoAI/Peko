import { Globe } from "lucide-react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { principalBrowser, sharedBrowser } from "../lib/api";

const KEY = ["shared-browser"];

/**
 * The browser you share with your pekos on this computer (runtime
 * ADR-163): open it, sign in with no peko connected, the sites you keep
 * to yourself, and which pekos share it.
 */
export default function SharedBrowserSetting({ className }: { className?: string }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const browser = useQuery({
    queryKey: KEY,
    queryFn: () => sharedBrowser("status"),
    refetchInterval: 5000,
    retry: false,
  });
  const [site, setSite] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const run = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await work();
      return true;
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      return false;
    } finally {
      setBusy(false);
      void qc.invalidateQueries({ queryKey: KEY });
    }
  };

  const data = browser.data;
  return (
    <div className={className} data-testid="shared-browser-setting">
      <div className="h-section flex items-center gap-1.5">
        <Globe className="h-4 w-4 text-brand-text" />
        {t("layout.browser.title")}
      </div>
      <p className="field-hint mt-0.5">{t("layout.browser.hint")}</p>

      <p className="field-hint mt-1">{t("chat.browser.careful")}</p>

      {data && !data.available && (
        <div className="mt-3 text-sm" data-testid="shared-browser-none">
          <p className="text-xs text-warn">{t("layout.browser.none")}</p>
          {data.install?.running ? (
            <p className="mt-2 text-xs text-fg-soft">
              {t("layout.browser.downloading", {
                percent: data.install.total_bytes
                  ? Math.floor((100 * (data.install.done_bytes ?? 0)) / data.install.total_bytes)
                  : 0,
              })}
            </p>
          ) : (
            <button
              type="button"
              className="btn-primary btn-sm mt-2"
              disabled={busy}
              onClick={() => void run(() => sharedBrowser("install"))}
              data-testid="shared-browser-download"
            >
              {t("layout.browser.download")}
            </button>
          )}
          <p className="field-hint mt-1">{t("layout.browser.downloadHint")}</p>
          {data.install?.error && <p className="mt-1 text-xs text-danger">{data.install.error}</p>}
        </div>
      )}

      {data?.available && data.windows && (
        <div className="mt-3 flex flex-wrap items-center gap-2">
          {data.signing_in ? (
            <>
              <button
                type="button"
                className="btn-primary btn-sm"
                disabled={busy}
                onClick={() => void run(() => sharedBrowser("sign_in_done"))}
                data-testid="shared-browser-done"
              >
                {t("chat.browser.done")}
              </button>
              <span className="text-xs text-fg-soft">{t("chat.browser.signingInHint")}</span>
            </>
          ) : (
            <>
              <button
                type="button"
                className="btn-primary btn-sm"
                disabled={busy}
                onClick={() => void run(() => sharedBrowser("show"))}
                data-testid="shared-browser-show"
              >
                {t("layout.browser.show")}
              </button>
              <button
                type="button"
                className="btn-secondary btn-sm"
                disabled={busy}
                title={t("chat.browser.signInTitle")}
                onClick={() => void run(() => sharedBrowser("sign_in"))}
                data-testid="shared-browser-sign-in"
              >
                {t("chat.browser.signIn")}
              </button>
            </>
          )}
        </div>
      )}

      {data && (
        <div className="mt-4 text-sm">
          <div className="text-xs font-semibold text-fg-soft">{t("layout.browser.kept")}</div>
          <p className="field-hint">{t("layout.browser.keptHint")}</p>
          <ul className="mt-1 space-y-1" data-testid="shared-browser-kept">
            {data.kept_sites.map((kept) => (
              <li key={kept} className="flex items-center justify-between gap-2">
                <span className="truncate">{kept}</span>
                <button
                  type="button"
                  className="btn-ghost btn-sm"
                  disabled={busy}
                  onClick={() => void run(() => sharedBrowser("keep_site", { site: kept, keep: false }))}
                >
                  {t("layout.browser.remove")}
                </button>
              </li>
            ))}
          </ul>
          <form
            className="mt-1 flex gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              if (!site.trim()) return;
              void run(() => sharedBrowser("keep_site", { site: site.trim(), keep: true })).then((ok) => {
                if (ok) setSite("");
              });
            }}
          >
            <input
              className="input input-sm min-w-0 flex-1"
              value={site}
              onChange={(e) => setSite(e.target.value)}
              placeholder={t("layout.browser.sitePlaceholder")}
              aria-label={t("layout.browser.kept")}
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              data-testid="shared-browser-site"
            />
            <button type="submit" className="btn-secondary btn-sm shrink-0" disabled={busy || !site.trim()}>
              {t("layout.browser.add")}
            </button>
          </form>
        </div>
      )}

      {data && data.pekos.length > 0 && (
        <div className="mt-4 text-sm">
          <div className="text-xs font-semibold text-fg-soft">{t("layout.browser.pekos")}</div>
          <p className="field-hint">{t("layout.browser.pekosHint")}</p>
          <ul className="mt-1 space-y-1" data-testid="shared-browser-pekos">
            {data.pekos.map((peko) => (
              <li key={peko.name}>
                <label className="flex cursor-pointer items-center gap-2">
                  <input
                    type="checkbox"
                    role="switch"
                    aria-checked={peko.shared}
                    checked={peko.shared}
                    disabled={busy}
                    onChange={(e) => {
                      const shared = e.target.checked;
                      void run(() => principalBrowser(peko.name, "local", "share", { shared }));
                    }}
                  />
                  {peko.name}
                </label>
              </li>
            ))}
          </ul>
        </div>
      )}

      {(error || browser.error) && (
        <p className="mt-2 text-xs text-danger" role="alert">
          {error ?? (browser.error instanceof Error ? browser.error.message : String(browser.error))}
        </p>
      )}
    </div>
  );
}
