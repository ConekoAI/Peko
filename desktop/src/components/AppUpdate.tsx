import { useEffect, useRef, useState } from "react";
import { Download, ExternalLink, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { DOWNLOAD_PAGE_URL } from "../lib/api";
import { useAppUpdate, useUpdateInstall, type InstallState } from "../hooks/useAppUpdate";

/** What the update button says while the update is under way. */
export function installLabel(state: InstallState, t: TFunction): string {
  if (state.phase === "installing") return t("layout.update.installing");
  if (state.phase === "downloading") {
    return state.fraction === null
      ? t("layout.update.downloading")
      : t("layout.update.downloadingPercent", { percent: Math.round(state.fraction * 100) });
  }
  return t("layout.update.install");
}

/**
 * A download icon in the title bar, shown only while a newer Peko
 * Desktop exists. It opens a small card saying what updating does, with
 * one button that downloads it, installs it and restarts the app. Where
 * the app can't replace itself (a Linux package install), the card links
 * the download page instead. Settings → About always has it too.
 */
export default function UpdateButton() {
  const { t } = useTranslation();
  const { data } = useAppUpdate();
  const { state, busy, install } = useUpdateInstall();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onMouseDown = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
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

  const version = data?.available;
  if (!version) return null;

  return (
    <div ref={ref} className="relative" data-no-drag>
      <button
        type="button"
        onClick={() => setOpen((was) => !was)}
        aria-label={t("layout.update.label", { version })}
        aria-expanded={open}
        title={t("layout.update.label", { version })}
        data-testid="update-button"
        className="flex h-7 w-7 items-center justify-center rounded-md text-brand transition-colors hover:bg-surface-sunken"
      >
        {busy ? <Loader2 className="h-4 w-4 animate-spin" /> : <Download className="h-4 w-4" />}
      </button>
      {open && (
        <div
          role="dialog"
          aria-label={t("layout.update.label", { version })}
          data-testid="update-card"
          className="absolute right-0 top-full z-50 mt-1 w-72 space-y-3 rounded-xl border border-line bg-surface p-4 text-sm text-fg-soft shadow-pop"
        >
          <p>{state.phase === "failed" ? t("layout.update.failed") : t("layout.update.available", { version })}</p>
          {data.canInstall && state.phase !== "failed" ? (
            <button type="button" onClick={() => void install()} disabled={busy} className="btn-primary w-full justify-center">
              {busy && <Loader2 className="h-4 w-4 animate-spin" />}
              {installLabel(state, t)}
            </button>
          ) : (
            <button
              type="button"
              onClick={() => void openUrl(DOWNLOAD_PAGE_URL)}
              className="btn-secondary w-full justify-center"
            >
              {t("layout.update.downloadPage")}
              <ExternalLink className="h-3.5 w-3.5" />
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/** Settings → About: ask for a newer version now, and install it from here. */
export function UpdateRow() {
  const { t } = useTranslation();
  const update = useAppUpdate();
  const { state, busy, install } = useUpdateInstall();
  // Say how a check went only once the person asked for one.
  const [asked, setAsked] = useState(false);
  const version = update.data?.available;

  let note: string | null = null;
  if (state.phase === "failed") note = t("layout.update.failed");
  else if (version) note = t("settings.about.updateAvailable", { version });
  else if (asked && update.isError && !update.isFetching) note = t("settings.about.checkFailed");
  else if (asked && update.data && !update.isFetching) note = t("settings.about.upToDate");

  return (
    <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2" data-testid="update-row">
      <dt className="min-w-0 text-fg-muted" aria-live="polite">
        {note ?? t("settings.about.updates")}
      </dt>
      <dd className="flex flex-shrink-0 items-center gap-2">
        {version && update.data?.canInstall && state.phase !== "failed" ? (
          <button type="button" onClick={() => void install()} disabled={busy} className="btn-primary">
            {installLabel(state, t)}
          </button>
        ) : version ? (
          <button type="button" onClick={() => void openUrl(DOWNLOAD_PAGE_URL)} className="btn-secondary">
            {t("layout.update.downloadPage")}
            <ExternalLink className="h-3 w-3" />
          </button>
        ) : (
          <button
            type="button"
            onClick={() => {
              setAsked(true);
              void update.refetch();
            }}
            disabled={update.isFetching}
            className="btn-secondary"
          >
            {update.isFetching ? t("settings.about.checking") : t("settings.about.checkUpdates")}
          </button>
        )}
      </dd>
    </div>
  );
}
