import ConversationFiles from "../components/chat/ConversationFiles";
import { DayDivider, ThreadSkeleton } from "../components/chat/DayDivider";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { useNavigate, useParams, useSearch } from "@tanstack/react-router";
import { AlertCircle, Loader2, MessageCircle, RefreshCw } from "lucide-react";
import PersonChatHeader from "../components/PersonChatHeader";
import MemberList from "../components/MemberList";
import GroupProfileModal from "../components/modals/GroupProfileModal";
import GroupSettingsModal from "../components/modals/GroupSettingsModal";
import { useGroupActions, type GroupAction } from "../lib/groupActions";
import ChatSearch from "../components/chat/ChatSearch";
import { useMessageJump } from "../lib/messageJump";
import { markSeen, useSitInMark } from "../lib/unread";
import { useAnnotations } from "../hooks/useAnnotations";
import { usePekoBeside } from "../hooks/usePekoBeside";
import PekoPanel, { type PanelReference } from "../components/chat/PekoPanel";
import PekoAvatar from "../components/peko/PekoAvatar";
import { setPekoPanelOpen, usePekoChoices } from "../lib/pekoBeside";
import { pekoIdentity, pekoTitle } from "../lib/pekoIdentity";
import { continuesRun, type RunPost } from "../lib/messageRuns";
import { Trans, useTranslation } from "react-i18next";
import ChannelHeader from "../components/ChannelHeader";
import ChannelComposer from "../components/ChannelComposer";
import ChannelEventRow from "../components/ChannelEventRow";
import BoardPanel from "../components/BoardPanel";
import HeldWakes from "../components/HeldWakes";
import ChannelInviteModal from "../components/modals/ChannelInviteModal";
import ChannelLeaveConfirmModal from "../components/modals/ChannelLeaveConfirmModal";
import ChannelInviteToast, {
  type InviteToastItem,
} from "../components/ChannelInviteToast";
import {
  useChannel,
  useChannelMembers,
  useChannelInfo,
  useChannelLeave, LOCAL_USER } from "../hooks/useChannels";
import {
  useChannelLog,
  useChannelEventsWatch,
  useChannelStreamInvalidator,
} from "../hooks/useChannelEvents";
import { useToastQueue } from "../hooks/useToastQueue";
import { useStickToBottom } from "../hooks/useStickToBottom";
import JumpToLatest from "../components/chat/JumpToLatest";
import { usePrincipals, useYou } from "../hooks/usePrincipals";
import { isChannelForbidden } from "../lib/channelErrors";
import { channelUndelivered, groupHistoryOlder, personDms, personGroups } from "../lib/api";
import { personLabel } from "../lib/people";
import type { Answers, ChannelEvent } from "../types";
import { useChannelPost } from "../hooks/useChannelPost";
import { groupCardStates } from "../lib/questions";
import { foldReactions, showsQuote } from "../lib/reactions";
import { channelReact } from "../lib/api";
import { useChannelDirectory } from "../hooks/useChannelDirectory";
import { useMessagePicking } from "../hooks/useMessagePicking";
import SelectionBar from "../components/chat/SelectionBar";
import ForwardModal from "../components/chat/ForwardModal";
import {
  conversationKey,
  inChatOrder,
  pekoHandle,
  type PickedMessage,
} from "../lib/pickedMessages";

/**
 * Channel view. PR-1 read-only + PR-2a composer + PR-3
 * create/invite/leave surface.
 *
 * `useChannelStreamInvalidator` drives two concerns:
 *   1. invalidate `["channel-events", channelId]` on inbound events
 *      (auto-refresh)
 *   2. show a transient `ChannelInviteToast` when the runtime emits
 *      a `peko-stream` event whose inner `payload.payload.kind ===
 *      "channel_invite_received"` — the user's first signal that
 *      they were added to a remote channel.
 *
 * The PR-3 modals (Invite / Leave) hoist from this page so the
 * header buttons stay presentational. `useChannelLeave` is called
 * directly here (rather than from the modal) because the page is
 * the navigation-aware owner — on a successful leave it sends the
 * user back to `/channels`.
 *
 * Posts can be picked to export or forward (issue #817), as messages in
 * a peko's chat can: the same bar, the same file, the same dialog.
 *
 * Runtime ADR-155: in a conversation you are in, a post shows the notes
 * on it that only you see, and your peko stands beside the chat: its
 * face among the header's tools opens your own conversation with it in a
 * column on the right, where you ask it about this chat or one message
 * of it, and switch on its reading new messages here. None of it is
 * sent to the other people here.
 */
