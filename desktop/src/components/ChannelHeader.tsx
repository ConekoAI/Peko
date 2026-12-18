import { useTranslation } from "react-i18next";
import { Hash, User, Users } from "lucide-react";
import { useChannel, useChannelInfo } from "../hooks/useChannels";
import { useChannelDirectory } from "../hooks/useChannelDirectory";
import { groupMonogram } from "../lib/format";
import RuntimeBadge from "./RuntimeBadge";
import { useAnsweringIn } from "../hooks/useAnswering";
import type { SitInMark } from "../lib/api";
import SitInLine from "./chat/SitInLine";

/**
 * A group's header: its monogram and name, and under the name who is
 * answering right now. Clicking them opens the group's profile card. At
 * its end are the member list's button and the conversation's search.
 * Nothing about the group is changed here: renaming, sharing, inviting
 * and leaving are in the group's settings.
 *
 * When one of your pekos sits in here (runtime ADR-155), the line under
 * the name says so, and choosing that opens its dialog. It is a button
 * of its own over the header's: the card's button lies under the whole
 * identity, and what is drawn on it lets clicks through.
 */
export default function ChannelHeader({
  channelId,
  runtimeId,
  isMember,
  onOpenProfile,
  title,
  membersOpen,
  onToggleMembers,
  search,
  sitIn,
  onSitIn,
}: {
  /** The peko of yours sitting in here, if one does. */
  sitIn?: SitInMark | null;
  /** Open the dialog that changes or stops it. */
  onSitIn?: () => void;
  channelId: string;
  runtimeId?: string;
  isMember?: boolean;
  /** Open the group's profile card. */
  onOpenProfile?: () => void;
  /** Shown instead of the channel's stored name (a person DM's person). */
  title?: string;
  /** The member list beside the conversation is showing. */
  membersOpen?: boolean;
  /** Show or hide it; no button without this. */
  onToggleMembers?: () => void;
  /** The field that searches this conversation's messages. */
  search?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const { data: detail } = useChannel(channelId, runtimeId);
  const { data: info } = useChannelInfo(channelId);
  const directory = useChannelDirectory(channelId);
  const answering = useAnsweringIn(channelId);
  const kind = info?.kind ?? (channelId.startsWith("dm_") ? "dm" : "group");

  if (!detail) {
    return (
      <div className="flex h-14 select-none items-center gap-2 border-b border-line px-4 text-sm text-fg-subtle">
        <Hash className="h-4 w-4" />
        <span className="truncate font-mono">{channelId}</span>
      </div>
    );
  }

  const isGuest = isMember === false;
  const name = (kind === "group" && info?.name) || detail.name;
  const shown = title ?? name;

  return (
    <div className="flex h-16 shrink-0 select-none items-center justify-between gap-3 border-b border-line bg-surface px-5">
      <div className="relative -mx-1.5 flex min-w-0 items-center gap-3 rounded-lg px-1.5 py-1 text-left">
        <button
          type="button"
          onClick={onOpenProfile}
          disabled={!onOpenProfile}
          aria-label={t("hub.profile.of", { name: shown })}
          title={t("hub.profile.of", { name: shown })}
          data-testid="channel-header-identity"
          className="absolute inset-0 rounded-lg transition-colors enabled:hover:bg-surface-sunken"
        />
        <span className="tile pointer-events-none relative h-11 w-11 rounded-xl text-[13px] font-semibold">
          {title ? <User className="h-4 w-4" /> : groupMonogram(name)}
        </span>
        <div className="pointer-events-none relative min-w-0">
          <div className="flex min-w-0 items-center gap-2">
            <h2 className="h-section truncate leading-tight">{shown}</h2>
            {isGuest && (
              <span
                className="badge-warn pointer-events-auto shrink-0"
                data-testid="channel-guest-chip"
                title={t("channel.header.guestTitle")}
              >
                {t("channel.header.viewOnly")}
              </span>
            )}
          </div>
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs leading-tight text-fg-muted">
            {answering.length > 0 ? (
              <div
                data-testid="channel-answering"
                role="status"
                className="flex min-w-0 items-center gap-1.5 text-brand-text"
              >
                <span aria-hidden className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-brand" />
                <span className="truncate">
                  {answering
                    .map((a) => `${directory.resolve(a.actor).label} · ${t(`chat.status.${a.phase}`)}`)
                    .join(", ")}
                </span>
              </div>
            ) : (
              <p className={sitIn ? "shrink-0" : "truncate"} data-testid="channel-kind-badge">
                {kind === "dm" ? t("channel.header.dm") : t("channel.header.group")}
              </p>
            )}
            {sitIn && <SitInLine mark={sitIn} onOpen={onSitIn} />}
          </div>
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-1">
        {detail.runtimeId && detail.runtimeId !== "local" && <RuntimeBadge runtimeId={detail.runtimeId} />}
        {onToggleMembers && (
          <button
            type="button"
            onClick={onToggleMembers}
            aria-pressed={!!membersOpen}
            aria-label={membersOpen ? t("channel.header.hideMembers") : t("channel.header.showMembers")}
            title={membersOpen ? t("channel.header.hideMembers") : t("channel.header.showMembers")}
            className={`btn-ghost btn-sm ${membersOpen ? "bg-brand-soft text-brand-text" : ""}`}
            data-testid="channel-toggle-members"
          >
            <Users className="h-3.5 w-3.5" />
            {/* The roster, not the join events (the creator never "joins"). */}
            <span>{info?.people?.length || info?.members?.length || detail.memberCount}</span>
          </button>
        )}
        {search && <div className="ml-1">{search}</div>}
      </div>
    </div>
  );
}
