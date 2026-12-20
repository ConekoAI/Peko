import { useEffect, useState } from "react";
import { AlertTriangle, LogOut, Share2, SlidersHorizontal, UserPlus } from "lucide-react";
import { useTranslation } from "react-i18next";

import GroupSharePanel from "../GroupSharePanel";
import SettingsShell, { type ShellGroup } from "../SettingsShell";
import { useChannel, useChannelInfo, useRenameGroup } from "../../hooks/useChannels";
import { mayRename } from "../../lib/channelPeople";
import { groupMonogram } from "../../lib/format";

/** The longest name the engine takes for a group. */
const NAME_MAX = 128;

type GroupTab = "overview" | "sharing" | "danger";

/**
 * A group's settings, in the window Settings uses: its name, how people
 * join it, and leaving it. Everything that changes the group is here, not
 * in its header.
 */
export default function GroupSettingsModal({
  open,
  channelId,
  runtimeId,
  onClose,
  onInvite,
  onLeave,
}: {
  open: boolean;
  channelId: string;
  runtimeId?: string;
  onClose: () => void;
  /** Open Invite, over this window. */
  onInvite?: () => void;
  /** Ask to leave the group. */
  onLeave?: () => void;
}) {
  const { t } = useTranslation();
  const { data: detail } = useChannel(channelId, runtimeId);
  const { data: info } = useChannelInfo(channelId);
  const rename = useRenameGroup(channelId);
  const current = info?.name || detail?.name || "";
  const [tab, setTab] = useState<GroupTab>("overview");
  const [name, setName] = useState(current);

  // Start from the group as it is each time it opens.
  useEffect(() => {
    if (!open) return;
    setTab("overview");
    setName(current);
    rename.reset();
    // Only on open: `rename` changes with every mutation status.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);
  // The name arrives, or someone else renames the group.
  useEffect(() => {
    setName(current);
  }, [current]);

  if (!open) return null;

  const canRename = mayRename(info);
  const trimmed = name.trim();
  const valid = trimmed.length > 0 && trimmed.length <= NAME_MAX;
  const canSave = canRename && valid && trimmed !== current && !rename.isPending;
  // Registering and invite links are made at the group's home.
  const share = info?.group?.homeHere ? info.group : null;

  const groups: ShellGroup<GroupTab>[] = [
    {
      items: [
        { id: "overview", label: t("channel.settings.overview"), icon: SlidersHorizontal },
        ...(share ? [{ id: "sharing" as const, label: t("channel.header.share"), icon: Share2 }] : []),
      ],
    },
    ...(onLeave
      ? [{ items: [{ id: "danger" as const, label: t("peko.profile.dangerZone"), icon: AlertTriangle, danger: true }] }]
      : []),
  ];

  return (
    <SettingsShell
      label={t("channel.settings.title")}
      testId="group-settings"
      head={
        <div className="flex min-w-0 items-center gap-2.5 px-1">
          <span className="tile h-8 w-8 shrink-0 rounded-lg text-xs font-semibold">
            {groupMonogram(current || channelId)}
          </span>
          <div className="min-w-0">
            <h2 className="truncate text-sm font-semibold leading-tight text-fg">{current || channelId}</h2>
            <p className="truncate text-xs leading-tight text-fg-muted">{t("channel.header.group")}</p>
          </div>
        </div>
      }
      groups={groups}
      active={tab}
      onSelect={setTab}
      onClose={onClose}
      footer={
        tab === "overview" && canRename ? (
          <>
            <button
              type="button"
              onClick={() => {
                setName(current);
                rename.reset();
              }}
              disabled={trimmed === current || rename.isPending}
              className="btn-secondary"
            >
              {t("peko.sharing.discard")}
            </button>
            <button
              type="button"
              onClick={() => rename.mutate({ name: trimmed })}
              disabled={!canSave}
              className="btn-primary"
              data-testid="group-rename-save"
            >
              {t("common.save")}
            </button>
          </>
        ) : undefined
      }
    >
      <div className="space-y-4 text-sm">
        {tab === "overview" && (
          <>
            <div>
              <label htmlFor="group-settings-name" className="field-label mb-1.5 block">
                {t("channel.create.name")}
              </label>
              <input
                id="group-settings-name"
                value={name}
                onChange={(e) => setName(e.target.value)}
                maxLength={NAME_MAX}
                disabled={!canRename}
                className="input"
                data-testid="group-rename-name"
              />
              {canRename && <p className="field-hint mt-1">{t("channel.rename.intro")}</p>}
              {canRename && !valid && (
                <p className="mt-1 text-xs text-danger">{t("channel.rename.nameInvalid")}</p>
              )}
            </div>
            {rename.error && (
              <div role="alert" className="note-danger px-3 py-2 text-xs">
                {rename.error.message}
              </div>
            )}
          </>
        )}

        {tab === "sharing" && (
          <>
            {share && onInvite && (
              <div className="flex items-center justify-between gap-3 rounded-xl border border-line bg-surface-raised p-3.5">
                <p className="text-sm text-fg-soft">{t("channel.invite.intro")}</p>
                <button
                  type="button"
                  onClick={onInvite}
                  className="btn-secondary btn-sm shrink-0"
                  data-testid="channel-invite-button"
                >
                  <UserPlus className="h-3.5 w-3.5" />
                  {t("channel.header.invite")}
                </button>
              </div>
            )}
            {share && (
              <div className="overflow-hidden rounded-xl border border-line [&>div]:border-t-0">
                <GroupSharePanel channelId={channelId} group={share} />
              </div>
            )}
          </>
        )}

        {tab === "danger" && onLeave && (
          <section className="flex items-center justify-between gap-3 rounded-lg border border-danger/30 p-3">
            <p className="text-xs text-fg-muted">{t("channel.leave.body")}</p>
            <button
              type="button"
              onClick={onLeave}
              className="btn-danger btn-sm shrink-0 border border-danger/30"
              data-testid="channel-leave-button"
            >
              <LogOut className="h-3.5 w-3.5" />
              {t("channel.header.leaveTitle")}
            </button>
          </section>
        )}
      </div>
    </SettingsShell>
  );
}
