import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { Check, Copy, Link2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { currentLocale } from "../i18n";
import { groupLink, groupRegister } from "../lib/api";
import type { ChannelInfo } from "../lib/api";

/**
 * Share a group with people on other computers (runtime ADR-092 D5).
 */
export default function GroupSharePanel({
  channelId,
  group,
}: {
  channelId: string;
  group: NonNullable<ChannelInfo["group"]>;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const register = useMutation({
    mutationFn: () => groupRegister(channelId, "invite_only"),
    onSuccess: () => void qc.invalidateQueries({ queryKey: ["channel-info", channelId] }),
  });
  const link = useMutation({
    mutationFn: (revoke: boolean) => groupLink(channelId, { revoke }),
  });
  const error = register.error ?? link.error;
  const registered = !!group.hubId;

  return (
    <div className="space-y-3 border-t border-line bg-surface-raised/60 px-4 py-3 text-sm" data-testid="group-share">
      <p className="text-fg-soft">{t(registered ? "channel.share.inviteOnly" : "channel.share.intro")}</p>
      <div className="flex flex-wrap items-center gap-2">
        {!registered && <button
          type="button"
          disabled={register.isPending}
          onClick={() => register.mutate()}
          className="btn-primary btn-sm"
          data-testid="group-share-register"
        >
          {register.isPending ? t("channel.share.registering") : t("channel.share.register")}
        </button>}
        {registered && (
          <>
            <button
              type="button"
              disabled={link.isPending}
              onClick={() => link.mutate(false)}
              className="btn-ghost btn-xs"
              data-testid="group-share-link"
            >
              <Link2 className="h-3.5 w-3.5" />
              {t("channel.share.makeLink")}
            </button>
            <button
              type="button"
              disabled={link.isPending}
              onClick={() => link.mutate(true)}
              className="btn-ghost btn-xs"
              data-testid="group-share-revoke"
            >
              {t("channel.share.stopLinks")}
            </button>
          </>
        )}
      </div>
      {link.data?.link && (
        <div className="flex items-center gap-1 rounded-lg border border-line bg-surface py-1 pl-3 pr-1">
          <code className="min-w-0 flex-1 select-text truncate font-mono text-xs text-fg" data-testid="group-share-link-value">
            {link.data.link}
          </code>
          <CopyButton value={link.data.link} label={t("channel.share.copyLink")} />
        </div>
      )}
      {link.data?.link && link.data.expires && (
        <div className="text-xs text-fg-subtle">
          {t("channel.share.worksUntil", {
            date: new Date(link.data.expires).toLocaleString(currentLocale()),
          })}
        </div>
      )}
      {link.data?.revoked != null && (
        <div className="text-xs text-fg-subtle" data-testid="group-share-revoked">
          {link.data.revoked === 0
            ? t("channel.share.noneWorking")
            : t("channel.share.stopped", { count: link.data.revoked })}
        </div>
      )}
      {error && (
        <div className="text-xs text-danger">
          {String(error instanceof Error ? error.message : error)}
        </div>
      )}
    </div>
  );
}

function CopyButton({ value, label }: { value: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <button
      type="button"
      title={label}
      aria-label={label}
      onClick={() => {
        void navigator.clipboard?.writeText(value).then(() => {
          setCopied(true);
          setTimeout(() => setCopied(false), 1500);
        });
      }}
      className="btn-icon"
    >
      {copied ? <Check className="h-3.5 w-3.5" /> : <Copy className="h-3.5 w-3.5" />}
    </button>
  );
}
