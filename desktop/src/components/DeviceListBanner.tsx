import { ShieldAlert } from "lucide-react";
import { useTranslation } from "react-i18next";
import { PEKOHUB_SIGN_IN_EVENT } from "../lib/pekohubSignIn";
import { useAccountDevices } from "../hooks/useAccountDevices";
import { openSettings } from "../lib/settingsModal";

/**
 * Above every page while this computer is signed in to PekoHub but not on
 * its account's devices (runtime ADR-111): what it sends as you waits,
 * and nothing else says why. One button goes to where it joins.
 */
export default function DeviceListBanner() {
  const { t } = useTranslation();
  const { data } = useAccountDevices();
  // Runtime ADR-152 D8: PekoHub no longer knows this computer. The owner
  // signs in again, or removes it from this computer (the danger zone).
  if (data?.removed) {
    return (
      <div
        role="status"
        data-testid="computer-removed-banner"
        className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-xl border border-warn/30 bg-warn-soft px-4 py-2.5 text-sm text-fg"
      >
        <ShieldAlert className="h-4 w-4 shrink-0 text-warn" />
        <span className="min-w-0 flex-1">
          {data.removed.how === "off_list" ? t("layout.deviceList.offList") : t("layout.deviceList.forgotten")}
        </span>
        <button
          type="button"
          className="btn-primary btn-xs"
          onClick={() => window.dispatchEvent(new Event(PEKOHUB_SIGN_IN_EVENT))}
          data-testid="computer-removed-sign-in"
        >
          {t("layout.deviceList.signInAgain")}
        </button>
        <button
          type="button"
          className="btn-secondary btn-xs"
          onClick={() => openSettings("devices")}
          data-testid="computer-removed-remove"
        >
          {t("layout.deviceList.removeHere")}
        </button>
      </div>
    );
  }
  if (!data?.account || data.onList) return null;
  return (
    <div
      role="status"
      data-testid="device-list-banner"
      className="flex flex-wrap items-center gap-x-3 gap-y-2 rounded-xl border border-warn/30 bg-warn-soft px-4 py-2.5 text-sm text-fg"
    >
      <ShieldAlert className="h-4 w-4 shrink-0 text-warn" />
      <span className="min-w-0 flex-1">{t("layout.deviceList.notOn")}</span>
      <button
        type="button"
        className="btn-primary btn-xs"
        onClick={() => {
          openSettings("devices");
        }}
        data-testid="device-list-banner-join"
      >
        {t("layout.deviceList.join")}
      </button>
    </div>
  );
}
