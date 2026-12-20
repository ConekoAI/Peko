import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { communityHosting, type HostingChange } from "../lib/api";

// Consent is local to the signed-in computer. Opening this panel only
// reads invitations. The person has to enable each peko explicitly.
export default function CommunityHosting({
  hub,
  community,
  person,
}: {
  hub: string;
  community: string;
  person: string;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const client = useQueryClient();
  const queryKey = ["community-hosting", hub, person, community];
  const list = useQuery({
    queryKey,
    queryFn: () => communityHosting(hub, community),
    enabled: open,
    retry: false,
    refetchInterval: open ? 30000 : false,
  });
  const update = useMutation({
    mutationFn: (change: HostingChange) => communityHosting(hub, community, change),
    onSuccess: async (result, change) => {
      await client.cancelQueries({ queryKey });
      if (change.enabled) client.setQueryData(queryKey, result);
      else {
        // Disabling works offline. Rediscover invitations separately.
        client.setQueryData<typeof result>(
          queryKey,
          (old) =>
            old && {
              ...old,
              pekos: old.pekos.map((p) => (p.peko_id === change.pekoId ? { ...p, enabled: false } : p)),
            },
        );
        await client.invalidateQueries({ queryKey });
      }
    },
  });
  return (
    <div>
      <button
        className="btn-ghost btn-sm w-full justify-start gap-2"
        aria-expanded={open}
        onClick={() => setOpen(!open)}
      >
        <Bot className="size-4" />
        {t("community.hosting")}
        <ChevronDown className={`ml-auto size-4 ${open ? "rotate-180" : ""}`} />
      </button>
      {open && (
        <div className="mt-2 max-h-60 space-y-2 overflow-y-auto px-2 pb-1 text-xs">
          {list.isPending && <p>{t("common.loading")}</p>}
          {list.data?.reachable && !list.data.pekos.length && (
            <p className="text-fg-muted">{t("community.noInvites")}</p>
          )}
          {!!list.data?.pekos.length && <p className="text-fg-muted">{t("community.hostingNotice")}</p>}
          {list.data?.pekos.map((p) => (
            <div key={p.peko_id} className="flex items-center gap-1">
              <span className="min-w-0 flex-1 truncate font-medium" title={p.name}>
                {p.name}
              </span>
              <button
                className={p.enabled ? "btn-secondary btn-sm" : "btn-primary btn-sm"}
                disabled={update.isPending || (!p.enabled && (!p.invited || list.isError))}
                aria-label={t(p.enabled ? "community.stopPeko" : "community.enablePeko", { name: p.name })}
                onClick={() => update.mutate({ pekoId: p.peko_id, enabled: !p.enabled })}
              >
                {t(p.enabled ? "community.stop" : "community.enable")}
              </button>
            </div>
          ))}
          {(list.isError || list.data?.reachable === false || update.isError) && (
            <div role="alert">
              <p>{t("community.hostingError")}</p>
              <button
                className="btn-secondary btn-sm mt-1"
                onClick={() => {
                  update.reset();
                  void list.refetch();
                }}
              >
                {t("common.retry")}
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}
