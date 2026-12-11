import type { ReactNode } from "react";
import { SlidersHorizontal, X } from "lucide-react";
import { Trans, useTranslation } from "react-i18next";

import { useChannel, useChannelInfo } from "../../hooks/useChannels";
import { useChannelDirectory } from "../../hooks/useChannelDirectory";
import { currentLocale } from "../../i18n";
import { groupMonogram } from "../../lib/format";

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-6 text-sm">
      <span className="shrink-0 text-fg-muted">{label}</span>
      <span className="min-w-0 break-words text-right font-medium text-fg">{children}</span>
    </div>
  );
}

/**
 * A group's profile card, as a person and a peko have one: its monogram
 * and name, how many are in it, who made it and when. A member goes on
 * from here to its settings.
 */
export default function GroupProfileModal({
  open,
  channelId,
  runtimeId,
  isMember,
  onClose,
  onSettings,
}: {
  open: boolean;
  channelId: string;
  runtimeId?: string;
  isMember?: boolean;
  onClose: () => void;
  /** Open the group's settings; no button without this. */
  onSettings?: () => void;
}) {
  const { t } = useTranslation();
  const { data: detail } = useChannel(channelId, runtimeId);
  const { data: info } = useChannelInfo(channelId);
  const directory = useChannelDirectory(channelId);
  if (!open) return null;
  const name = info?.name || detail?.name || channelId;
  const members = info?.people?.length || info?.members?.length || detail?.memberCount;
  return (
    <div className="modal-backdrop" onClick={onClose} data-testid="group-profile-modal">
      <div
        role="dialog"
        aria-label={t("hub.profile.of", { name })}
        className="modal-panel w-full max-w-sm"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex justify-end p-2 pb-0">
          <button onClick={onClose} className="btn-icon" aria-label={t("common.close")} title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        </div>
        <div className="flex items-center gap-3 px-5" data-testid="group-profile-card">
          <span className="tile h-12 w-12 rounded-xl text-base font-semibold">{groupMonogram(name)}</span>
          <div className="min-w-0 flex-1">
            <p className="truncate text-sm font-semibold text-fg">{name}</p>
            <p className="flex items-center gap-1.5 text-xs text-fg-muted">
              {t("channel.header.group")}
              {isMember === false && (
                <span className="badge-warn" title={t("channel.header.guestTitle")}>
                  {t("channel.header.viewOnly")}
                </span>
              )}
            </p>
          </div>
        </div>
        <div className="mx-5 mt-4 space-y-2.5 border-t border-line pt-4">
          {members ? <Fact label={t("channel.card.members")}>{members}</Fact> : null}
          {detail && (
            <p className="text-xs text-fg-muted">
              <Trans
                i18nKey="channel.header.createdBy"
                components={{
                  creator: <span className="text-fg-soft">{directory.resolve(detail.creator).label}</span>,
                }}
                values={{
                  date: new Date(directory.createdAt ?? detail.createdAt).toLocaleString(currentLocale()),
                }}
              />
            </p>
          )}
        </div>
        <div className="flex justify-end px-5 pb-5 pt-4">
          {onSettings && (
            <button type="button" onClick={onSettings} className="btn-secondary btn-sm" data-testid="open-group-settings">
              <SlidersHorizontal className="h-3.5 w-3.5" />
              {t("channel.settings.title")}
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
