import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChevronRight, ExternalLink, Hash, Lock, Megaphone } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useCommunityAccount } from "../hooks/useCommunity";
import { hubCommunity, hubWebOrigin } from "../lib/api";
import { inviteCode, type CommunityDetail } from "../lib/communities";
import { groupMonogram } from "../lib/format";
import CommunityHosting from "../components/CommunityHosting";
import CommunityConversation from "../components/CommunityConversation";
import SignInOffer from "../components/SignInOffer";

const route = "/c/{-$community}/{-$channel}";

export default function Communities({
  slug,
  selected,
  invite,
}: {
  slug?: string;
  selected?: string;
  invite?: string;
}) {
  const { t } = useTranslation();
  const { hub, person, ready } = useCommunityAccount();
  const directory = useQuery({
    queryKey: ["community-directory", hub],
    queryFn: async () => (await hubCommunity(hub, { kind: "directory" })).communities,
    enabled: ready && !slug,
  });
  const detail = useQuery({
    queryKey: ["community", hub, slug, person],
    // ADR-159 D2a: read a public community anonymously; ask again as the
    // signed-in person only when it is invite-only, to see members' channels.
    queryFn: async () => {
      const open = await hubCommunity(hub, { kind: "detail", slug: slug! });
      return open.access === "invite_only" && person
        ? hubCommunity(hub, { kind: "detail", slug: slug!, signed: true })
        : open;
    },
    enabled: ready && !!slug,
    refetchInterval: 60_000,
  });
  const query = slug ? detail : directory;
  if (!ready || query.isPending) return <p className="p-6">{t("common.loading")}</p>;
  if (query.isError && !query.data) {
    return (
      <div className="space-y-3 p-6">
        <p role="alert">{query.error.message}</p>
        <button className="btn-secondary" onClick={() => void query.refetch()}>
          {t("common.retry")}
        </button>
      </div>
    );
  }
  if (slug && detail.data) {
    return (
      <Space
        key={JSON.stringify([hub, person, detail.data.id])}
        hub={hub}
        person={person}
        space={detail.data}
        selected={selected}
        invite={invite}
      />
    );
  }
  return (
    <div className="mx-auto max-w-3xl px-8 py-8">
      <h1 className="h-page">{t("community.title")}</h1>
      <p className="mb-6 mt-1 text-sm text-fg-muted">{t("community.intro")}</p>
      {!directory.data?.length && <p>{t("community.empty")}</p>}
      {directory.data?.map((space) => (
        <Link
          key={space.id}
          to={route}
          params={{ community: space.slug, channel: undefined }}
          className="mb-2 flex items-center gap-4 rounded-xl border border-line p-4 hover:bg-surface-raised"
        >
          <span className="grid size-11 shrink-0 place-items-center rounded-xl bg-brand-soft font-semibold text-brand-text">
            {groupMonogram(space.name)}
          </span>
          <span className="min-w-0 flex-1 truncate font-semibold">{space.name}</span>
          <ChevronRight className="size-4 text-fg-muted" />
        </Link>
      ))}
    </div>
  );
}