/** Where the member list's open or closed state is kept. */
const MEMBERS_KEY = "peko.memberList";
/** Narrower than this, the peko's column lies over the conversation instead of squeezing it. */
const PANEL_BESIDE_MIN = 800;

export default function ChannelView() {
  const { t } = useTranslation();
  const params = useParams({ strict: false });
  const search = useSearch({ strict: false }) as {
    runtimeId?: string;
    sender?: string;
  };
  const navigate = useNavigate();
  const channelId =
    (params as Record<string, string | undefined>).channelId ?? "";
  const runtimeId = search.runtimeId;

  const [inviteOpen, setInviteOpen] = useState(false);
  const [leaveOpen, setLeaveOpen] = useState(false);
  // P1.6: toast queue replaces the single-slot state. Inbound invites
  // append to the tail; the head is rendered. The hook auto-dismisses
  // after 6s and rotates the head on dismiss.
  const inviteToastQueue = useToastQueue<InviteToastItem>();
  const inviteToast = inviteToastQueue.current;

  useChannelStreamInvalidator(channelId, runtimeId, (incomingChannelId) => {
    inviteToastQueue.enqueue({ channelId: incomingChannelId });
  });

  // The newest page of the conversation, and earlier ones as you ask for
  // them: a chat with a person and a group page as a chat with a peko does.
  const {
    events,
    ids: eventIds,
    isLoading,
    error: eventsError,
    refetch: refetchEvents,
    hasEarlier,
    loadingEarlier,
    earlierError,
    loadEarlier,
  } = useChannelLog(channelId, runtimeId);
  // PR-2b: kick off the long-lived `ChannelEventsWatch` subscription
  // for this channel. The runtime replays events from the start of
  // the log (since=null) then forwards live events via the
  // `peko-stream` Tauri event channel — `useChannelStreamInvalidator`
  // (above) is the listener half and invalidates the matching query
  // keys. The hook is best-effort: failures log a `console.warn`
  // and the page falls back to the `refetchInterval` polling path
  // baked into `useChannelLog`.
  useChannelEventsWatch(channelId, null, runtimeId);
  // What is on screen is read (runtime ADR-108 D5): your phone and your
  // other computers are told, and this group's dot clears.
  const newestAt = events && events.length > 0 ? events[events.length - 1].at : undefined;
  useEffect(() => {
    const read = () => {
      if (document.hasFocus()) markSeen(channelId, newestAt);
    };
    read();
    window.addEventListener("focus", read);
    return () => window.removeEventListener("focus", read);
  }, [channelId, newestAt]);
  const { data: detail } = useChannel(channelId, runtimeId);
  // What the group is called now: `detail` keeps the name it began with.
  const { data: liveInfo } = useChannelInfo(channelId);
  const groupName = liveInfo?.name || detail?.name;
  const { data: membersData } = useChannelMembers(channelId, runtimeId);
  const { data: principals } = usePrincipals();

  // Local membership: derived from `useChannelMembers` + the local
  // principal set. A local principal that matches a `ChannelMembers`
  // row means the user can post + invite + leave.
  const localPrincipals = principals ?? [];
  // Rosters name actors by id (`user:local`, `principal:<id>`), not by
  // peko name: compared with names, you never counted as a member.
  const memberSet = new Set(membersData?.members ?? []);
  const isMember = memberSet.has(LOCAL_USER);

  const leaveMut = useChannelLeave(channelId, runtimeId);

  // Runtime ADR-092 D3: in a group you joined from another computer, this
  // copy goes back as far as it caught up; once it is read to its start,
  // earlier messages come from the group's home on request, and aren't
  // stored here.
  const { data: joinedGroups } = useQuery({ queryKey: ["person-groups"], queryFn: personGroups });
  // Runtime ADR-095 D6: a DM with another person. No peko is in it; until
  // they accept, what you write stays on your computers.
  const { data: people } = useQuery({
    queryKey: ["person-dms"],
    queryFn: personDms,
    refetchInterval: 15_000,
  });
  const person = (people ?? []).find((p) => p.channelId === channelId) ?? null;
  // What you wrote that has not reached them yet (their computer is
  // asleep or off), marked on each message as in a chat with a peko on
  // another computer. Before they accept, the note over the composer says so.
  const { data: undelivered } = useQuery({
    queryKey: ["channel-undelivered", channelId],
    queryFn: () => channelUndelivered(channelId),
    enabled: !!person && !person.waiting,
    refetchInterval: 10_000,
  });
  const waitingIds = useMemo(() => new Set(person ? (undelivered ?? []) : []), [person, undelivered]);
  const personNames = useMemo(
    () => (person ? { [person.peer]: personLabel(person) } : undefined),
    [person],
  );
  // A group kept on this computer has nothing earlier to ask another for.
  const fromAnotherComputer =
    (joinedGroups ?? []).some((g) => g.channelId === channelId) && !liveInfo?.group?.homeHere;
  const [older, setOlder] = useState<ChannelEvent[]>([]);
  const [olderDone, setOlderDone] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  const [olderError, setOlderError] = useState<string | null>(null);
  useEffect(() => {
    setOlder([]);
    setOlderDone(false);
    setOlderError(null);
  }, [channelId]);
  const shown = useMemo(() => [...older, ...(events ?? [])], [older, events]);
  // Reactions and hidden DM events should never swallow a date change.
  const previousDates = useMemo(() => {
    let last: string | undefined;
    return shown.map(event => {
      const previous = last;
      if (event.kind === "posted" && !event.react) last = event.at;
      return previous;
    });
  }, [shown]);
  const files = useMemo(() => shown.flatMap(event =>
    event.kind === "posted" && !event.react && event.attachments
      ? [{ msgId: event.msg_id, at: event.at, attachments: event.attachments }]
      : [],
  ), [shown]);
  // A chat with a person shows its messages only; with none it is empty.
  const hasShown = person
    ? shown.some((e) => e.kind === "posted" && !e.react)
    : !!events && events.length > 0;
  // Question cards (runtime ADR-114): open until answered or replaced.
  const cardStates = useMemo(
    () =>
      groupCardStates(
        shown.map((e) =>
          e.kind === "posted"
            ? {
                author: e.author,
                msgId: e.msg_id,
                root: e.parent == null,
                ask: e.ask,
                answers: e.answers,
              }
            : { author: "" },
        ),
      ),
    [shown],
  );
  // Runtime ADR-126: reactions folded from the log, the quote above a
  // reply (not when it directly follows its message), and the post you
  // reply to.
  const reactions = useMemo(() => foldReactions(shown), [shown]);
  const directory = useChannelDirectory(channelId, personNames);
  const posts = useMemo(() => {
    const map = new Map<string, Extract<ChannelEvent, { kind: "posted" }>>();
    for (const e of shown) if (e.kind === "posted" && !e.react && e.msg_id) map.set(e.msg_id, e);
    return map;
  }, [shown]);
  const [replying, setReplying] = useState<{ msgId: string; author: string; text: string } | null>(null);
  const [reactError, setReactError] = useState<string | null>(null);
  useEffect(() => setReplying(null), [channelId]);
  function quoteAt(i: number): { author: string; text: string } | null | undefined {
    const e = shown[i];
    if (e.kind !== "posted" || !e.reply_to) return undefined;
    let previous: string | undefined;
    for (let j = i - 1; j >= 0; j--) {
      const p = shown[j];
      if (p.kind === "posted" && !p.react) {
        previous = p.msg_id;
        break;
      }
    }
    if (!showsQuote(e.reply_to, previous)) return undefined;
    const quoted = posts.get(e.reply_to);
    return quoted ? { author: directory.resolve(quoted.author).label, text: quoted.text } : null;
  }
  // Which posts continue their author's run (`lib/messageRuns`). Hidden
  // rows (reactions, a DM's events) don't break a run; a line that shows
  // (a notice, a board change, someone joining) does.
  const continued: boolean[] = [];
  {
    let previous: RunPost | undefined;
    shown.forEach((e, i) => {
      if ((e.kind === "posted" && e.react) || (person && e.kind !== "posted")) return;
      if (e.kind !== "posted" || e.notice || e.board) {
        previous = undefined;
        return;
      }
      const post = { author: e.author, at: e.at, replies: quoteAt(i) !== undefined };
      continued[i] = continuesRun(previous, post);
      previous = post;
    });
  }
  async function react(msgId: string, emoji: string, remove: boolean) {
    setReactError(null);
    try {
      await channelReact(channelId, msgId, emoji, remove);
      await refetchEvents();
    } catch (err) {
      setReactError(err instanceof Error ? err.message : String(err));
    }
  }
  function jumpTo(msgId: string) {
    void jump(msgId);
  }
  const canPost = isMember || !!person;
  // Runtime ADR-155: notes only you see, on a conversation you are in.
  const notes = useAnnotations(canPost ? channelId : undefined);
  const sitIn = useSitInMark(canPost ? channelId : undefined);
  // Your peko beside this chat (§2b): the one you put here, else the one
  // reading here, else yours. Its column is open or closed as you left it.
  const beside = usePekoBeside(canPost ? channelId : undefined);
  const panelPeko = canPost ? beside.peko : null;
  // In a narrow window the column lies over the conversation: there it
  // opens only when asked for, and a chat never opens covered by it.
  const pageRef = useRef<HTMLDivElement | null>(null);
  const [narrow, setNarrow] = useState(false);
  const [sheetOpen, setSheetOpen] = useState(false);
  useLayoutEffect(() => {
    const el = pageRef.current;
    if (!el || typeof ResizeObserver === "undefined") return;
    const measure = () => setNarrow(el.clientWidth > 0 && el.clientWidth < PANEL_BESIDE_MIN);
    measure();
    const watch = new ResizeObserver(measure);
    watch.observe(el);
    return () => watch.disconnect();
  }, []);
  const keptOpen = usePekoChoices().open;
  const panelOpen = !!panelPeko && (narrow ? sheetOpen : keptOpen);
  const setPanelOpen = (open: boolean) => (narrow ? setSheetOpen(open) : setPekoPanelOpen(open));
  // The message the next thing you write to it is about, and the one you just asked about.
  const [reference, setReference] = useState<PanelReference | null>(null);
  const [askedOn, setAskedOn] = useState<{ msgId: string; name: string; title: string } | null>(null);
  const panelInput = useRef<HTMLTextAreaElement | null>(null);
  useEffect(() => {
    setReference(null);
    setAskedOn(null);
    setSheetOpen(false);
  }, [channelId]);
  // Posts picked to export or forward (issue #817): any post you can
  // read, by its `msg_id`.
  const picking = useMessagePicking(channelId);
  const picked = picking.picked;
  const carried = picking.carried;
  const you = useYou();
  const conversation = person ? personLabel(person) : (groupName ?? channelId);
  function isYourPeko(author: string): boolean {
    const id = author.replace(/^principal:(local:)?/, "");
    return localPrincipals.some((p) => (p.localId && p.localId === id) || p.name === id);
  }
  const pickedMessages = useMemo<PickedMessage[]>(() => {
    if (!carried || carried.size === 0) return [];
    const pickable = [...posts.values()].filter((e) => !e.board).map((e) => ({ ...e, id: e.msg_id! }));
    return inChatOrder(pickable, carried).map((e) => {
      const who = directory.resolve(e.author);
      return {
        id: e.id,
        sender: e.author,
        name: who.label,
        // A person's handle. A peko of yours goes by yours and its name;
        // whose a peko on another computer is, a group does not say.
        handle: who.peko
          ? isYourPeko(e.author)
            ? pekoHandle(you.handle, who.peko.name)
            : null
          : (who.handle ?? null),
        timestamp: e.at,
        text: directory.named(e.text),
        attachments: e.attachments ?? [],
      };
    });
    // `isYourPeko` reads `principals`.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [picked, posts, directory, you.handle, principals]);
  const answerPost = useChannelPost(runtimeId);
  async function answer(text: string, answers: Answers) {
    await answerPost.mutateAsync({ channelId, senderName: null, text, parent: null, answers });
  }
  /** A button in a peko's page: its text, as your reply to that post (runtime ADR-149). */
  function pageSend(msgId: string, text: string) {
    answerPost.mutate({ channelId, senderName: null, text, parent: null, replyTo: msgId });
  }
  const oldestId = useMemo(() => {
    for (const e of shown) {
      if (e.kind === "posted" && e.msg_id) return e.msg_id;
    }
    return null;
  }, [shown]);
  const scrollerRef = useRef<HTMLDivElement | null>(null);
  // Keeps the view on the same message while earlier ones are added above.
  const scrollAnchorRef = useRef<number | null>(null);
  function holdPlace() {
    const el = scrollerRef.current;
    scrollAnchorRef.current = el ? el.scrollHeight - el.scrollTop : null;
  }
  // Earlier messages: this computer's copy first, then (a group joined
  // from another computer) its home's.
  const olderAtHome = !hasEarlier && fromAnotherComputer && !!oldestId && !olderDone;
  const canLoadOlder = hasEarlier || olderAtHome;
  const loadingAnyOlder = loadingEarlier || loadingOlder;
  async function loadOlder() {
    if (loadingAnyOlder) return;
    if (hasEarlier) {
      await loadEarlier(holdPlace);
      return;
    }
    if (!olderAtHome || !oldestId) return;
    setLoadingOlder(true);
    setOlderError(null);
    try {
      const page = await groupHistoryOlder(channelId, oldestId);
      holdPlace();
      setOlder((prev) => [...page.events, ...prev]);
      if (!page.hasMore) setOlderDone(true);
    } catch (err) {
      setOlderError(err instanceof Error ? err.message : String(err));
    } finally {
      setLoadingOlder(false);
    }
  }
  // A quoted message or a search result: go to it, loading back to it if needed.
  const jump = useMessageJump(canLoadOlder, loadOlder);
  // A group's members stand beside its conversation, as you left them.
  // With Chats alongside, a narrow group starts with room for its messages.
  // Opening its roster here leaves the wide layout preference alone.
  const [narrowMembers, setNarrowMembers] = useState(false);
  const [wideMembers, setWideMembers] = useState(() => {
    try {
      return localStorage.getItem(MEMBERS_KEY) !== "closed";
    } catch {
      return true;
    }
  });
  const membersOpen = narrow ? narrowMembers : wideMembers;
  function keepMembers(open: boolean) {
    if (narrow) return setNarrowMembers(open);
    setWideMembers(open);
    try {
      localStorage.setItem(MEMBERS_KEY, open ? "open" : "closed");
    } catch {
      // Private mode: the choice lasts until the app closes.
    }
  }
  // One column on the right at a time: the members, or your peko.
  function toggleMembers() {
    if (!membersOpen || panelOpen) setPanelOpen(false);
    keepMembers(panelOpen ? true : !membersOpen);
  }
  function openPanel() {
    // Beside the chat it takes the members' place; over it, it takes no one's.
    if (!narrow) keepMembers(false);
    setPanelOpen(true);
    // The column is there on the next frame: write in it at once.
    requestAnimationFrame(() => panelInput.current?.focus());
  }
  function togglePanel() {
    if (panelOpen) setPanelOpen(false);
    else openPanel();
  }
  // Cmd/Ctrl+J, beside Cmd/Ctrl+K (jump) and Cmd/Ctrl+F (search).
  const canPanel = !!panelPeko;
  useEffect(() => {
    if (!canPanel) return;
    const onKey = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== "j" || e.defaultPrevented || e.isComposing) return;
      e.preventDefault();
      togglePanel();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
    // `togglePanel` reads what is open now.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [canPanel, panelOpen, membersOpen, narrow]);
  // The group's card and its settings; its menu in Chats opens them too.
  const [profileOpen, setProfileOpen] = useState(false);
  const [settingsOpen, setSettingsOpen] = useState(false);
  // What the group menu asked for waits until the page knows whether you
  // are a member: someone only reading along gets the card.
  const [asked, setAsked] = useState<GroupAction | null>(null);
  useGroupActions(channelId, setAsked);
  const membersKnown = membersData !== undefined;
  useEffect(() => {
    if (!asked || !membersKnown) return;
    setAsked(null);
    // A chat with a person takes one request: your peko beside it.
    if (asked === "peko") {
      if (isMember || person) openPanel();
      return;
    }
    if (person) return;
    if (asked === "profile" || !isMember) setProfileOpen(true);
    else if (asked === "settings") setSettingsOpen(true);
    else if (asked === "invite") setInviteOpen(true);
    else setLeaveOpen(true);
    // `openPanel` is the page's own closure.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [asked, membersKnown, isMember, person]);
  const searchField = (
    <div className="flex shrink-0 items-center gap-2">
      {/* Your peko, beside this chat: its face opens and closes its column.
          The face is plain; a peko reading here is said under the name. */}
      {panelPeko && (
        <button
          type="button"
          onClick={togglePanel}
          aria-pressed={panelOpen}
          aria-label={t("chat.panel.open", { name: pekoTitle(panelPeko) })}
          title={t("chat.panel.open", { name: pekoTitle(panelPeko) })}
          className={`btn-icon ${panelOpen ? "bg-brand-soft" : ""}`}
          data-testid="peko-panel-toggle"
        >
          <PekoAvatar peko={pekoIdentity(panelPeko)} size="ic" />
        </button>
      )}
      <ConversationFiles key={channelId} onJump={jumpTo} messages={files} />
      <ChatSearch
        name={person ? personLabel(person) : (groupName ?? channelId)}
        channelId={channelId}
        runtimeId={runtimeId}
        nameOf={(author) => directory.resolve(author).label}
        onJump={jumpTo}
      />
    </div>
  );
  useLayoutEffect(() => {
    const el = scrollerRef.current;
    if (el && scrollAnchorRef.current !== null) {
      el.scrollTop = el.scrollHeight - scrollAnchorRef.current;
      scrollAnchorRef.current = null;
    }
  }, [shown]);
  // A row keeps its key when earlier ones are added above it: its line in
  // the log, else its place counted from the end.
  function rowKey(i: number): string {
    const id = eventIds?.[i - older.length];
    return id !== undefined ? `l:${id}` : `e:${shown.length - i}`;
  }

  // The newest post stays in view as posts arrive, the composer grows a
  // line or a reply bar opens — unless you have scrolled up to read, when
  // a button brings you back. A conversation opens at its newest post;
  // re-bind when the posts replace the loading state.
  const { atBottom, stick } = useStickToBottom(scrollerRef, [channelId, isLoading, !!eventsError]);
  // Follows the newest post, so earlier ones added above move nothing.
  const newestLine = eventIds?.[eventIds.length - 1] ?? events?.length;
  useEffect(() => {
    const el = scrollerRef.current;
    if (el && atBottom) el.scrollTop = el.scrollHeight;
  }, [newestLine, atBottom]);

  // Computed outside the JSX: the `isChannelForbidden` type guard
  // narrows `eventsError` to `never` in the generic branch.
  const eventsErrorMessage =
    eventsError == null
      ? null
      : eventsError instanceof Error
        ? eventsError.message
        : String(eventsError);

  function handleLeaveConfirm() {
    // You leave the group yourself; your pekos stay.
    leaveMut.mutate(
      { principalName: null },
      {
        onSuccess: () => {
          setLeaveOpen(false);
          navigate({ to: "/channels" });
        },
      },
    );
  }

  return (
    <div ref={pageRef} className="flex h-full flex-col overflow-hidden bg-surface">
      {person ? (
        <PersonChatHeader
          address={person.peer}
          name={personLabel(person)}
          search={searchField}
          sitIn={sitIn}
          onSitIn={openPanel}
        />
      ) : (
        <ChannelHeader
          channelId={channelId}
          runtimeId={runtimeId}
          isMember={isMember}
          onOpenProfile={() => setProfileOpen(true)}
          membersOpen={membersOpen && !panelOpen}
          onToggleMembers={toggleMembers}
          search={searchField}
          sitIn={sitIn}
          onSitIn={openPanel}
        />
      )}

      {/* Under the header: the conversation, and beside it a group's
          members or your peko, never both. `relative`: in a narrow
          window your peko's column lies over the conversation. */}
      <div className="relative flex min-h-0 flex-1">
      {/* `relative`: the composer's drop overlay covers the whole conversation. */}
      <div className="relative flex min-w-0 flex-1 flex-col">

      {/* Runtime ADR-101: a group's board; a DM has none. */}
      {!person && isMember && <BoardPanel channelId={channelId} />}

      <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scrollerRef}
        className="flex-1 overflow-y-auto px-3 py-4"
        data-testid="channel-events"
      >
        {isLoading ? (
          <div data-testid="history-loading" className="flex h-full items-center justify-center text-fg-subtle">
            <ThreadSkeleton />
          </div>
        ) : eventsError ? (
          isChannelForbidden(eventsError) ? (
            <div
              className="mx-auto my-6 max-w-md rounded-xl border border-warn/25 bg-warn-soft px-4 py-3 text-xs text-warn"
              role="alert"
              aria-live="assertive"
              data-testid="channel-events-forbidden"
            >
              <div className="flex items-start gap-2">
                <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
                <div className="flex-1">
                  <p className="font-medium">
                    {t("channel.view.forbiddenTitle")}
                  </p>
                  <p className="mt-1 opacity-80">
                    {t("channel.view.forbiddenBody")}
                  </p>
                </div>
              </div>
            </div>
          ) : (
          <div
            className="mx-auto my-6 max-w-md rounded-xl border border-danger/25 bg-danger-soft px-4 py-3 text-xs text-danger"
            role="alert"
            aria-live="assertive"
            data-testid="channel-events-error"
          >
            <div className="flex items-start gap-2">
              <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" />
              <div className="flex-1">
                <p className="font-medium">{t("channel.view.loadFailed")}</p>
                <p className="mt-1 opacity-80">
                  {eventsErrorMessage}
                </p>
                <button
                  type="button"
                  onClick={() => void refetchEvents()}
                  className="btn-danger btn-xs mt-2 border border-danger/40"
                  data-testid="channel-events-retry"
                >
                  <RefreshCw className="h-3 w-3" />
                  {t("common.retry")}
                </button>
              </div>
            </div>
          </div>
          )
        ) : hasShown ? (
          <>
            {canLoadOlder && (
              <div className="mb-1 flex flex-col items-center gap-1">
                <button
                  type="button"
                  onClick={() => void loadOlder()}
                  disabled={loadingAnyOlder}
                  className="btn-secondary btn-xs rounded-full px-3"
                  data-testid="load-earlier"
                >
                  {loadingAnyOlder && <Loader2 className="h-3 w-3 animate-spin" />}
                  {t("common.loadEarlier")}
                </button>
                {(earlierError ?? olderError) && (
                  <span role="alert" className="text-xs text-danger">
                    {earlierError ?? olderError}
                  </span>
                )}
              </div>
            )}
            <ul className="space-y-0.5">
              {shown.map((e, i) =>
                (e.kind === "posted" && e.react) || (person && e.kind !== "posted") ? null : (
                  <li
                    key={rowKey(i)}
                    data-testid="channel-event-row"
                    data-msg-id={e.kind === "posted" ? e.msg_id : undefined}
                  >
                    {e.kind === "posted" && <DayDivider at={e.at} previous={previousDates[i]} />}
                    <ChannelEventRow
                      event={e}
                      people={personNames}
                      channelId={channelId}
                      card={cardStates[i]}
                      onAnswer={canPost ? answer : undefined}
                      reactions={e.kind === "posted" && e.msg_id ? reactions.get(e.msg_id) : undefined}
                      quote={quoteAt(i)}
                      continued={continued[i]}
                      waitingFor={
                        person && e.kind === "posted" && e.msg_id && waitingIds.has(e.msg_id)
                          ? personLabel(person)
                          : undefined
                      }
                      onJumpToQuote={
                        e.kind === "posted" && e.reply_to ? () => jumpTo(e.reply_to!) : undefined
                      }
                      onReply={
                        canPost && e.kind === "posted" && e.msg_id && !e.board
                          ? () =>
                              setReplying({
                                msgId: e.msg_id!,
                                author: directory.resolve(e.author).label,
                                text: e.text,
                              })
                          : undefined
                      }
                      onPageSend={
                        canPost && e.kind === "posted" && e.msg_id && !e.board
                          ? (text) => pageSend(e.msg_id!, text)
                          : undefined
                      }
                      onReact={
                        canPost && e.kind === "posted" && e.msg_id && !e.board
                          ? (emoji, remove) => void react(e.msg_id!, emoji, remove)
                          : undefined
                      }
                      onForward={
                        e.kind === "posted" && e.msg_id && !e.board
                          ? () => picking.forwardOne(e.msg_id!)
                          : undefined
                      }
                      onSelect={
                        e.kind === "posted" && e.msg_id && !e.board
                          ? () => picking.toggle(e.msg_id!)
                          : undefined
                      }
                      notes={e.kind === "posted" ? notes.on(e.msg_id) : undefined}
                      onRemoveNote={canPost ? notes.remove : undefined}
                      onNote={
                        canPost && e.kind === "posted" && e.msg_id && !e.board
                          ? (text) => notes.add(e.msg_id!, text)
                          : undefined
                      }
                      onAsk={
                        panelPeko && e.kind === "posted" && e.msg_id && !e.board
                          ? () => {
                              setReference({
                                msgId: e.msg_id!,
                                author: directory.resolve(e.author).label,
                                text: directory.named(e.text),
                              });
                              openPanel();
                            }
                          : undefined
                      }
                      askLabel={panelPeko ? t("chat.ask.one", { name: pekoTitle(panelPeko) }) : undefined}
                      asked={
                        askedOn && e.kind === "posted" && e.msg_id === askedOn.msgId
                          ? {
                              name: askedOn.title,
                              onOpenChat: () =>
                                void navigate({ to: "/chat/$pekoName", params: { pekoName: askedOn.name } }),
                              onDone: () => setAskedOn(null),
                            }
                          : undefined
                      }
                      selecting={picking.picking}
                      selection={
                        picked && e.kind === "posted" && e.msg_id && !e.board
                          ? { picked: picked.has(e.msg_id), onToggle: () => picking.toggle(e.msg_id!) }
                          : undefined
                      }
                    />
                  </li>
                ),
              )}
            </ul>
          </>
        ) : person ? (
          // An empty chat with a person reads as one with a peko does.
          <div
            className="flex h-full flex-col items-center justify-center text-fg-subtle"
            data-testid="channel-events-empty"
          >
            <MessageCircle className="h-6 w-6" />
            <p className="mt-2 text-sm">{t("chat.begin")}</p>
          </div>
        ) : (
          <div
            className="mx-auto my-12 max-w-md text-center"
            data-testid="channel-events-empty"
          >
            <div className="mb-2 text-sm text-fg-muted">
              {t("channel.view.empty")}
            </div>
            {detail?.name && (
              <div className="text-xs text-fg-subtle">
                <Trans
                  i18nKey="channel.view.beFirst"
                  values={{ name: detail.name }}
                  components={{ strong: <strong /> }}
                />
              </div>
            )}
            {!isMember && (
              <div className="mt-3 text-xs text-fg-subtle">
                {t("channel.view.askInvite")}
              </div>
            )}
          </div>
        )}
      </div>
      {!atBottom && hasShown && <JumpToLatest onClick={() => stick(true)} />}
      </div>

      {person?.waiting && (
        <div
          className="border-t border-line bg-surface-raised px-5 py-2 text-xs text-fg-subtle"
          data-testid="person-dm-waiting"
        >
          {t("channel.view.waitingAccept", { name: personLabel(person) })}
        </div>
      )}
      {picking.note && (
        <p
          role="status"
          data-testid="export-note"
          className={`break-all px-4 text-xs ${picking.note.failed ? "text-danger" : "text-fg-muted"}`}
        >
          {picking.note.text}
        </p>
      )}
      {picking.picking ? (
        <div className="bg-surface px-4 pb-4 pt-2">
          <SelectionBar
            count={pickedMessages.length}
            exporting={picking.exporting}
            onExport={() =>
              void picking.exportMessages(pickedMessages, { name: conversation, group: !person })
            }
            onForward={picking.openForward}
            onCancel={picking.cancel}
          />
        </div>
      ) : isMember || person ? (
        <>
          {reactError && <p className="px-4 text-xs text-danger">{reactError}</p>}
          {/* Runtime ADR-128: posts to one of your pekos held by its wake limit. */}
          {!person && <HeldWakes channelId={channelId} />}
          <ChannelComposer
            channelId={channelId}
            channelName={person ? personLabel(person) : groupName}
            runtimeId={runtimeId}
            withPerson={!!person}
            replying={replying}
            onReplyDone={() => setReplying(null)}
            onSent={() => stick()}
            typeArea={scrollerRef}
          />
        </>
      ) : (
        <div
          className="m-4 mt-2 rounded-xl border border-line bg-surface-raised px-4 py-3 text-center text-xs text-fg-muted"
          data-testid="channel-composer-no-sender"
        >
          {t("channel.view.readOnly")}
        </div>
      )}

      <ForwardModal
        open={picking.forwardOpen}
        messages={pickedMessages}
        from={{
          key: conversationKey({ kind: "channel", channelId }),
          label: conversation,
          group: !person,
        }}
        onCancel={picking.closeForward}
        onForwarded={picking.forwarded}
      />

      <ChannelInviteModal
        open={inviteOpen && !!liveInfo?.group?.homeHere}
        owner={liveInfo?.group?.owner}
        channel={channelId}
        detail={detail ?? null}
        members={membersData ?? null}
        onClose={() => setInviteOpen(false)}
      />

      <GroupProfileModal
        open={profileOpen}
        channelId={channelId}
        runtimeId={runtimeId}
        isMember={isMember}
        onClose={() => setProfileOpen(false)}
        onSettings={
          isMember
            ? () => {
                setProfileOpen(false);
                setSettingsOpen(true);
              }
            : undefined
        }
      />
      <GroupSettingsModal
        open={settingsOpen}
        channelId={channelId}
        runtimeId={runtimeId}
        onClose={() => setSettingsOpen(false)}
        onInvite={() => setInviteOpen(true)}
        onLeave={() => setLeaveOpen(true)}
      />

      <ChannelLeaveConfirmModal
        open={leaveOpen}
        channelId={channelId}
        channelName={groupName}
        // You leave as yourself; the creator is one of your pekos.
        isCreator={false}
        onConfirm={handleLeaveConfirm}
        onCancel={() => setLeaveOpen(false)}
      />

      {inviteToast && (
        <ChannelInviteToast
          item={inviteToast}
          runtimeId={runtimeId}
          pendingCount={inviteToastQueue.pendingCount}
          onDismiss={inviteToastQueue.dismiss}
        />
      )}
      </div>
      {panelOpen && panelPeko && (
        <PekoPanel
          channelId={channelId}
          person={person ? personLabel(person) : undefined}
          members={membersData?.members ?? []}
          peko={panelPeko}
          pekos={beside.pekos}
          sitIn={sitIn}
          reference={reference}
          onDropReference={() => setReference(null)}
          onAsked={(msgId, peko) => setAskedOn({ msgId, ...peko })}
          onClose={() => setPanelOpen(false)}
          overlay={narrow}
          inputRef={panelInput}
        />
      )}
      {!person && membersOpen && !panelOpen && (
        <aside
          aria-label={t("channel.header.hideMembers")}
          className="w-72 shrink-0 overflow-y-auto border-l border-line bg-surface-raised"
          data-testid="channel-members"
        >
          <MemberList channelId={channelId} runtimeId={runtimeId} />
        </aside>
      )}
      </div>
    </div>
  );
}