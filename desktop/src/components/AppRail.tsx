import { useNavigate, useLocation } from "@tanstack/react-router";
import { openSettings } from "../lib/settingsModal";
import { useTranslation } from "react-i18next";
import { MessagesSquare, Settings, Compass, UsersRound } from "lucide-react";
import { useJoinedCommunities } from "../hooks/useCommunity";
import { groupMonogram } from "../lib/format";
import HubNotificationBell from "./HubNotificationBell";
import { RailItem } from "./rail/RailItem";
import { useGroupUnread, useUnreadCounts } from "../lib/unread";
import { useAccountDevices } from "../hooks/useAccountDevices";

/** Standalone groups share Chats. Joined communities each have their own tile. */
export default function AppRail({ chatsActive, foot }: { chatsActive: boolean; foot: boolean }) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const location = useLocation();
  const joined = useJoinedCommunities();
  const [, section, slug] = location.pathname.split("/");
  const browsing = section === "c" && !slug;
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
      <div className="mt-3 flex min-h-0 w-full flex-1 flex-col items-center gap-2 overflow-y-auto pb-2">
        <div className="mb-1 h-px w-8 shrink-0 bg-line-strong" />
        {joined.data?.map((space) => {
          const active = section === "c" && slug === space.slug;
          return (
            <RailItem
              key={space.id}
              label={space.name}
              active={active}
              ariaCurrent={active}
              onClick={() =>
                navigate({
                  to: "/c/{-$community}/{-$channel}",
                  params: { community: space.slug, channel: undefined },
                })
              }
            >
              {space.picture ? (
                <img src={space.picture} alt="" className="size-full rounded-[inherit] object-cover" />
              ) : (
                groupMonogram(space.name)
              )}
            </RailItem>
          );
        })}
        <RailItem
          label={t("community.title")}
          active={browsing}
          ariaCurrent={browsing}
          onClick={() =>
            navigate({
              to: "/c/{-$community}/{-$channel}",
              params: { community: undefined, channel: undefined },
            })
          }
        >
          <UsersRound className="size-5" />
        </RailItem>
      </div>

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