function Space({
  hub,
  person,
  space,
  selected,
  invite,
}: {
  hub: string;
  person: string | null;
  space: CommunityDetail;
  selected?: string;
  invite?: string;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const community = space.id;
  const standing = useQuery({
    queryKey: ["community-role", hub, person, community],
    queryFn: async () => (await hubCommunity(hub, { kind: "membership", community })).role,
    enabled: !!person,
    retry: false,
    refetchInterval: 30_000,
  });
  const inviteOnly = space.access === "invite_only";
  const [pasted, setPasted] = useState("");
  const code = invite ?? inviteCode(pasted) ?? undefined;
  const refresh = () =>
    Promise.all([
      standing.refetch(),
      qc.invalidateQueries({ queryKey: ["joined-communities", hub, person] }),
      // An invite-only community's channels appear once you are a member.
      inviteOnly && qc.invalidateQueries({ queryKey: ["community", hub, space.slug] }),
    ]);
  const membership = useMutation({
    mutationFn: (kind: "join" | "leave") =>
      kind === "join"
        ? hubCommunity(hub, { kind, community, ...(inviteOnly && code ? { invite: code } : {}) })
        : hubCommunity(hub, { kind, community }),
    onSettled: refresh,
  });
  const role = standing.data;
  const readKey = ["community-reads", hub, person, community];
  const reads = useQuery({
    queryKey: readKey,
    queryFn: () => hubCommunity(hub, { kind: "reads", community }),
    enabled: role === "owner" || role === "member" || role === "admin" || role === "moderator" || role === "timedOut",
    refetchInterval: 30_000,
  });
  const mark = useMutation({
    mutationFn: ({ channel, sequence }: { channel: string; sequence: number }) =>
      hubCommunity(hub, { kind: "markRead", community, channel, sequence }),
    onSuccess: (_, { channel, sequence }) =>
      qc.setQueryData(
        readKey,
        (old: typeof reads.data) =>
          old && {
            channels: old.channels.map((r) =>
              r.channelId === channel ? { ...r, sequence: Math.max(r.sequence, sequence) } : r,
            ),
          },
      ),
  });
  const key = JSON.stringify(["community-channel", hub, person, community]);
  const [lastId, setLastId] = useState(() => localStorage.getItem(key));
  const channel = selected
    ? space.channels.find((c) => c.slug === selected)
    : (space.channels.find((c) => c.id === lastId) ?? space.channels[0]);
  useEffect(() => {
    if (channel) {
      setLastId(channel.id);
      localStorage.setItem(key, channel.id);
    }
  }, [key, channel?.id]);
  const web =
    hubWebOrigin(hub) +
    "/c/" +
    encodeURIComponent(space.slug) +
    (channel ? "/" + encodeURIComponent(channel.slug) : "");

  return (
    <div className="flex h-full">
      <aside className="flex w-64 shrink-0 flex-col border-r border-line bg-surface-raised pb-[68px]">
        <div className="border-b border-line px-4 py-4">
          <h1 className="truncate font-semibold" title={space.name}>
            {space.name}
          </h1>
          {inviteOnly && (
            <p className="mt-1 flex items-center gap-1 text-xs text-fg-muted">
              <Lock className="size-3" /> {t("community.inviteOnly")}
            </p>
          )}
          <button
            className="mt-1 flex items-center gap-1 text-xs text-fg-muted hover:text-brand-text"
            onClick={() => void openUrl(web)}
          >
            {t("community.web")} <ExternalLink className="size-3" />
          </button>
        </div>
        <nav className="min-h-0 flex-1 space-y-1 overflow-auto p-3" aria-label={t("community.channels")}>
          <h2 className="px-2 pb-1 text-xs font-medium text-fg-muted">{t("community.channels")}</h2>
          {space.channels.map((c) => {
            const Icon = c.announcementOnly ? Megaphone : Hash;
            const active = channel?.id === c.id;
            const unread =
              reads.isEnabled &&
              reads.data?.channels.some((r) => r.channelId === c.id && r.latest > r.sequence);
            return (
              <Link
                key={c.id}
                to={route}
                params={{ community: space.slug, channel: c.slug }}
                aria-current={active ? "page" : undefined}
                className={`flex items-center gap-2 rounded-lg px-2.5 py-2 text-sm ${
                  active
                    ? "bg-brand-soft font-semibold text-brand-text"
                    : "text-fg-soft hover:bg-surface-card"
                }`}
              >
                <Icon className="size-4 shrink-0" />
                <span className="truncate">{c.name}</span>
                {unread && <span className="ml-auto size-2 shrink-0 rounded-full bg-brand" data-unread />}
              </Link>
            );
          })}
        </nav>
        <div className="space-y-2 p-3">
          {person && (
            <CommunityHosting key={key} person={person} hub={hub} community={community} invite={code} />
          )}
          {!person ? (
            <SignInOffer why={t("community.signIn")} />
          ) : standing.isError ? (
            <button className="btn-secondary" onClick={() => void refresh()}>
              {t("common.retry")}
            </button>
          ) : role === "visitor" && inviteOnly && !invite ? (
            <form
              className="space-y-2"
              onSubmit={(e) => {
                e.preventDefault();
                if (code) membership.mutate("join");
              }}
            >
              <input
                className="input input-sm w-full"
                aria-label={t("community.inviteLink")}
                placeholder={t("community.inviteLink")}
                value={pasted}
                onChange={(e) => setPasted(e.target.value)}
              />
              <button className="btn-primary w-full" disabled={membership.isPending || !code}>
                {t("common.join")}
              </button>
            </form>
          ) : role === "visitor" ? (
            <button
              className="btn-primary w-full"
              disabled={membership.isPending}
              onClick={() => membership.mutate("join")}
            >
              {t("common.join")}
            </button>
          ) : role === "member" || role === "admin" || role === "moderator" || role === "timedOut" ? (
            <button
              className="btn-ghost btn-sm"
              disabled={membership.isPending}
              onClick={() => membership.mutate("leave")}
            >
              {t("community.leave")}
            </button>
          ) : null}
          {membership.error && (
            <p role="alert" className="note-danger">
              {membership.error.message}
            </p>
          )}
        </div>
      </aside>
      {channel ? (
        <CommunityConversation
          key={channel.id}
          hub={hub}
          community={community}
          channel={channel}
          role={role}
          refresh={refresh}
          signed={inviteOnly}
          read={
            reads.isEnabled
              ? reads.data?.channels.find((r) => r.channelId === channel.id)?.sequence
              : undefined
          }
          mark={mark.mutate}
        />
      ) : (
        <p className="p-6">
          {inviteOnly && !space.channels.length ? t("community.membersOnly") : t("community.unavailable")}
        </p>
      )}
    </div>
  );
}
