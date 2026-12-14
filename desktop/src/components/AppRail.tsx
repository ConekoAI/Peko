import { useNavigate, useLocation } from "@tanstack/react-router";
import { openSettings } from "../lib/settingsModal";
import { useTranslation } from "react-i18next";
import { MessagesSquare, Settings, Compass } from "lucide-react";
import HubNotificationBell from "./HubNotificationBell";
import GroupRail from "./rail/GroupRail";
import { RailDivider, RailItem } from "./rail/RailItem";
import { useUnreadCounts } from "../lib/unread";
import { useAccountDevices } from "../hooks/useAccountDevices";

/**
 * The far-left rail: Chats on top, then every group you are in as its own
 * tile. The profile bar floats over its foot (`ProfileBar`); where no chat
 * list stands beside the rail the bar is only your face, so notifications
 * and Settings sit here instead (`foot`).
 */
export default function AppRail({
  onCreateGroup,
  foot = false,
}: { onCreateGroup?: () => void; foot?: boolean } = {}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const unread = Object.values(useUnreadCounts()).reduce((sum, n) => sum + n, 0);

  const isHome =
    location.pathname === "/" ||
    location.pathname === "/chat" ||
    location.pathname.startsWith("/chat/") ||
    // Runtime ADR-095 D6: DMs with people sit with the chats.
    location.pathname.startsWith("/people/");

  // Runtime ADR-111 D6: what waits about your account shows on Settings.
  const waiting = useAccountDevices().data?.security.length ?? 0;

  return (
    <aside className="flex h-full w-[72px] shrink-0 flex-col items-center bg-surface-rail pb-[68px] pt-3">
      <RailItem
        label={t("layout.rail.chats")}
        active={isHome}
        ariaCurrent={isHome}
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
      <RailDivider />

      <nav
        aria-label={t("layout.rail.groups")}
        className="flex min-h-0 w-full flex-1 flex-col items-center gap-2 overflow-y-auto py-1 [scrollbar-width:none] [&::-webkit-scrollbar]:hidden"
        data-testid="app-rail-groups"
      >
        <GroupRail onCreateClick={onCreateGroup} />
      </nav>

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
