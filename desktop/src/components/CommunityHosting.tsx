import { useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Bot, ChevronDown } from "lucide-react";
import { useTranslation } from "react-i18next";
import { communityHosting, type HostingChange } from "../lib/api";

// ADR-159 D2a: a peko joins a community when its owner brings it, from the
// computer that hosts it. Bringing asks PekoHub first; removing holds here at
// once, even offline, and PekoHub is told when it can be reached.
export default function CommunityHosting({
  hub,
  community,
  person,
  invite,
}: {
  hub: string;
  community: string;
  person: string;
  /** The code of the invite link this community was opened with, if any. */
  invite?: string;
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
    onSuccess: async (result) => {
      await client.cancelQueries({ queryKey });
      client.setQueryData(queryKey, result);
    },
  });
  const takesPekos = list.data?.pekos_allowed !== false;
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
          {list.data && !list.data.pekos.length && <p className="text-fg-muted">{t("community.noPekos")}</p>}
          {list.data && !takesPekos && <p className="text-fg-muted">{t("community.noPekosHere")}</p>}
          {!!list.data?.pekos.length && takesPekos && <p className="text-fg-muted">{t("community.hostingNotice")}</p>}
          {list.data?.pekos.map((p) => (
            <div key={p.peko_id} className="flex items-center gap-1">
              <span className="min-w-0 flex-1 truncate font-medium" title={p.name}>
                {p.name}
                {p.enabled && <span className="ml-1.5 font-normal text-fg-subtle">{t("community.here")}</span>}
              </span>
              <button
                className={p.enabled ? "btn-ghost btn-xs" : "btn-secondary btn-xs"}
                disabled={update.isPending || (!p.enabled && (!takesPekos || !list.data?.reachable))}
                aria-label={t(p.enabled ? "community.removePeko" : "community.bringPeko", { name: p.name })}
                onClick={() =>
                  update.mutate({
                    pekoId: p.peko_id,
                    enabled: !p.enabled,
                    ...(!p.enabled && invite ? { invite } : {}),
                  })
                }
              >
                {t(p.enabled ? "community.remove" : "community.bring")}
              </button>
            </div>
          ))}
          {update.error && (
            <p role="alert" className="note-danger">
              {update.error instanceof Error ? update.error.message : String(update.error)}
            </p>
          )}
          {(list.isError || list.data?.reachable === false) && (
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
