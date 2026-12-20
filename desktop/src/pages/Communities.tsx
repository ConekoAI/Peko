import { safetyRefresh, useCommunityLive } from "../hooks/useCommunityLive";
import { useEffect, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Link } from "@tanstack/react-router";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ChevronRight, ExternalLink, Globe, Hash, Lock, Megaphone, Pencil, Users } from "lucide-react";
import { useTranslation } from "react-i18next";
import { useCommunityAccount } from "../hooks/useCommunity";
import { hubCommunity, hubWebOrigin } from "../lib/api";
import { inviteCode, type CommunityDetail } from "../lib/communities";
import CommunityHosting from "../components/CommunityHosting";
import { CommunityPicture, CommunityProfileModal } from "../components/CommunityProfile";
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
  const live = useCommunityLive(hub, person);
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
    refetchInterval: live ? safetyRefresh : 60_000,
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
      {!directory.data?.length && (
        <div className="card flex flex-col items-center gap-3 px-6 py-12 text-center">
          <Users className="h-6 w-6 text-fg-muted" aria-hidden />
          <p className="text-sm text-fg-soft">{t("community.empty")}</p>
        </div>
      )}
      {!!directory.data?.length && (
        <div className="rows">
          {directory.data.map((space) => (
            <Link
              key={space.id}
              to={route}
              params={{ community: space.slug, channel: undefined }}
              className="flex items-center gap-4 px-4 py-3 transition-colors hover:bg-surface-sunken"
            >
              <CommunityPicture community={space} />
              <span className="min-w-0 flex-1">
                <span className="block truncate font-medium text-fg">{space.name}</span>
                {space.description && (
                  <span className="block truncate text-sm text-fg-soft">{space.description}</span>
                )}
                <Facts space={space} />
              </span>
              <ChevronRight className="size-4 text-fg-muted" />
            </Link>
          ))}
        </div>
      )}
    </div>
  );
}

