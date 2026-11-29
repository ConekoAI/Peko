import { ShieldCheck } from "lucide-react";
import { useTranslation } from "react-i18next";

import { track } from "../lib/usage";
import { usePrivacy, useSetPrivacy } from "../hooks/usePrivacy";
import PrivacySwitches from "./PrivacySwitches";

/**
 * Settings → Privacy: the same two switches as first-run setup's privacy
 * step (pekohub ADR-014). Turning one off stops sending at once. An
 * install that never went through setup was never asked, so nothing is
 * sent and both show off; turning one on here is the choice.
 */
export default function PrivacySettings({ className }: { className?: string }) {
  const { t } = useTranslation();
  const { data: stored } = usePrivacy();
  const save = useSetPrivacy();
  if (!stored) return null;
  const shown = stored.acknowledged
    ? stored
    : { ...stored, crashReports: false, usageEvents: false };

  return (
    <div className={className} data-testid="privacy-settings">
      <h3 className="h-section flex items-center gap-1.5">
        <ShieldCheck className="h-4 w-4 text-brand-text" />
        {t("settings.privacy.title")}
      </h3>
      <p className="field-hint mb-3 mt-0.5">{t("settings.privacy.noticeBody")}</p>
      <PrivacySwitches
        value={shown}
        disabled={save.isPending}
        onChange={(next) => {
          // Counted before the switch is saved, so turning usage counts
          // off is itself the last thing counted.
          track("settings_changed", {
            setting: next.usageEvents !== shown.usageEvents ? "usage_events" : "crash_reports",
          });
          save.mutate({ ...shown, ...next, acknowledged: true });
        }}
      />
      {save.error && (
        <p className="mt-2 text-xs text-danger" role="alert">
          {save.error instanceof Error ? save.error.message : String(save.error)}
        </p>
      )}
    </div>
  );
}
