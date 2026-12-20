import { useState, useMemo, useRef, useEffect } from "react";
import { useNavigate, useParams, useRouterState } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { isGenesisPending, useLocalUserAccount, usePrincipals } from "../hooks/usePrincipals";
import { useModels } from "../hooks/useModels";
import { usePekohubBundle } from "../hooks/useRuntimes";
import { useSettings } from "../hooks/useSettings";
import { useHubAccount } from "../hooks/useYourProfile";
import { useAccountDevices } from "../hooks/useAccountDevices";
import {
  AWAY_AFTER_DAYS,
  longAway,
  ownPekosToAdopt,
  ownPekosToForget,
  useThisRuntimeDid,
  pekosOnUnlistedComputers,
  signedInHere,
  useAccessiblePrincipals,
  useAdoptPekoDms,
  useRemotePeko,
  useRemotePrincipalAdopt,
  useRemotePrincipalRemove,
  useRemotePrincipals,
} from "../hooks/useRemotePrincipals";
import { usePrincipalStatus, type PrincipalStatusValue } from "../hooks/usePrincipalStatus";
import PekoProfileModal from "./modals/PekoProfileModal";
import {
  Search, X, ListFilter, SquarePen, Users,
  Loader2,
  Plus,
  Link as LinkIcon,
  Compass,
  Package,
  MessageCircle,
  ChevronDown,
  ChevronRight,
  AlertTriangle,
} from "lucide-react";
import {
  blockedPeople,
  configuredHubUrl,
  setPersonBlocked,
  type RemotePrincipalSummary,
} from "../lib/api";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import ContextMenu, { MenuDivider, MenuItem } from "./ContextMenu";
import { requestGroupAction } from "../lib/groupActions";
import { usePekoBeside } from "../hooks/usePekoBeside";
import ConfirmModal from "./modals/ConfirmModal";
import { copyText } from "./chat/copy";
import { GroupInvitations, GroupRow, JoinGroup, useGroupDirectory } from "./GroupChats";
import ChatLabel from "./ChatLabel";
import PekoAvatar from "./peko/PekoAvatar";
import { pekoIdentity, pekoTitle, type PekoIdentity } from "../lib/pekoIdentity";
import { byRecency, channelOf, markSeen, unreadKey, useLastActivity, useGroupUnread, useUnreadCounts } from "../lib/unread";
import { useAnsweringIn } from "../hooks/useAnswering";
import {
  DmRequests,
  MessagePersonForm,
  PersonRow,
  usePeople,
  usePersonDmNavigate,
} from "./PeopleSection";
import { PersonProfileModal } from "./PersonFace";
import { personLabel } from "../lib/people";
import { MESSAGE_PERSON_EVENT } from "../lib/pekohubSignIn";

/**
 * One entry point for starting a chat: create a peko, wake one from a
 * `.peko` file, connect to someone else's, browse public ones, or message a
 * person (runtime ADR-095 D6).
 */
