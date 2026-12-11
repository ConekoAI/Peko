import { Settings } from "lucide-react";
import { useTranslation } from "react-i18next";

import HubNotificationBell from "./HubNotificationBell";
import ProfileMenu from "./ProfileMenu";
import { useAccountDevices } from "../hooks/useAccountDevices";
import { openSettings } from "../lib/settingsModal";

/**
 * You, at the foot of the left panel: your face, name and handle (the
 * account menu), then notifications and Settings. It floats over the rail
 * and the chat list and spans both; where there is no chat list beside
 * the rail it is only your face, and the rail carries the rest.
 */
export default function ProfileBar({ wide }: { wide: boolean }) {
  const { t } = useTranslation();
  // Runtime ADR-111 D6: what waits about your account shows on Settings.
  const waiting = useAccountDevices().data?.security.length ?? 0;
  return (
    <div
      data-testid="profile-bar"
      className={[
        "absolute bottom-2 left-2 z-30 flex h-[52px] select-none items-center gap-0.5 rounded-xl border border-line bg-surface-card p-1.5 shadow-pop",
        wide ? "w-[312px]" : "w-14 justify-center",
      ].join(" ")}
    >
      <ProfileMenu variant={wide ? "bar" : "face"} />
      {wide && (
        <>
          <HubNotificationBell variant="bar" />
          <button
            type="button"
            onClick={() => openSettings(waiting > 0 ? "devices" : "account")}
            className="btn-icon relative"
            aria-label={t("layout.rail.settings")}
            title={t("layout.rail.settings")}
            data-testid="open-settings"
          >
            <Settings className="h-4 w-4" />
            {waiting > 0 && (
              <span className="count-badge absolute -bottom-1 -right-1 ring-2 ring-surface-card">
                {waiting > 9 ? "9+" : waiting}
              </span>
            )}
          </button>
        </>
      )}
    </div>
  );
}
