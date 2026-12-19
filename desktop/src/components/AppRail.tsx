import { useNavigate, useLocation } from "@tanstack/react-router";
import { openSettings } from "../lib/settingsModal";
import { useTranslation } from "react-i18next";
import { MessagesSquare, Settings, Compass } from "lucide-react";
import HubNotificationBell from "./HubNotificationBell";
import { RailItem } from "./rail/RailItem";
import { useGroupUnread, useUnreadCounts } from "../lib/unread";
import { useAccountDevices } from "../hooks/useAccountDevices";

/** Standalone groups share Chats. The remaining rail space is for communities. */
export default function AppRail({ chatsActive, foot }: { chatsActive: boolean; foot: boolean }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const unread = [...Object.values(useUnreadCounts()), ...Object.values(useGroupUnread())].reduce(
    (sum, n) => sum + n,
    0,
  );

  // Runtime ADR-111 D6: what waits about your account shows on Settings.
  const waiting = useAccountDevices().data?.security.length ?? 0;

  return (
    <aside className="flex h-full w-[72px] shrink-0 flex-col items-center bg-surface-rail pb-[68px] pt-3">
      <RailItem
        label={t("layout.rail.chats")}
        active={chatsActive}
        ariaCurrent={chatsActive}
        unread={unread > 0}
        badge={unread}
        onClick={() => navigate({ to: "/chat" })}
        testId="app-rail-chats"
      >
        <MessagesSquare className="h-5 w-5" />
      </RailItem>

      <div className="mt-2 w-full">
        <RailItem
          label={t("discover.title")}
          active={location.pathname === "/discover"}
          ariaCurrent={location.pathname === "/discover"}
          onClick={() => navigate({ to: "/discover" })}
        >
          <Compass className="size-5" />
        </RailItem>
      </div>
      <div className="flex-1" />

      {foot && (
        <div className="mt-2 flex w-full flex-col items-center gap-2 pt-2">
          <HubNotificationBell />
          <RailItem
            label={t("layout.rail.settings")}
            unread={waiting > 0}
            badge={waiting}
            onClick={() => openSettings(waiting > 0 ? "devices" : "account")}
            testId="app-rail-settings"
          >
            <Settings className="h-5 w-5" />
          </RailItem>
        </div>
      )}
    </aside>
  );
}