function NewChatMenu({
  onCreate,
  onCreateGroup,
  onImport,
  onConnect,
  onDiscover,
  onMessagePerson,
}: {
  onCreate?: () => void;
  onCreateGroup?: () => void;
  onImport?: () => void;
  onConnect?: () => void;
  onDiscover: () => void;
  onMessagePerson: () => void;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const ref = useRef<HTMLDivElement>(null);
  const [joining, setJoining] = useState(false);

  useEffect(() => {
    if (!open) return;
    function handleClick(e: MouseEvent) {
      if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false);
    }
    function handleKey(e: KeyboardEvent) {
      if (e.key === "Escape") setOpen(false);
    }
    document.addEventListener("mousedown", handleClick);
    document.addEventListener("keydown", handleKey);
    return () => {
      document.removeEventListener("mousedown", handleClick);
      document.removeEventListener("keydown", handleKey);
    };
  }, [open]);

  const items = [
    { label: t("sidebar.menu.create"), icon: Plus, run: onCreate },
    { label: t("sidebar.menu.import"), icon: Package, run: onImport },
    { label: t("sidebar.menu.add"), icon: LinkIcon, run: onConnect },
    { label: t("sidebar.menu.discover"), icon: Compass, run: onDiscover },
    { label: t("sidebar.menu.messagePerson"), icon: MessageCircle, run: onMessagePerson },
    { label: t("layout.rail.newGroup"), icon: Users, run: onCreateGroup, testId: "channel-new" },
    { label: t("layout.rail.joinGroup"), icon: LinkIcon, run: () => setJoining(true), testId: "group-join-open" },
  ].filter((item) => item.run);

  return (
    <div ref={ref} className="relative">
      <button
        type="button"
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={t("sidebar.newChat")}
        title={t("sidebar.newChat")}
        onClick={() => {
          setJoining(false);
          setOpen((v) => !v);
        }}
        className={["btn-icon border border-line bg-surface-card", open ? "bg-surface-sunken text-fg" : ""].join(" ")}
      >
        <SquarePen className="h-4 w-4" />
      </button>
      {joining && <JoinGroup anchor={ref.current} onClose={() => setJoining(false)} />}
      {open && (
        <div
          role="menu"
          className="popover absolute right-0 top-full z-40 mt-1.5 w-56"
        >
          {items.map(({ label, icon: Icon, run, testId }) => (
            <button
              key={label}
              data-testid={testId}
              role="menuitem"
              type="button"
              onClick={() => {
                setOpen(false);
                run?.();
              }}
              className="menu-item"
            >
              <Icon className="h-4 w-4 text-fg-subtle" />
              {label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/**
 * A chat's menu on a right-click: words only, as a messenger has it. A
 * left-click already opens the chat, so the menu doesn't offer it. A DM
 * with a person adds Block and their account ID.
 */
function ChatContextMenu({
  at,
  label,
  unread,
  onClose,
  onMarkRead,
  onOpenProfile,
  person,
}: {
  at: { x: number; y: number };
  label: string;
  unread: number;
  onClose: () => void;
  onMarkRead: () => void;
  onOpenProfile: () => void;
  person?: {
    account: string;
    blocked: boolean;
    onBlock: () => void;
    onUnblock: () => void;
    /** Your peko for this chat, and how to open it beside the chat (runtime ADR-155). */
    peko?: { name: string; onOpen: () => void };
  };
}) {
  const { t } = useTranslation();
  function pick(run: () => void) {
    onClose();
    run();
  }
  return (
    <ContextMenu at={at} label={label} onClose={onClose} testId="chat-menu">
      <MenuItem disabled={unread === 0} onClick={() => pick(onMarkRead)}>
        {t("sidebar.context.markRead")}
      </MenuItem>
      <MenuDivider />
      <MenuItem onClick={() => pick(onOpenProfile)}>{t("sidebar.profile")}</MenuItem>
      {person && (
        <>
          {person.peko && (
            <MenuItem onClick={() => pick(person.peko!.onOpen)} testId="chat-menu-peko">
              {t("chat.panel.beside", { name: person.peko.name })}
            </MenuItem>
          )}
          <MenuDivider />
          {person.blocked ? (
            <MenuItem onClick={() => pick(person.onUnblock)}>{t("people.blocked.unblock")}</MenuItem>
          ) : (
            <MenuItem danger onClick={() => pick(person.onBlock)}>
              {t("common.block")}
            </MenuItem>
          )}
          <MenuDivider />
          <MenuItem onClick={() => pick(() => void copyText(person.account))}>
            {t("sidebar.context.copyAccountId")}
          </MenuItem>
        </>
      )}
    </ContextMenu>
  );
}

/**
 * A row's second line: what the peko is doing in your conversation with
 * it while it answers (runtime ADR-140), else whose it is. Whether it is
 * online is the dot on its face, not words here. `chat` is the row's
 * unread key.
 */
function RowDetail({ chat, name, whose }: { chat: string; name: string; whose: string }) {
  const { t } = useTranslation();
  const answering = useAnsweringIn(channelOf(chat))[0];
  if (answering) {
    return (
      <span
        className="text-xs font-medium text-brand-text"
        data-testid={`principal-answering-${name}`}
      >
        {t(`chat.status.${answering.phase}`)}
      </span>
    );
  }
  return <>{whose}</>;
}

function UnreadBadge({ count, testId }: { count: number; testId: string }) {
  const { t } = useTranslation();
  return (
    <span
      className="count-badge shrink-0"
      data-testid={testId}
      aria-label={t("sidebar.unread", { n: count })}
    >
      {count > 99 ? "99+" : count}
    </span>
  );
}

const ROW_CLASS = "group flex w-full items-center gap-3 rounded-lg px-2.5 py-2.5 text-left text-sm transition-colors";
const rowTone = (active: boolean) =>
  active ? "bg-brand-soft text-fg" : "text-fg-muted hover:bg-surface-sunken hover:text-fg";

/**
 * A peko's row. One row for a peko of this computer and for one on
 * another: its face with its dot, its name, and whose it is. One whose
 * computer is offline is greyed. Where it runs is its profile's business.
 */
function PekoRow({
  peko,
  title,
  name,
  chat,
  whose,
  status,
  at,
  active,
  unread,
  onOpen,
  onContextMenu,
  children,
}: {
  peko: PekoIdentity;
  title: string;
  name: string;
  /** The row's unread key. */
  chat: string;
  whose: string;
  status: PrincipalStatusValue;
  at?: string;
  active: boolean;
  unread: number;
  onOpen: () => void;
  onContextMenu: (e: React.MouseEvent) => void;
  children?: React.ReactNode;
}) {
  return (
    <button
      type="button"
      aria-current={active ? "page" : undefined}
      onClick={onOpen}
      onContextMenu={onContextMenu}
      data-testid={`peko-row-${name}`}
      data-presence={status}
      className={`${ROW_CLASS} ${rowTone(active)}`}
    >
      <PekoAvatar peko={peko} size="md" presence={status} />
      <ChatLabel name={title} at={at} unread={unread} dim={status === "offline"}
        detail={<RowDetail chat={chat} name={name} whose={whose} />} />
      {unread > 0 && <UnreadBadge count={unread} testId={`unread-${name}`} />}
      {children}
    </button>
  );
}

type RowProps = Pick<Parameters<typeof PekoRow>[0], "at" | "active" | "unread" | "onOpen" | "onContextMenu">;

/** A peko of this computer: its status is its engine's heartbeat. */
function LocalPekoRow({
  peko,
  children,
  ...row
}: RowProps & { peko: Parameters<typeof pekoIdentity>[0] & { name: string }; children?: React.ReactNode }) {
  const { t } = useTranslation();
  const { data } = usePrincipalStatus("local", peko.name);
  return (
    <PekoRow {...row} peko={pekoIdentity(peko)} title={pekoTitle(peko)} name={peko.name} chat={peko.name}
      whose={t("chat.yourPeko")} status={data?.status ?? "unknown"}>
      {children}
    </PekoRow>
  );
}

/**
 * A peko on another computer, saved in `~/.peko/remote-principals.json`:
 * its status and face are PekoHub's record of it.
 */
function RemotePekoRow({ remote, ...row }: RowProps & { remote: RemotePrincipalSummary }) {
  const { t } = useTranslation();
  const { identity, status, title } = useRemotePeko(remote.runtimeId, remote.principalName);
  return (
    <PekoRow {...row} peko={identity} name={remote.principalName}
      title={title ?? (remote.displayName?.trim() || remote.principalName)}
      chat={unreadKey(remote.principalName, remote.runtimeId)}
      whose={remote.fromAccount ? t("chat.yourPeko") : t("chat.ownersPeko", { owner: remote.owner })}
      status={status.data?.status ?? "unknown"} />
  );
}

/** Both navigation surfaces must apply the same device and identity checks. */
export function useChatDirectory(search: string) {
  const localQuery = usePrincipals();
  const principals = localQuery.data;
  const { data: remotePrincipals } = useRemotePrincipals();
  // Your pekos on your other computers (pekohub ADR-005's owner-scoped
  // list, read while this computer is signed in). Each is saved as a
  // remote peko and sits in the list like a peko of this computer: no
  // section of its own, nothing to connect. Same hub-URL source the
  // profile modal uses (`pekohub.base_url` setting, canonical hub
  // fallback).
  const { data: settings } = useSettings();
  const { data: pekohubBundle } = usePekohubBundle();
  const pekohubBaseUrl = useMemo(
    () =>
      configuredHubUrl(settings),
    [settings],
  );
  // Only while this computer is linked to the account signed in: one
  // signed in on a computer another account has lists no pekos as yours.
  const signedIn = !!pekohubBundle;
  const { data: hubAccount } = useHubAccount(pekohubBaseUrl, signedIn);
  const { data: linkedAccount } = useLocalUserAccount();
  const yoursHere = signedInHere(signedIn ? hubAccount : null, linkedAccount);
  const { data: accessiblePekos, isSuccess: ownListed } = useAccessiblePrincipals(
    pekohubBundle && yoursHere ? pekohubBaseUrl : undefined,
    pekohubBundle?.access_token,
  );
  // Yours on a computer not yet on your device list are hidden until it
  // joins: nothing reaches them as yours meanwhile.
  const { data: devices } = useAccountDevices();
  const hiddenOwn = useMemo(
    () => pekosOnUnlistedComputers(accessiblePekos, devices),
    [accessiblePekos, devices],
  );

  const filtered = useMemo(() => {
    if (!principals) return [];
    if (!search.trim()) return principals;
    const q = search.trim().toLowerCase();
    return principals.filter((p) => p.name.toLowerCase().includes(q) || pekoTitle(p).toLowerCase().includes(q));
  }, [principals, search]);
  // Pekos on other runtimes sit in the same list, after this runtime's.
  const filteredRemote = useMemo(() => {
    if (!remotePrincipals) return [];
    // A saved peko that now lives on this computer is listed once, here.
    const hereHub = new Set((principals ?? []).map((p) => p.hubId).filter(Boolean));
    const remote = remotePrincipals.filter(
      (rp) => !(rp.hubId && (hereHub.has(rp.hubId) || hiddenOwn.has(rp.hubId))),
    );
    const q = search.trim().toLowerCase();
    if (!q) return remote;
    return remote.filter(
      (rp) => rp.principalName.toLowerCase().includes(q) || rp.owner.toLowerCase().includes(q) || rp.displayName?.toLowerCase().includes(q),
    );
  }, [remotePrincipals, principals, search, hiddenOwn]);
  return { localQuery, remotePrincipals, filtered, filteredRemote, accessiblePekos, ownListed, pekohubBaseUrl, pekohubBundle, hiddenOwn };
}

export default function PrincipalSidebar({
  onCreateClick,
  onCreateGroup,
  onConnectClick,
  onImportClick,
}: {
  onCreateClick?: () => void;
  onCreateGroup?: () => void;
  onConnectClick?: () => void;
  onImportClick?: () => void;
} = {}) {
  const { t } = useTranslation();
  const unread = { ...useUnreadCounts(), ...useGroupUnread() };
  const navigate = useNavigate();
  const params = useParams({ strict: false });
  const principalName = (params as Record<string, string | undefined>).pekoName ?? "";
  // Runtime ADR-095 D6: DMs with people sit with the pekos' chats.
  const activeChannel = (params as Record<string, string | undefined>).channelId ?? "";
  const [messagingPerson, setMessagingPerson] = useState(false);
  // The empty chat page asks for "Message a person" too.
  useEffect(() => {
    const ask = () => setMessagingPerson(true);
    window.addEventListener(MESSAGE_PERSON_EVENT, ask);
    return () => window.removeEventListener(MESSAGE_PERSON_EVENT, ask);
  }, []);
  // A person's row has the menu a peko's has, with Block and their ID.
  const [personMenu, setPersonMenu] = useState<{
    channelId: string;
    address: string;
    account: string;
    name: string;
    x: number;
    y: number;
  } | null>(null);
  const [profilePerson, setProfilePerson] = useState<{ address: string; name: string } | null>(null);
  // Whether the person whose menu is open is blocked: Block or Unblock.
  const qc = useQueryClient();
  const { data: blocked } = useQuery({
    queryKey: ["blocked-people"],
    queryFn: blockedPeople,
    enabled: !!personMenu,
  });
  const setBlocked = useMutation({
    mutationFn: (v: { account: string; blocked: boolean }) => setPersonBlocked(v.account, v.blocked),
    onSuccess: (now) => {
      qc.setQueryData(["blocked-people"], now);
      void qc.invalidateQueries({ queryKey: ["person-dms"] });
    },
  });
  const [blocking, setBlocking] = useState<{ account: string; name: string } | null>(null);
  // The whole URL's search: the sidebar renders at the `/chat` level,
  // where the child route's `runtimeId` isn't in its own match.
  const routeSearch = useRouterState({ select: (s) => s.location.search }) as Record<
    string,
    string | undefined
  >;
  const currentRuntimeId = routeSearch.runtimeId ?? "local";

  const [search, setSearch] = useState("");
  const { localQuery, remotePrincipals, filtered, filteredRemote, accessiblePekos,
    ownListed, pekohubBaseUrl, pekohubBundle, hiddenOwn } = useChatDirectory(search);
  const { data: principals, isLoading, isError, isFetching, refetch } = localQuery;
  // The list never came: say so, rather than look like a fresh profile.
  const loadFailed = isError && !principals;
  // A peko still setting itself up whose model isn't here can't go on:
  // its badge says so, and its chat shows the fix.
  const { data: models } = useModels();
  const needsModel = (p: { preferredModelId?: string }) =>
    !!models && !models.some((m) => m.enabled && m.id === p.preferredModelId);
  const openPerson = usePersonDmNavigate();
  const [onlyUnread, setOnlyUnread] = useState(false);
  const searchInput = useRef<HTMLInputElement>(null);
  const [profilePeko, setProfilePeko] = useState<{ name: string; runtimeId: string } | null>(
    null,
  );
  // Your peko for the chat whose menu is open.
  const { peko: menuPeko } = usePekoBeside(personMenu?.channelId);
  const [contextMenu, setContextMenu] = useState<{
    principalName: string;
    runtimeId: string;
    x: number;
    y: number;
  } | null>(null);

  // Pekos you have DMs with on other computers join the list the same way.
  useAdoptPekoDms(pekohubBundle ? pekohubBaseUrl : undefined);

  // Which listed pekos are this computer's: its engine says.
  const { data: thisRuntime } = useThisRuntimeDid();
  const adoptMut = useRemotePrincipalAdopt();
  const adopting = useRef(new Set<string>());
  useEffect(() => {
    if (!accessiblePekos || !principals || !remotePrincipals) return;
    const toAdopt = ownPekosToAdopt(
      accessiblePekos.filter((p) => !hiddenOwn.has(p.hubId)),
      principals,
      remotePrincipals,
      thisRuntime,
    );
    for (const peko of toAdopt) {
      const key = `${peko.hubId}:${peko.principalName}`;
      if (adopting.current.has(key)) continue;
      adopting.current.add(key);
      // Forget the attempt once it settles: if the saved list still
      // doesn't show it as yours on the next read, it is tried again.
      adoptMut.mutate(
        { hubUrl: pekohubBaseUrl, peko },
        { onSettled: () => adopting.current.delete(key) },
      );
    }
  }, [accessiblePekos, hiddenOwn, principals, remotePrincipals, thisRuntime, pekohubBaseUrl, adoptMut]);

  // Yours follow your account: one it no longer lists leaves this list.
  const removeMut = useRemotePrincipalRemove();
  const forgetting = useRef(new Set<string>());
  useEffect(() => {
    if (!ownListed || !accessiblePekos || !remotePrincipals) return;
    for (const gone of ownPekosToForget(
      accessiblePekos,
      pekohubBaseUrl,
      remotePrincipals,
      thisRuntime,
    )) {
      const key = gone.hubId ?? gone.principalName;
      if (forgetting.current.has(key)) continue;
      forgetting.current.add(key);
      removeMut.mutate(
        { hubUrl: gone.hubUrl, owner: gone.owner, principalName: gone.principalName },
        { onSettled: () => forgetting.current.delete(key) },
      );
    }
  }, [ownListed, accessiblePekos, pekohubBaseUrl, remotePrincipals, thisRuntime, removeMut]);

  // Pekos of computers away for days sit apart, folded, below the rest.
  const [showAway, setShowAway] = useState(false);
  const [presentRemote, awayRemote] = useMemo(() => {
    const now = Date.now();
    const present: RemotePrincipalSummary[] = [];
    const away: RemotePrincipalSummary[] = [];
    for (const rp of filteredRemote) {
      (longAway(rp, accessiblePekos, now) ? away : present).push(rp);
    }
    return [present, away];
  }, [filteredRemote, accessiblePekos]);
  const visibleAway = awayRemote.filter(rp => !onlyUnread || unread[unreadKey(rp.principalName, rp.runtimeId)]);
  const listed = filtered.length + filteredRemote.length;
  const people = usePeople(search);
  const groups = useGroupDirectory();
  const openGroup = (group: (typeof groups.visible)[number]) =>
    groups.open(group.channelId, group.runtimeId || "local", group.memberPrincipals);
  // Everyone you chat with, in one list, newest message first.
  const lastActivity = useLastActivity();
  const chats = useMemo(() => {
    const query = search.trim().toLowerCase();
    type Chat =
      | { kind: "group"; key: string; group: (typeof groups.visible)[number] }
      | { kind: "person"; key: string; person: (typeof people)[number] }
      | { kind: "local"; key: string; peko: (typeof filtered)[number] }
      | { kind: "remote"; key: string; remote: RemotePrincipalSummary };
    const all: Chat[] = [
      ...filtered.map((peko) => ({ kind: "local" as const, key: peko.name, peko })),
      ...presentRemote.map((remote) => ({
        kind: "remote" as const,
        key: unreadKey(remote.principalName, remote.runtimeId),
        remote,
      })),
      ...people.map((person) => ({ kind: "person" as const, key: person.channelId, person })),
      ...groups.visible
        .filter((g) => (g.name ?? g.channelId).toLowerCase().includes(query))
        .map((group) => ({ kind: "group" as const, key: group.channelId, group })),
    ];
    return byRecency(all, (chat) => chat.key, lastActivity);
  }, [filtered, presentRemote, people, groups.visible, search, lastActivity]);

  const visible = onlyUnread ? chats.filter(chat => unread[chat.key]) : chats;
  const loadingChats = (isLoading || groups.isLoading) && chats.length === 0;
  const showFirstRunCTA =
    !loadingChats && !loadFailed && !onlyUnread && !search.trim() && listed === 0 && chats.length === 0;

  function openContextMenu(e: React.MouseEvent, name: string, runtimeId: string) {
    e.preventDefault();
    setContextMenu({ principalName: name, runtimeId, x: e.clientX, y: e.clientY });
  }

  function handleSelect(name: string, runtimeId: string) {
    navigate({
      to: "/chat/$pekoName",
      params: { pekoName: name },
      search: { runtimeId },
    });
  }

  return (
    // The profile bar floats over the foot of this list: the padding keeps
    // the last rows clear of it.
    <div className="flex h-full w-64 shrink-0 flex-col border-r border-line bg-surface-raised pb-[68px]">
      <div className="flex h-16 shrink-0 items-center justify-between gap-2 pl-5 pr-3">
        <h3 className="h-page truncate">
          {t("sidebar.title")}
        </h3>
        <NewChatMenu
          onCreate={onCreateClick}
          onCreateGroup={onCreateGroup}
          onImport={onImportClick}
          onConnect={onConnectClick}
          onDiscover={() => navigate({ to: "/discover" })}
          onMessagePerson={() => setMessagingPerson(true)}
        />
      </div>

      <div className="flex items-center gap-1.5 px-3 pb-3">
        <div className="relative min-w-0 flex-1">
          <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-fg-muted" />
          <input
            ref={searchInput}
            type="text"
            value={search}
            aria-label={t("sidebar.searchPlaceholder")}
            onChange={(e) => setSearch(e.target.value)}
            onKeyDown={(e) => {
              if (e.nativeEvent.isComposing) return;
              if (e.key === "Escape") setSearch("");
              if (e.key !== "Enter") return;
              const first = visible[0];
              if (first?.kind === "group") return openGroup(first.group);
              if (first?.kind === "person") return openPerson(first.person.channelId);
              if (first?.kind === "local") return handleSelect(first.peko.name, "local");
              const remote = first?.remote ?? (showAway || search.trim() || onlyUnread ? visibleAway[0] : null);
              if (remote) handleSelect(remote.principalName, remote.runtimeId);
            }}
            placeholder={t("sidebar.searchPlaceholder")}
            className="input h-8 border-line bg-surface py-1.5 pl-8 pr-7 text-xs"
          />
          {search && <button type="button" className="btn-icon absolute right-1 top-1"
            title={t("common.clear")} aria-label={t("common.clear")}
            onClick={() => { setSearch(""); searchInput.current?.focus(); }}>
            <X className="h-3 w-3" />
          </button>}
        </div>
        <button type="button" className={`btn-icon h-8 w-8 ${onlyUnread ? "bg-brand-soft text-brand-text" : ""}`}
          title={t("sidebar.unreadOnly")} aria-label={t("sidebar.unreadOnly")} aria-pressed={onlyUnread}
          onClick={() => setOnlyUnread(!onlyUnread)}>
          <ListFilter className="h-4 w-4" />
        </button>
      </div>

      <div className="min-h-0 flex-1 overflow-y-auto border-t border-line px-2 py-2">
        <DmRequests />
        <GroupInvitations />
        {loadingChats ? (
          <div className="flex flex-col items-center justify-center gap-2 py-8">
            <Loader2 className="h-5 w-5 animate-spin text-fg-subtle" />
            <span className="text-xs text-fg-subtle">{t("sidebar.loading")}</span>
          </div>
        ) : visible.length + visibleAway.length > 0 ? (
          <div className="mb-3 space-y-0.5" data-testid="chat-list">
            {visible.map((chat) => {
              if (chat.kind === "group") {
                const active = chat.key === activeChannel;
                return (
                  <GroupRow
                    key={chat.key}
                    group={chat.group}
                    at={lastActivity[chat.key]}
                    active={active}
                    rowClass={`${ROW_CLASS} ${rowTone(active)}`}
                    unread={unread[chat.key] ?? 0}
                    onSelect={() => openGroup(chat.group)}
                  />
                );
              }
              if (chat.kind === "person") {
                const person = chat.person;
                const active = person.channelId === activeChannel;
                return (
                  <PersonRow
                    key={person.channelId}
                    person={person}
                    at={lastActivity[chat.key]}
                    active={active}
                    rowClass={`${ROW_CLASS} ${rowTone(active)}`}
                    unread={unread[person.channelId] ?? 0}
                    onContextMenu={(e) => {
                      e.preventDefault();
                      setPersonMenu({
                        channelId: person.channelId,
                        address: person.peer,
                        account: person.account,
                        name: personLabel(person),
                        x: e.clientX,
                        y: e.clientY,
                      });
                    }}
                  />
                );
              }
              if (chat.kind === "remote") {
                const rp = chat.remote;
                return (
                  <RemotePekoRow
                    key={`${rp.runtimeId}-${rp.owner}-${rp.principalName}`}
                    remote={rp}
                    at={lastActivity[unreadKey(rp.principalName, rp.runtimeId)]}
                    active={rp.principalName === principalName && rp.runtimeId === currentRuntimeId}
                    unread={unread[unreadKey(rp.principalName, rp.runtimeId)] ?? 0}
                    onOpen={() => handleSelect(rp.principalName, rp.runtimeId)}
                    onContextMenu={(e) => openContextMenu(e, rp.principalName, rp.runtimeId)}
                  />
                );
              }
              const p = chat.peko;
              const active = p.name === principalName && currentRuntimeId === "local";
              return (
                <LocalPekoRow
                  key={`local-${p.name}`}
                  peko={p}
                  at={lastActivity[chat.key]}
                  active={active}
                  unread={unread[p.name] ?? 0}
                  onOpen={() => handleSelect(p.name, "local")}
                  onContextMenu={(e) => openContextMenu(e, p.name, "local")}
                >
                  {/* Genesis (ADR-054): a freshly created peko can sit in
                      `genesis_pending` (or an earlier boot state) for up to
                      a few minutes. `isGenesisPending` treats an absent
                      `bootState` (older runtimes) as already organized, so
                      the badge never shows stale. */}
                  {isGenesisPending(p) &&
                    (needsModel(p) ? (
                      <span
                        className="badge-warn shrink-0"
                        data-testid={`needs-model-badge-${p.name}`}
                        title={t("sidebar.needsModelTitle")}
                      >
                        <AlertTriangle className="h-2.5 w-2.5" />
                        {t("sidebar.needsModel")}
                      </span>
                    ) : (
                      <span
                        className="badge-warn shrink-0"
                        data-testid={`waking-badge-${p.name}`}
                        title={t("sidebar.wakingTitle")}
                      >
                        <Loader2 className="h-2.5 w-2.5 animate-spin" />
                        {t("sidebar.waking")}
                      </span>
                    ))}
                </LocalPekoRow>
              );
            })}
            {visibleAway.length > 0 && (
              <>
                {!search.trim() && !onlyUnread && (
                  <button
                    type="button"
                    onClick={() => setShowAway((v) => !v)}
                    aria-expanded={showAway}
                    data-testid="away-pekos-toggle"
                    className="mt-2 flex w-full items-center gap-1 px-2 py-1 text-left text-2xs font-medium text-fg-subtle hover:text-fg-muted"
                  >
                    {showAway ? <ChevronDown className="h-3 w-3" /> : <ChevronRight className="h-3 w-3" />}
                    {t("sidebar.away", { days: AWAY_AFTER_DAYS, n: visibleAway.length })}
                  </button>
                )}
                {(showAway || !!search.trim() || onlyUnread) &&
                  visibleAway.map((rp) => (
                    <RemotePekoRow
                      key={`${rp.runtimeId}-${rp.owner}-${rp.principalName}`}
                      remote={rp}
                      at={lastActivity[unreadKey(rp.principalName, rp.runtimeId)]}
                      active={rp.principalName === principalName && rp.runtimeId === currentRuntimeId}
                      unread={unread[unreadKey(rp.principalName, rp.runtimeId)] ?? 0}
                      onOpen={() => handleSelect(rp.principalName, rp.runtimeId)}
                      onContextMenu={(e) => openContextMenu(e, rp.principalName, rp.runtimeId)}
                    />
                  ))}
              </>
            )}
          </div>
        ) : loadFailed && listed === 0 ? (
          <div
            data-testid="sidebar-load-failed"
            className="flex flex-col items-center gap-2 px-2 py-8 text-center text-xs text-fg-subtle"
          >
            <AlertTriangle className="h-4 w-4 text-danger" />
            <span>{t("sidebar.loadFailed")}</span>
            <button
              type="button"
              onClick={() => refetch()}
              disabled={isFetching}
              className="btn-ghost btn-xs"
            >
              {t("common.retry")}
            </button>
          </div>
        ) : showFirstRunCTA ? (
          <div className="px-2 py-8 text-center text-xs text-fg-subtle">
            <span className="block space-y-3">
              <span className="block">{t("sidebar.noPekos")}</span>
              {onCreateClick && (
                <button
                  type="button"
                  onClick={onCreateClick}
                  className="btn-primary btn-sm"
                >
                  <Plus className="h-3.5 w-3.5" />
                  {t("sidebar.createFirst")}
                </button>
              )}
            </span>
          </div>
        ) : (
          <div className="px-2 py-8 text-center text-xs text-fg-subtle">
            {onlyUnread && !search.trim() ? t("sidebar.caughtUp") : t("sidebar.noMatch")}
            {onlyUnread && <button type="button" className="btn-ghost btn-sm mx-auto mt-2 flex" onClick={() => setOnlyUnread(false)}>{t("common.clear")}</button>}
          </div>
        )}

      </div>

      {messagingPerson && <MessagePersonForm onClose={() => setMessagingPerson(false)} />}

      {contextMenu && (
        <ChatContextMenu
          at={{ x: contextMenu.x, y: contextMenu.y }}
          label={contextMenu.principalName}
          unread={unread[unreadKey(contextMenu.principalName, contextMenu.runtimeId)] ?? 0}
          onClose={() => setContextMenu(null)}
          onMarkRead={() => markSeen(unreadKey(contextMenu.principalName, contextMenu.runtimeId))}
          onOpenProfile={() =>
            setProfilePeko({ name: contextMenu.principalName, runtimeId: contextMenu.runtimeId })
          }
        />
      )}

      {personMenu && (
        <ChatContextMenu
          at={{ x: personMenu.x, y: personMenu.y }}
          label={personMenu.name}
          unread={unread[personMenu.channelId] ?? 0}
          onClose={() => setPersonMenu(null)}
          onMarkRead={() => markSeen(personMenu.channelId)}
          onOpenProfile={() => setProfilePerson({ address: personMenu.address, name: personMenu.name })}
          person={{
            account: personMenu.account,
            blocked: (blocked ?? []).some((b) => b.account === personMenu.account),
            onBlock: () => setBlocking({ account: personMenu.account, name: personMenu.name }),
            onUnblock: () => setBlocked.mutate({ account: personMenu.account, blocked: false }),
            // Open the chat, then ask its page for your peko's column.
            peko: menuPeko
              ? {
                  name: pekoTitle(menuPeko),
                  onOpen: () => {
                    openPerson(personMenu.channelId);
                    requestGroupAction(personMenu.channelId, "peko");
                  },
                }
              : undefined,
          }}
        />
      )}

      <ConfirmModal
        open={!!blocking}
        variant="danger"
        title={t("sidebar.context.blockTitle", { name: blocking?.name ?? "" })}
        message={t("sidebar.context.blockBody", { name: blocking?.name ?? "" })}
        confirmText={t("common.block")}
        onCancel={() => setBlocking(null)}
        onConfirm={() => {
          if (blocking) setBlocked.mutate({ account: blocking.account, blocked: true });
          setBlocking(null);
        }}
      />

      {profilePerson && (
        <PersonProfileModal
          address={profilePerson.address}
          name={profilePerson.name}
          onClose={() => setProfilePerson(null)}
        />
      )}

      {profilePeko && (
        <PekoProfileModal
          open
          principalName={profilePeko.name}
          runtimeId={profilePeko.runtimeId}
          onClose={() => setProfilePeko(null)}
          onRemoved={() => {
            setProfilePeko(null);
            navigate({ to: "/chat" });
          }}
        />
      )}
    </div>
  );
}
