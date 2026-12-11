import { useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { currentLocale } from "../i18n";
import { Hash, User, Users, UserPlus, LogOut, Pencil, Share2 } from "lucide-react";
import { useChannel, useChannelInfo } from "../hooks/useChannels";
import { useChannelDirectory } from "../hooks/useChannelDirectory";
import { groupMonogram } from "../lib/format";
import RuntimeBadge from "./RuntimeBadge";
import GroupSharePanel from "./GroupSharePanel";
import GroupRenameModal from "./modals/GroupRenameModal";
import { mayRename } from "../lib/channelPeople";
import { useAnsweringIn } from "../hooks/useAnswering";

/**
 * Channel header. Renders the channel's metadata snapshot (name,
 * creator, createdAt, member count) plus a collapsible member-list
 * toggle. PR-3 adds the "Invite" + "Leave" affordances as sibling
 * buttons next to the member toggle — they hoist their modals via
 * callbacks so the header stays presentational.
 *
 * The member count and creator come from `useChannel`, which
 * projects both from the runtime's `channel_peek` response
 * (first `Created` event + MemberJoined - MemberLeft).
 *
 * Action buttons are hidden when the user isn't a member — guest
 * viewers (read-only mirror, no local principal in the channel)
 * shouldn't see an "Invite" button that would fail server-side.
 */
export default function ChannelHeader({
  channelId,
  runtimeId,
  isMember,
  isCreator,
  onInviteClick,
  onLeaveClick,
  title,
  membersOpen,
  onToggleMembers,
  search,
}: {
  channelId: string;
  runtimeId?: string;
  isMember?: boolean;
  isCreator?: boolean;
  onInviteClick?: () => void;
  onLeaveClick?: () => void;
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
  const [showShare, setShowShare] = useState(false);
  const [renaming, setRenaming] = useState(false);
  // Runtime ADR-140: the pekos answering here, each with one word.
  const answering = useAnsweringIn(channelId);
  // ADR-082: a channel is a DM (two members, always wakes) or a group.
  const kind = info?.kind ?? (channelId.startsWith("dm_") ? "dm" : "group");

  if (!detail) {
    return (
      <div className="flex h-14 select-none items-center gap-2 border-b border-line px-4 text-sm text-fg-subtle">
        <Hash className="h-4 w-4" />
        <span className="truncate font-mono">{channelId}</span>
      </div>
    );
  }

  // Default: treat unknown membership as "show invite, show leave".
  // The owner page (`ChannelView`) passes `isMember` derived from
  // `useChannelMembers`, but the legacy callers (tests, standalone
  // header usage) get the optimistic default so the buttons don't
  // disappear under a stale `null` from a still-fetching query.
  const showInvite = isMember !== false && !!onInviteClick;
  const showLeave = isMember !== false && !!onLeaveClick;
  // P1.10 polish: explicit "View only" chip when the viewer isn't a
  // member. Tells the user why the composer is hidden + why the
  // invite/leave buttons are absent (rather than leaving them to
  // guess from a disabled-looking UI).
  const isGuest = isMember === false;
  // Runtime ADR-092 D5: a group is shared from its home.
  const share = kind === "group" && isMember !== false && info?.group?.homeHere ? info.group : null;
  // A renamed group goes by its new name (runtime ADR-150 D2); the name
  // it was made with is only where it started.
  const name = (kind === "group" && info?.name) || detail.name;
  const canRename = !title && isMember !== false && mayRename(info);

  return (
    <div className="select-none border-b border-line bg-surface">
      <div className="flex h-14 items-center justify-between gap-3 px-4">
        <div className="flex min-w-0 items-center gap-3">
          <span className="tile h-9 w-9 rounded-xl text-[13px] font-semibold">
            {title ? (
              <User className="h-4 w-4" />
            ) : (
              groupMonogram(name)
            )}
          </span>
          <div className="min-w-0">
            <div className="flex min-w-0 items-center gap-2">
              <h2 className="h-section truncate leading-tight">
                {title ?? name}
              </h2>
              {canRename && (
                <button
                  type="button"
                  onClick={() => setRenaming(true)}
                  className="btn-icon h-6 w-6 shrink-0"
                  aria-label={t("channel.header.rename")}
                  title={t("channel.header.rename")}
                  data-testid="channel-rename-button"
                >
                  <Pencil className="h-3.5 w-3.5" />
                </button>
              )}
              <span
                data-testid="channel-kind-badge"
                className="badge-neutral shrink-0"
                title={detail.channelId}
              >
                {kind === "dm" ? t("channel.header.dm") : t("channel.header.group")}
              </span>
              {isGuest && (
                <span
                  className="badge-warn shrink-0"
                  data-testid="channel-guest-chip"
                  title={t("channel.header.guestTitle")}
                >
                  {t("channel.header.viewOnly")}
                </span>
              )}
            </div>
            {/* A DM with a person (titled for them) starts on each side when
                it is opened or accepted, so who "created" this copy says nothing. */}
            {answering.length > 0 ? (
              <div
                data-testid="channel-answering"
                role="status"
                className="flex items-center gap-1.5 truncate text-xs leading-tight text-brand-text"
              >
                <span aria-hidden className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-brand" />
                <span className="truncate">
                  {answering
                    .map((a) => `${directory.resolve(a.actor).label} · ${t(`chat.status.${a.phase}`)}`)
                    .join(", ")}
                </span>
              </div>
            ) : !title && (
              <div className="truncate text-xs leading-tight text-fg-subtle">
                <Trans
                  i18nKey="channel.header.createdBy"
                  components={{
                    creator: <span title={detail.creator}>{directory.resolve(detail.creator).label}</span>,
                  }}
                  // A copy from another computer began when the group did.
                  values={{
                    date: new Date(directory.createdAt ?? detail.createdAt).toLocaleString(currentLocale()),
                  }}
                />
              </div>
            )}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {detail.runtimeId && detail.runtimeId !== "local" && (
            <RuntimeBadge runtimeId={detail.runtimeId} />
          )}
          {share && (
            <button
              type="button"
              onClick={() => setShowShare((v) => !v)}
              className={`btn-ghost btn-sm ${showShare ? "bg-surface-sunken text-fg" : ""}`}
              data-testid="channel-share-button"
            >
              <Share2 className="h-3.5 w-3.5" />
              <span>{t("channel.header.share")}</span>
            </button>
          )}
          {showInvite && (
            <button
              type="button"
              onClick={onInviteClick}
              className="btn-ghost btn-sm"
              data-testid="channel-invite-button"
            >
              <UserPlus className="h-3.5 w-3.5" />
              <span>{t("channel.header.invite")}</span>
            </button>
          )}
          {showLeave && (
            <button
              type="button"
              onClick={onLeaveClick}
              title={isCreator ? t("channel.header.leaveTitleCreator") : t("channel.header.leaveTitle")}
              className="btn-ghost btn-sm hover:bg-danger-soft hover:text-danger"
              data-testid="channel-leave-button"
            >
              <LogOut className="h-3.5 w-3.5" />
              <span>{t("channel.header.leave")}</span>
            </button>
          )}
          {onToggleMembers && (
            <>
              <span aria-hidden className="mx-1 h-5 w-px bg-line" />
              <button
                type="button"
                onClick={onToggleMembers}
                aria-pressed={!!membersOpen}
                aria-label={membersOpen ? t("channel.header.hideMembers") : t("channel.header.showMembers")}
                title={membersOpen ? t("channel.header.hideMembers") : t("channel.header.showMembers")}
                className={`btn-ghost btn-sm ${membersOpen ? "bg-surface-sunken text-fg" : ""}`}
                data-testid="channel-toggle-members"
              >
                <Users className="h-3.5 w-3.5" />
                {/* The roster, not the join events (the creator never "joins"). */}
                <span>{info?.people?.length || info?.members?.length || detail.memberCount}</span>
              </button>
            </>
          )}
          {search && <div className="ml-1">{search}</div>}
        </div>
      </div>
      {share && showShare && <GroupSharePanel channelId={channelId} group={share} />}
      <GroupRenameModal
        open={renaming}
        channelId={channelId}
        name={name}
        onClose={() => setRenaming(false)}
      />
    </div>
  );
}
