import { useState } from "react";
import { AlertCircle, Download, ExternalLink, Loader2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import type { TFunction } from "i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { DOWNLOAD_PAGE_URL } from "../lib/api";
import Tooltip from "./Tooltip";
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
 * Desktop exists. One click downloads it, installs it and restarts the
 * app; the tooltip says so before the click and shows how far along it
 * is after. Where the app can't replace itself (a Linux package
 * install), or when the update didn't go through, the click opens the
 * download page instead. Settings → About always has it too.
 */
export default function UpdateButton() {
  const { t } = useTranslation();
  const { data } = useAppUpdate();
  const { state, busy, install } = useUpdateInstall();

  const version = data?.available;
  if (!version) return null;

  const failed = state.phase === "failed";
  const installs = data.canInstall && !failed;
  // What a click does, and what it means for the person.
  const action = installs ? installLabel(state, t) : t("layout.update.downloadPage");
  const about = failed ? t("layout.update.failed") : t("layout.update.available", { version });

  return (
    <Tooltip
      keepOnClick
      label={
        <span data-testid="update-tooltip">
          <span className="block text-fg">{action}</span>
          <span className="block font-normal text-fg-muted">{about}</span>
        </span>
      }
    >
      <button
        type="button"
        onClick={() => {
          if (busy) return;
          if (installs) void install();
          else void openUrl(DOWNLOAD_PAGE_URL);
        }}
        aria-label={action}
        aria-disabled={busy || undefined}
        data-no-drag
        data-testid="update-button"
        className={[
          "flex h-7 w-7 items-center justify-center rounded-md transition-colors",
          failed ? "text-danger" : "text-brand-text",
          busy ? "cursor-default" : "hover:bg-surface-sunken",
        ].join(" ")}
      >
        {busy ? (
          <Loader2 className="h-3.5 w-3.5 animate-spin" />
        ) : failed ? (
          <AlertCircle className="h-3.5 w-3.5" />
        ) : installs ? (
          <Download className="h-3.5 w-3.5" />
        ) : (
          <ExternalLink className="h-3.5 w-3.5" />
        )}
      </button>
    </Tooltip>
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
      <dd className="flex shrink-0 items-center gap-2">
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