/** Public or invite-only, and how many members, in one muted line. */
function Facts({ space }: { space: Pick<CommunityDetail, "access" | "members"> }) {
  const { t, i18n } = useTranslation();
  return (
    <span className="mt-0.5 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-xs text-fg-muted">
      <span className="flex items-center gap-1">
        {space.access === "invite_only" ? (
          <>
            <Lock className="h-3 w-3" aria-hidden /> {t("community.inviteOnly")}
          </>
        ) : (
          <>
            <Globe className="h-3 w-3" aria-hidden /> {t("community.publicLabel")}
          </>
        )}
      </span>
      {space.members !== undefined && (
        <span className="flex items-center gap-1">
          <Users className="h-3 w-3" aria-hidden /> {t("community.members", {
            count: space.members,
            n: new Intl.NumberFormat(i18n.language).format(space.members),
          })}
        </span>
      )}
    </span>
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
  const live = useCommunityLive(hub, person);
  const standing = useQuery({
    queryKey: ["community-role", hub, person, community],
    queryFn: async () => (await hubCommunity(hub, { kind: "membership", community })).role,
    enabled: !!person,
    retry: false,
    refetchInterval: (q) => live && q.state.data !== "timedOut" ? safetyRefresh : 30_000,
  });
  const inviteOnly = space.access === "invite_only";
  const [pasted, setPasted] = useState("");
  const [editing, setEditing] = useState(false);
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
  const member =
    role === "owner" || role === "member" || role === "admin" || role === "moderator" || role === "timedOut";
  // An invite-only community shows outsiders that it exists, and nothing said in it.
  const locked = inviteOnly && !member && !space.channels.length;
  const readKey = ["community-reads", hub, person, community];
  const reads = useQuery({
    queryKey: readKey,
    queryFn: () => hubCommunity(hub, { kind: "reads", community }),
    enabled: role === "owner" || role === "member" || role === "admin" || role === "moderator" || role === "timedOut",
    refetchInterval: live ? safetyRefresh : 30_000,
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
          <div className="flex items-start gap-3">
            <CommunityPicture community={space} />
            <div className="min-w-0 flex-1">
              <h1 className="truncate font-semibold" title={space.name}>
                {space.name}
              </h1>
              <Facts space={space} />
            </div>
            {role === "owner" && (
              <button
                className="btn-icon -mr-2"
                aria-label={t("community.edit")}
                title={t("community.edit")}
                onClick={() => setEditing(true)}
              >
                <Pencil className="size-4" />
              </button>
            )}
          </div>
          {space.description && !locked && (
            <p className="mt-3 line-clamp-4 whitespace-pre-line text-xs text-fg-soft [overflow-wrap:anywhere]">
              {space.description}
            </p>
          )}
          <button
            className="mt-2 flex items-center gap-1 text-xs text-fg-muted hover:text-brand-text"
            onClick={() => void openUrl(web)}
          >
            {t("community.web")} <ExternalLink className="size-3" />
          </button>
        </div>
        <nav className="min-h-0 flex-1 space-y-1 overflow-auto p-3" aria-label={t("community.channels")}>
          {!locked && <h2 className="eyebrow px-2 pb-1">{t("community.channels")}</h2>}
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
                className={`nav-item ${active ? "nav-item-active" : ""}`}
              >
                <Icon className="size-4 shrink-0" />
                <span className="truncate">{c.name}</span>
                {unread && <span className="ml-auto size-2 shrink-0 rounded-full bg-lime" data-unread />}
              </Link>
            );
          })}
        </nav>
        <div className="space-y-2 p-3">
          {person && member && (
            <CommunityHosting key={key} person={person} hub={hub} community={community} invite={code} />
          )}
          {!person ? (
            <SignInOffer why={t("community.signIn")} />
          ) : standing.isError ? (
            <button className="btn-secondary" onClick={() => void refresh()}>
              {t("common.retry")}
            </button>
          ) : locked ? null : role === "visitor" ? (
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
          {membership.error && !locked && (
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
          person={person}
          signed={inviteOnly}
          read={
            reads.isEnabled
              ? reads.data?.channels.find((r) => r.channelId === channel.id)?.sequence
              : undefined
          }
          mark={mark.mutate}
        />
      ) : locked ? (
        <div className="flex flex-1 items-center justify-center p-6">
          <div className="flex w-full max-w-sm flex-col items-center gap-3 text-center">
            <CommunityPicture community={space} size="lg" />
            <h2 className="h-section">{space.name}</h2>
            <span className="-mt-2">
              <Facts space={space} />
            </span>
            {space.description && (
              <p className="whitespace-pre-line text-sm text-fg-soft [overflow-wrap:anywhere]">{space.description}</p>
            )}
            <p className="text-sm text-fg-muted">
              {invite ? t("community.invited", { name: space.name }) : t("community.membersOnlyName", { name: space.name })}
            </p>
            {!person ? null : invite ? (
              <button
                className="btn-primary"
                disabled={membership.isPending}
                onClick={() => membership.mutate("join")}
              >
                {t("common.join")}
              </button>
            ) : (
              <form
                className="flex w-full gap-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  if (code) membership.mutate("join");
                }}
              >
                <input
                  className="input min-w-0 flex-1"
                  aria-label={t("community.inviteLink")}
                  placeholder={t("community.inviteLink")}
                  value={pasted}
                  onChange={(e) => setPasted(e.target.value)}
                />
                <button className="btn-primary" disabled={membership.isPending || !code}>
                  {t("common.join")}
                </button>
              </form>
            )}
            {membership.error && (
              <p role="alert" className="note-danger w-full">
                {membership.error.message}
              </p>
            )}
          </div>
        </div>
      ) : (
        <p className="p-6">{t("community.unavailable")}</p>
      )}
      {role === "owner" && (
        <CommunityProfileModal open={editing} hub={hub} community={space} onClose={() => setEditing(false)} />
      )}
    </div>
  );
}
