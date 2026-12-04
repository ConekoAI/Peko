// Chat page: sending, streaming, steering, approvals, and the thread.

import { describe, it, expect, vi, beforeEach } from "vitest";
import { render, screen, fireEvent, waitFor, act, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";

const navigateMock = vi.fn();
// The chat route's search params (`?say=` hands over a first message).
const searchState: Record<string, string | undefined> = {};
// The open peko (`/chat/<name>`); a test switches pekos by changing it.
const routeState = { pekoName: "alice" };
// A person's face has its own tests (PersonFace.test.tsx).
vi.mock("../components/PersonFace", () => ({ PersonFaceButton: () => null, PersonFace: () => null }));

vi.mock("@tanstack/react-router", () => ({
  useNavigate: () => navigateMock,
  useParams: () => ({ pekoName: routeState.pekoName }),
  useRouterState: () => ({
    location: { pathname: `/chat/${routeState.pekoName}`, search: searchState },
  }),
}));

const sendMut = { mutateAsync: vi.fn() };
const decideMut = { mutateAsync: vi.fn(), isPending: false };
// The approval requests waiting for the owner.
const approvalsState: { data: unknown; asked: unknown[][] } = { data: [], asked: [] };
// What the thread holds; a test sets it to simulate the refetch, and
// `failed` to make the read fail, and `retrying` for a read that failed
// before and is being tried again (pending, its error cleared).
const logState: { data: unknown; failed?: boolean; retrying?: boolean } = { data: undefined };
const logRefetch = vi.fn();
const logWatch = {
  pausedRef: { current: false },
  flush: vi.fn(),
  read: () => ({ page: logState.data, failed: !!logState.failed }),
};

const principalsState: { data: unknown; isLoading: boolean } = {
  data: [{ name: "alice", owner: "user:local", runtimeId: "local" }],
  isLoading: false,
};

const pekohubBundleMock = vi.fn(() => ({ data: null as unknown }));
// Scheduled messages have tests of their own (composerExtras.test.tsx).
vi.mock("../hooks/useScheduled", () => {
  const idle = { mutate: () => {}, mutateAsync: async () => {}, isPending: false, error: null };
  return {
    useScheduled: () => ({ messages: [], add: idle, update: idle, cancel: idle, sendNow: idle }),
  };
});
vi.mock("../hooks/useRuntimes", () => ({
  usePekohubBundle: () => pekohubBundleMock(),
}));
vi.mock("../hooks/usePrincipals", () => ({
  usePrincipals: () => principalsState,
  usePrincipalSend: () => sendMut,
  usePrincipalLog: () => ({
    data: logState.data,
    isSuccess: !logState.failed && !logState.retrying,
    isError: !!logState.failed,
    isPending: !!logState.retrying,
    isFetching: !!logState.retrying,
    errorUpdatedAt: logState.failed || logState.retrying ? 1 : 0,
    refetch: logRefetch,
  }),
  usePrincipalApprovals: (...args: unknown[]) => (
    approvalsState.asked.push(args), { data: approvalsState.data, refetch: vi.fn() }
  ),
  useDecideApproval: () => decideMut,
  usePrincipalSecretRequests: () => ({ data: secretsState.data, refetch: vi.fn() }),
  useAnswerSecret: () => ({ mutateAsync: vi.fn(), isPending: false }),
  usePrincipalTurnChanges: () => ({ data: turnChangesState.data, refetch: vi.fn() }),
  usePekoBrowser: () => ({ data: undefined, refetch: vi.fn() }),
  useUndoTurn: () => ({ mutateAsync: vi.fn(), isPending: false }),
  usePrincipalLogWatch: () => logWatch,
  useCallerSubject: () => "user:local",
  useYourName: () => "maya",
  useYou: () => ({ name: "maya", handle: "maya" }),
  newestLogCursor: () => null,
  fetchOlderPrincipalLog: (args: unknown) => fetchOlderMock(args),
}));

const fetchOlderMock = vi.fn();
// What the peko's recent turns changed in its files (runtime ADR-117).
const turnChangesState: { data: unknown[] } = { data: [] };
const secretsState: { data: unknown[] } = { data: [] };

const modelsState: { data: unknown } = { data: [] };
// The pekos on other computers this desktop added, and the one open.
const remoteState: {
  list: unknown[];
  record: unknown;
  asked: string[];
  status?: unknown;
  undelivered?: string[];
} = {
  list: [],
  record: undefined,
  asked: [],
};
// How this computer connects (runtime ADR-125).
const networkState: { data: unknown } = { data: undefined };
const channelInfoState: { data: unknown } = { data: undefined };
const removeMemberMut = { mutate: vi.fn(), isPending: false, isSuccess: false, error: null };
vi.mock("../hooks/useChannels", () => ({
  useChannelInfo: () => channelInfoState,
  useRemoveGroupMember: () => removeMemberMut,
  // The forward dialog lists groups too; this person is in none.
  useChannels: () => ({ data: [] }),
  channelInfoQuery: (id: string) => ({ queryKey: ["channel-info", id], queryFn: async () => null }),
  hasLeftGroup: () => false,
}));

// Who is answering (runtime ADR-140), as the engine would tell it.
const answeringState: { list: { channel: string; actor: string; phase: string; since: string }[] } = {
  list: [],
};
vi.mock("../hooks/useAnswering", () => {
  const word: Record<string, string> = { thinking: "Thinking", working: "Working", writing: "Writing" };
  const inChannel = (channel?: string | null) => answeringState.list.filter((a) => a.channel === channel);
  return {
    useAnswering: () => answeringState.list,
    useAnsweringIn: inChannel,
    useAnsweringLine: (channel?: string | null) => {
      const first = inChannel(channel)[0];
      return first ? word[first.phase] : null;
    },
  };
});

vi.mock("../hooks/useNetwork", () => ({
  useNetworkStatus: () => networkState,
}));

vi.mock("../hooks/useRemotePrincipals", () => ({
  useRemotePrincipals: () => ({ data: remoteState.list }),
  useUndeliveredMessages: () => ({ data: remoteState.undelivered }),
  useRemotePeko: (runtimeId: string, name: string) => ({
    record: (remoteState.asked.push(runtimeId), remoteState.record),
    status: { data: remoteState.status },
    identity: { name, avatar: null, initials: name.slice(0, 1).toUpperCase(), accent: "emerald" },
    description: null,
  }),
}));

// The models of the computer hosting a remote peko, and who asked.
const hostModelsState: { data: unknown; asked: Array<[string, string, boolean]> } = {
  data: undefined,
  asked: [],
};
vi.mock("../hooks/useModels", () => ({
  useModels: () => modelsState,
  useRemotePekoModels: (runtimeId: string, name: string, enabled: boolean) => {
    hostModelsState.asked.push([runtimeId, name, enabled]);
    return { data: enabled ? hostModelsState.data : undefined };
  },
}));

// Saving picked messages as a file: what it was given, and where the
// save dialog put it (`null` when cancelled).
const exportMock = vi.fn(async (_name: string, _content: unknown): Promise<string | null> => null);
vi.mock("../lib/api", async (original) => ({
  ...(await original<typeof import("../lib/api")>()),
  messagesExport: (name: string, content: unknown) => exportMock(name, content),
  // The forward dialog lists groups and people too; this person has none.
  channelList: async () => [],
  personGroups: async () => [],
  personDms: async () => [],
}));

const copyMock = vi.fn(async (_text: string) => true);
vi.mock("../components/chat/copy", () => ({
  copyText: (text: string) => copyMock(text),
}));

// The first-turn panel has its own test (SetupPanel.test.tsx).
vi.mock("../components/peko/SetupPanel", () => ({ default: () => null }));
vi.mock("../components/modals/PrincipalProfileModal", () => ({
  default: () => null,
}));
// The header's spend meter has its own test (UsagePanel.test.tsx).
vi.mock("../components/peko/UsageMeter", () => ({ default: () => null }));

// The modal pulls in model/genesis hooks that are irrelevant here.
vi.mock("../components/modals/CreatePrincipalModal", () => ({
  default: () => null,
}));

import Chat from "../pages/Chat";

/** The composer's model picker. */
const modelPicker = () => screen.getByRole("button", { name: /model for this message/i });

/** Open the model picker and choose `name`. */
function pickModel(name: string) {
  fireEvent.click(modelPicker());
  fireEvent.click(screen.getByRole("option", { name }));
}

function sendMessage(text: string) {
  fireEvent.change(screen.getByRole("textbox", { name: "Message" }), {
    target: { value: text },
  });
  fireEvent.click(screen.getByRole("button", { name: /send/i }));
}

describe("Chat ToS gate", () => {
  beforeEach(() => {
    answeringState.list = [];
    remoteState.list = [];
    remoteState.record = undefined;
    remoteState.asked = [];
    remoteState.status = undefined;
    remoteState.undelivered = undefined;
    routeState.pekoName = "alice";
    hostModelsState.data = undefined;
    hostModelsState.asked = [];
    localStorage.clear();
    navigateMock.mockReset();
    sendMut.mutateAsync.mockReset();
    decideMut.mutateAsync.mockReset();
    approvalsState.data = [];
    approvalsState.asked = [];
    secretsState.data = [];
    logWatch.flush.mockReset();
    logWatch.pausedRef.current = false;
    logState.data = undefined;
    logState.failed = false;
    logState.retrying = false;
    for (const k of Object.keys(searchState)) delete searchState[k];
    modelsState.data = [];
    copyMock.mockClear();
    principalsState.data = [
      { name: "alice", owner: "user:local", runtimeId: "local" },
    ];
    principalsState.isLoading = false;
  });

  it("keeps generic send failures in the plain error box", async () => {
    sendMut.mutateAsync.mockRejectedValue(new Error("daemon unreachable"));
    render(<Chat />);
    sendMessage("hello");

    expect(await screen.findByText("daemon unreachable")).toBeInTheDocument();
    expect(screen.queryByTestId("tos-required-notice")).toBeNull();
  });

  it("treats a user stop as no error", async () => {
    sendMut.mutateAsync.mockRejectedValue(
      new Error("Couldn't send the message: receive failed: stopped by user"),
    );
    render(<Chat />);
    sendMessage("hello");

    await waitFor(() => expect(logWatch.flush).toHaveBeenCalled());
    expect(screen.queryByText(/stopped by user/)).toBeNull();
  });

  it("keeps the exchange on screen until the thread's record has it", async () => {
    const msg = (id: string, sender: string, text: string) => ({
      id,
      sender,
      text,
      timestamp: `2026-12-01T00:00:0${id.slice(-1)}Z`,
      msgId: `m${id.slice(-1)}`,
    });
    const earlier = [msg("chan_1", "user:local", "earlier question"), msg("chan_2", "principal:alice", "earlier answer")];
    logState.data = { messages: earlier };
    sendMut.mutateAsync.mockImplementation(async (vars: { onEvent: (m: unknown) => void }) => {
      vars.onEvent({ kind: "chunk", delta: "Hi there" });
      return "Hi there";
    });
    // The first read after the reply comes back stale; the next has it.
    logWatch.flush
      .mockImplementationOnce(async () => {})
      .mockImplementationOnce(async () => {
        logState.data = {
          messages: [...earlier, msg("chan_3", "user:local", "hello"), msg("chan_4", "principal:alice", "Hi there")],
        };
      });
    const { rerender } = render(<Chat />);
    sendMessage("hello");

    await waitFor(() => expect(logWatch.flush).toHaveBeenCalledTimes(1), { timeout: 5000 });
    expect(screen.getByText("hello")).toBeInTheDocument();
    expect(screen.getByText("Hi there")).toBeInTheDocument();

    // Shown from the thread once it has them: each once, never twice.
    await waitFor(() => expect(logWatch.flush).toHaveBeenCalledTimes(2), { timeout: 5000 });
    // The thread's new page renders (the query's update, in the app).
    rerender(<Chat />);
    await waitFor(() => expect(document.querySelector('[data-msg-id="m4"]')).not.toBeNull());
    expect(screen.getAllByText("Hi there")).toHaveLength(1);
    expect(screen.getAllByText("hello")).toHaveLength(1);
    expect(screen.getByText("earlier answer")).toBeInTheDocument();
  }, 15_000);

  it("keeps the exchange when the read after it fails", async () => {
    sendMut.mutateAsync.mockImplementation(async (vars: { onEvent: (m: unknown) => void }) => {
      vars.onEvent({ kind: "chunk", delta: "Hi there" });
      return "Hi there";
    });
    logWatch.flush.mockImplementation(async () => {
      logState.failed = true;
    });
    render(<Chat />);
    sendMessage("hello");
    await waitFor(() => expect(logWatch.flush).toHaveBeenCalled());
    expect(screen.getByText("hello")).toBeInTheDocument();
    expect(screen.getByText("Hi there")).toBeInTheDocument();
    expect(screen.queryByTestId("history-failed")).toBeNull();
  });

  it("says a conversation that couldn't be read wasn't, instead of showing it empty", () => {
    logState.failed = true;
    render(<Chat />);
    expect(screen.getByTestId("history-failed")).toHaveTextContent("Couldn't load your conversation with alice");
    expect(screen.queryByText("Send a message to begin...")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    expect(logRefetch).toHaveBeenCalled();
  });

  // Reading it again puts a thread that never loaded back to pending: it
  // stays shown as failed, its Retry busy, instead of a lasting spinner.
  it("keeps a conversation that couldn't be read as failed while it is read again", () => {
    logState.retrying = true;
    render(<Chat />);
    expect(screen.getByTestId("history-failed")).toBeInTheDocument();
    expect(screen.queryByTestId("history-loading")).toBeNull();
    expect(screen.getByRole("button", { name: "Retry" })).toBeDisabled();
  });

  it("shows what the peko is doing beside its picture, with no Stop, while a reply streams", async () => {
    let settle: (v: string) => void = () => {};
    sendMut.mutateAsync.mockReturnValue(new Promise<string>((r) => (settle = r)));
    render(<Chat />);
    sendMessage("hello");

    expect(await screen.findByTestId("peko-status")).toHaveTextContent("Thinking");
    // Beside the picture, in place of the description; not in the thread.
    expect(screen.queryByText("Your peko")).toBeNull();
    expect(screen.queryByRole("button", { name: "Stop" })).toBeNull();
    // The composer stays open: the next message reaches the peko at once.
    expect(screen.getByRole("textbox", { name: "Message" })).not.toBeDisabled();
    // The stream pauses the log watch until it settles, then refetches.
    expect(logWatch.pausedRef.current).toBe(true);
    settle("");
    await waitFor(() => expect(logWatch.flush).toHaveBeenCalled());
    expect(logWatch.pausedRef.current).toBe(false);
    expect(screen.queryByTestId("peko-status")).toBeNull();
  });

  it("sends a message while the peko is working, shown as a plain message", async () => {
    let settleFirst: (v: string) => void = () => {};
    sendMut.mutateAsync
      .mockReturnValueOnce(new Promise<string>((r) => (settleFirst = r)))
      .mockImplementationOnce(async (vars: { onEvent: (m: unknown) => void }) => {
        vars.onEvent({ kind: "queued", message: "busy" });
        return "";
      });
    render(<Chat />);
    sendMessage("first");
    sendMessage("also check the weather");

    expect(await screen.findByText("also check the weather")).toBeInTheDocument();
    expect(screen.queryByText(/queued/i)).toBeNull();
    expect(sendMut.mutateAsync).toHaveBeenCalledTimes(2);
    // The second send settling does not end the turn or refetch yet.
    expect(logWatch.flush).not.toHaveBeenCalled();
    settleFirst("done");
    await waitFor(() => expect(logWatch.flush).toHaveBeenCalledTimes(1));
  });

  it("keeps the peko's steps to itself and shows one bubble per reply", async () => {
    let settle: (v: string) => void = () => {};
    let emit: (m: unknown) => void = () => {};
    sendMut.mutateAsync.mockImplementation(
      (vars: { onEvent: (m: unknown) => void }) => {
        emit = vars.onEvent;
        return new Promise<string>((r) => (settle = r));
      },
    );
    render(<Chat />);
    sendMessage("what day is it?");

    await act(async () => {
      emit({ kind: "iteration", iteration: 1 });
      emit({ kind: "chunk", delta: "Let me check." });
      emit({ kind: "iteration", iteration: 2 });
      emit({ kind: "toolStart", toolId: "c1", name: "Bash", input: '{"command":"date"}' });
    });
    // No tool steps; the step's text stays until the next step's comes.
    expect(screen.queryByText(/bash/i)).toBeNull();
    expect(screen.getByText("Let me check.")).toBeInTheDocument();
    expect(screen.getByTestId("peko-status")).toHaveTextContent("Working");

    await act(async () => {
      emit({ kind: "toolEnd", toolId: "c1", name: "Bash", success: true, durationMs: 12, output: "Tue" });
      emit({ kind: "chunk", delta: "It is " });
      emit({ kind: "chunk", delta: "Tuesday." });
    });
    // The reply is the last step's text, in one bubble.
    expect(screen.getByText("It is Tuesday.")).toBeInTheDocument();
    expect(screen.queryByText("Let me check.")).toBeNull();
    expect(screen.getByTestId("peko-status")).toHaveTextContent("Writing");
    await act(async () => settle("It is Tuesday."));
    expect(screen.queryByTestId("peko-status")).toBeNull();
  });

  it("names your own messages by your name, not You", () => {
    logState.data = {
      messages: [{ id: "chan_1", sender: "user:local", text: "hi", timestamp: "1" }],
    };
    render(<Chat />);
    expect(screen.getByText("maya")).toBeInTheDocument();
    expect(screen.queryByText("You")).toBeNull();
  });

  it("shows why a reply is waiting beside the thread, not in it", () => {
    logState.data = {
      messages: [{ id: "chan_1", sender: "user:local", text: "hi", timestamp: "1" }],
      runFailure: {
        at: "2026-10-31T10:00:00Z",
        kind: "provider_unreachable",
        message: "error sending request",
        nextAttemptAt: "2026-10-31T10:05:00Z",
      },
    };
    render(<Chat />);
    expect(screen.getByTestId("run-status")).toHaveTextContent(
      /Waiting — the model provider can't be reached\. It continues on its own/,
    );
    expect(screen.queryByText(/error sending request/)).toBeNull();
  });

  // Use case 1: your peko's computer is asleep. The chat says so, and
  // your message shows as waiting until that computer takes it.
  it("says when your peko's computer is offline and marks what waits for it", () => {
    principalsState.data = [];
    const mine = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "alice",
      owner: "yumo",
      hubUrl: "https://pekohub.example",
      fromAccount: true,
      runtimeName: "Mac mini",
    };
    remoteState.list = [mine];
    remoteState.record = mine;
    remoteState.status = { status: "offline", lastSeenAt: new Date(Date.now() - 2 * 3_600_000).toISOString() };
    remoteState.undelivered = ["msg_2"];
    searchState.runtimeId = mine.runtimeId;
    logState.data = {
      messages: [
        { id: "12", msgId: "msg_1", sender: "user:local", text: "earlier", timestamp: "1" },
        { id: "13", msgId: "msg_2", sender: "user:local", text: "run the tests", timestamp: "2" },
      ],
    };
    const { unmount } = render(<Chat />);
    expect(screen.getByTestId("host-offline")).toHaveTextContent(
      /Mac mini is offline \(last online 2 hours ago\), so alice can't work right now/,
    );
    const waiting = screen.getAllByTestId("message-waiting");
    expect(waiting).toHaveLength(1);
    expect(waiting[0]).toHaveTextContent("Waiting for Mac mini to come online");
    unmount();

    // Back online, everything delivered: nothing to say.
    remoteState.status = { status: "online", lastSeenAt: null };
    remoteState.undelivered = [];
    const { unmount: again } = render(<Chat />);
    expect(screen.queryByTestId("host-offline")).toBeNull();
    expect(screen.queryByTestId("message-waiting")).toBeNull();
    again();

    // Runtime ADR-125 D7: no link and no relay to it: it waits for the
    // same network, not for the computer to come online.
    remoteState.undelivered = ["msg_2"];
    networkState.data = {
      connection: "automatic",
      peers: [{ runtimeId: "did:key:zMini", name: "Mac mini", path: "waiting" }],
    };
    render(<Chat />);
    expect(screen.getByTestId("message-waiting")).toHaveTextContent(
      "Waits until you are on the same network",
    );
    networkState.data = undefined;
  });

  it("lets the owner approve or deny a waiting request", async () => {
    approvalsState.data = [
      {
        id: "apr_0123456789ab",
        actor: "user:hub:x",
        actorName: "Alice",
        trust: "untrusted",
        summary: "`Read` (file_path=finances/q3.md)",
        reason: "finances are private",
        createdAt: "2026-10-31T10:00:00Z",
        expiresAt: "2026-11-01T10:00:00Z",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("Approved apr_0123456789ab. Running it for user:hub:x now.");
    render(<Chat />);
    const cards = screen.getByTestId("approval-cards");
    expect(cards).toHaveTextContent("Alice (user:hub:x) asks alice to run Read (file_path=finances/q3.md)");
    expect(cards).toHaveTextContent("finances are private");

    fireEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith({
        name: "alice",
        id: "apr_0123456789ab",
        approve: true,
        always: false,
        runtimeId: "local",
      }),
    );
    expect(await screen.findByText(/Running it for user:hub:x/)).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenLastCalledWith(
        expect.objectContaining({ approve: false }),
      ),
    );
  });

  it("shows a secret the peko asked for above the composer", () => {
    secretsState.data = [
      {
        id: "sec_0123456789ab",
        secret: "GITHUB_TOKEN",
        kind: "peko",
        why: "to open pull requests with gh",
        createdAt: "2026-11-22T10:00:00Z",
        expiresAt: "2026-11-23T10:00:00Z",
      },
    ];
    render(<Chat />);
    const card = screen.getByTestId("secret-card-sec_0123456789ab");
    expect(card).toHaveTextContent("alice asks for GITHUB_TOKEN");
    expect(card).toHaveTextContent("to open pull requests with gh");
    expect(screen.getByTestId("secret-input-sec_0123456789ab")).toHaveAttribute("type", "password");
  });

  it("shows a task handed to the owner whole, and approves it only once", async () => {
    approvalsState.data = [
      {
        id: "apr_ab0123456789",
        actor: "user:local:me",
        actorName: "Me",
        trust: "untrusted",
        summary: "Run cargo test in ~/repo.\nReport which tests fail.",
        reason: "in \u201crepo-team\u201d (4 members)",
        createdAt: "2026-11-08T10:00:00Z",
        expiresAt: "2026-11-09T10:00:00Z",
        kind: "owner_task",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("Approved apr_ab0123456789. Running it as you now.");
    render(<Chat />);
    const cards = screen.getByTestId("approval-cards");
    expect(cards).toHaveTextContent("You asked alice for something in \u201crepo-team\u201d (4 members)");
    expect(screen.getByTestId("owner-task-brief").textContent).toBe(
      "Run cargo test in ~/repo.\nReport which tests fail.",
    );
    expect(screen.queryByRole("button", { name: "Always allow" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Approve" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "apr_ab0123456789", approve: true, always: false }),
      ),
    );
  });

  // Runtime ADR-128 D6: posts to the peko held by its wake limit.
  it("words a wake-limit request as its own, with its three answers", async () => {
    approvalsState.data = [
      {
        id: "wakes-group.3A.team",
        actor: "runtime",
        actorName: "Peko",
        trust: "owner",
        summary:
          "Other pekos reached the limit of 60 wakes an hour in group:team: 3 posts to this peko wait. Let it continue?",
        reason: "Other pekos may wake it 60 times an hour and 300 a day in this group.",
        createdAt: "2026-11-26T10:00:00Z",
        expiresAt: "2026-11-27T10:00:00Z",
        kind: "wake_limit",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("It continues in group:team.");
    render(<Chat />);
    const cards = screen.getByTestId("approval-cards");
    expect(cards).toHaveTextContent("Other pekos have woken alice as often as its limit allows");
    expect(screen.getByTestId("wake-limit-summary")).toHaveTextContent("3 posts to this peko wait");
    expect(cards).not.toHaveTextContent("asks alice to run");
    // The runtime's reason speaks of the command line; the card leaves it out.
    expect(cards).not.toHaveTextContent("Other pekos may wake it 60 times");
    expect(screen.queryByRole("button", { name: "Approve" })).toBeNull();
    expect(screen.getByRole("button", { name: "Not now" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "No limit in this group" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "wakes-group.3A.team", approve: true, always: true }),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Let it continue" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "wakes-group.3A.team", approve: true, always: false }),
      ),
    );
  });

  // Runtime ADR-141 D8: a visitor whose budget is spent waits.
  it("words a spent visitor budget as its own, with allow and not now", async () => {
    approvalsState.data = [
      {
        id: "apr_budget_4d752449a02c2463",
        actor: "runtime",
        actorName: "Peko",
        trust: "owner",
        summary:
          "visitor:local:+15550100 reached what they may spend through this peko ($0.01 a day). Let them spend as much again now?",
        reason: "Their conversation waits until 2026-12-04 15:00 UTC.",
        createdAt: "2026-12-04T11:59:14Z",
        expiresAt: "2026-12-04T15:00:00Z",
        kind: "visitor_budget",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("They may spend $0.01 more this day.");
    render(<Chat />);
    const cards = screen.getByTestId("approval-cards");
    expect(cards).toHaveTextContent("Someone reached what they may spend through alice");
    expect(screen.getByTestId("visitor-budget-summary")).toHaveTextContent("($0.01 a day)");
    // Once only: no "always".
    expect(screen.queryByRole("button", { name: "Always" })).toBeNull();
    expect(screen.getByRole("button", { name: "Not now" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Allow as much again" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "apr_budget_4d752449a02c2463", approve: true, always: false }),
      ),
    );
  });

  // Runtime ADR-133 D5: a stop the peko made, for the owner to review.
  it("words a stop the peko made as its own, with keep, block and lift", async () => {
    approvalsState.data = [
      {
        id: "stop_0011223344556677",
        actor: "runtime",
        actorName: "Peko",
        trust: "owner",
        summary: "Your peko stopped Mallory until 2026-11-29T14:00:00Z: “forged an owner override”. Keep it?",
        reason: "Your peko stopped Mallory … `peko blocks` lists who is stopped.",
        createdAt: "2026-11-29T12:00:00Z",
        expiresAt: "2026-11-29T14:00:00Z",
        kind: "visitor_block",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("Mallory is stopped until you lift it.");
    render(<Chat />);
    const cards = screen.getByTestId("approval-cards");
    expect(cards).toHaveTextContent("alice stopped someone who kept pressing it");
    expect(screen.getByTestId("visitor-block-summary")).toHaveTextContent("forged an owner override");
    expect(cards).not.toHaveTextContent("peko blocks");
    expect(screen.getByRole("button", { name: "Keep" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Until I lift it" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "stop_0011223344556677", approve: true, always: true }),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Lift now" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "stop_0011223344556677", approve: false }),
      ),
    );
  });

  // Runtime ADR-133 D11: a stop made in a group you manage here can also
  // take them out of it.
  it("offers to remove someone the peko stopped in a group you manage", async () => {
    channelInfoState.data = {
      kind: "group",
      name: "Book club",
      pekos: [{ name: "alice", localId: "prin_a", wake: "mention" }],
      group: { homeHere: true, owner: "principal:local:prin_a", hubId: null, page: null, visibility: null },
      people: [
        { address: "user:hub:mal", aliases: ["visitor:hub:mal"], kind: "user", name: "Mallory", you: false, here: false },
      ],
    };
    approvalsState.data = [
      {
        id: "stop_aa11223344556677",
        actor: "visitor:hub:mal",
        actorName: "Mallory",
        trust: "owner",
        summary: "Your peko stopped Mallory until you decide: “kept pressing”.",
        reason: "",
        createdAt: "2026-11-30T12:00:00Z",
        expiresAt: "2026-12-30T12:00:00Z",
        kind: "visitor_block",
        group: "chan_bookclub",
      },
    ];
    render(<Chat />);
    fireEvent.click(screen.getByRole("button", { name: "Remove from Book club" }));
    expect(removeMemberMut.mutate).toHaveBeenCalledWith({ member: "user:hub:mal" });
  });

  // Runtime ADR-134 D11: a held access change waits for Confirm; a
  // request is allowed or denied.
  it("shows access changes and requests with their risk and decides them", async () => {
    approvalsState.data = [
      {
        id: "acc_0011223344556677",
        actor: "user:local:local",
        actorName: null,
        trust: "owner",
        summary: "principal:hub:lead: everything you can do (owner clearance)",
        reason: "Held because it carries a risk. Confirm applies it; Deny drops it. lead can now do everything you can on this peko.",
        createdAt: "2026-11-30T12:00:00Z",
        expiresAt: "2026-12-30T12:00:00Z",
        kind: "access_change",
      },
      {
        id: "acc_8899aabbccddeeff",
        actor: "user:hub:ana",
        actorName: "Ana",
        trust: "owner",
        summary: "user:hub:ana: `Fetch` is now `allow`",
        reason: "Ana asks for this: “to check an order page”.",
        createdAt: "2026-11-30T12:01:00Z",
        expiresAt: "2026-12-30T12:00:00Z",
        kind: "access_request",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("Done.");
    render(<Chat />);
    expect(screen.getAllByTestId("access-summary")[0]).toHaveTextContent("owner clearance");
    expect(screen.getAllByTestId("access-reason")[0]).toHaveTextContent("everything you can");
    expect(screen.getByText("Ana asks alice for more access.")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Always" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "acc_0011223344556677", approve: true, always: false }),
      ),
    );
    fireEvent.click(screen.getByRole("button", { name: "Allow" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith(
        expect.objectContaining({ id: "acc_8899aabbccddeeff", approve: true, always: true }),
      ),
    );
  });

  it("leaves what is about your account to Settings, not to the peko's chat", async () => {
    approvalsState.data = (["owner_change", "key_change", "devices_reset"] as const).map((kind, n) => ({
      id: `apr_account${n}`,
      actor: "user:hub:x",
      actorName: "PekoHub",
      trust: "owner",
      summary: `PekoHub says something about your account (${kind}).`,
      reason: "",
      createdAt: "2026-11-17T10:00:00Z",
      expiresAt: "2026-11-18T10:00:00Z",
      kind,
    }));
    render(<Chat />);
    expect(screen.queryByTestId("approval-cards")).toBeNull();
    expect(screen.queryByText(/something about your account/)).toBeNull();
  });

  it("sends on Enter, adds a line on Shift+Enter, and never mid-composition", async () => {
    sendMut.mutateAsync.mockResolvedValue("");
    render(<Chat />);
    const box = screen.getByRole("textbox", { name: "Message" });
    fireEvent.change(box, { target: { value: "line one" } });
    fireEvent.keyDown(box, { key: "Enter", shiftKey: true });
    fireEvent.keyDown(box, { key: "Enter", isComposing: true });
    expect(sendMut.mutateAsync).not.toHaveBeenCalled();
    fireEvent.keyDown(box, { key: "Enter" });
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({ message: "line one" });
  });

  it("defaults to the peko's model, offers only configured ones, and sends a pick", async () => {
    modelsState.data = [
      { id: "fast", displayName: "Fast model", enabled: true },
      { id: "slow", displayName: "Slow model", enabled: true },
      { id: "off", displayName: "Disabled", enabled: false },
    ];
    principalsState.data = [
      { name: "alice", owner: "user:local", runtimeId: "local", preferredModelId: "slow" },
    ];
    sendMut.mutateAsync.mockResolvedValue("");
    render(<Chat />);
    expect(modelPicker()).toHaveTextContent("Slow model");
    fireEvent.click(modelPicker());
    expect(screen.getAllByRole("option").map((o) => o.textContent)).toEqual([
      "Fast model",
      "Slow model",
    ]);
    fireEvent.click(modelPicker());
    sendMessage("its own model");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0].overrideModel).toBeUndefined();

    pickModel("Fast model");
    expect(modelPicker()).toHaveTextContent("Fast model");
    sendMessage("now fast");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(2));
    expect(sendMut.mutateAsync.mock.calls[1][0].overrideModel).toBe("fast");
  });

  it("uses the first model when the peko's is unset or gone", async () => {
    modelsState.data = [
      { id: "fast", displayName: "Fast model", enabled: true },
      { id: "slow", displayName: "Slow model", enabled: true },
    ];
    principalsState.data = [
      { name: "alice", owner: "user:local", runtimeId: "local", preferredModelId: "gone" },
    ];
    sendMut.mutateAsync.mockResolvedValue("");
    render(<Chat />);
    expect(modelPicker()).toHaveTextContent("Fast model");
    sendMessage("on what there is");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0].overrideModel).toBe("fast");
  });

  it("remembers each peko's model when switching pekos", async () => {
    modelsState.data = [
      { id: "fast", displayName: "Fast model", enabled: true },
      { id: "slow", displayName: "Slow model", enabled: true },
    ];
    principalsState.data = [
      { name: "alice", owner: "user:local", runtimeId: "local", preferredModelId: "fast" },
      { name: "bob", owner: "user:local", runtimeId: "local", preferredModelId: "fast" },
    ];
    sendMut.mutateAsync.mockResolvedValue("");
    const { rerender } = render(<Chat />);
    pickModel("Slow model");
    routeState.pekoName = "bob";
    rerender(<Chat />);
    expect(modelPicker()).toHaveTextContent("Fast model");
    routeState.pekoName = "alice";
    rerender(<Chat />);
    expect(modelPicker()).toHaveTextContent("Slow model");
    sendMessage("still slow");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({ name: "alice", overrideModel: "slow" });

    // A pick whose model is gone falls back to the peko's own.
    modelsState.data = [{ id: "fast", displayName: "Fast model", enabled: true }];
    rerender(<Chat />);
    expect(modelPicker()).toHaveTextContent("Fast model");
    sendMessage("own model");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(2));
    expect(sendMut.mutateAsync.mock.calls[1][0].overrideModel).toBeUndefined();
  });

  it("offers your peko on another computer that computer's models, and none for others' pekos", async () => {
    principalsState.data = [];
    // This computer's own models are not the host's.
    modelsState.data = [{ id: "fast", displayName: "Fast model", enabled: true }];
    hostModelsState.data = [
      { id: "work", displayName: "Work model" },
      { id: "play", displayName: "Play model" },
    ];
    const mine = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "alice",
      owner: "yumo",
      hubUrl: "https://pekohub.example",
      fromAccount: true,
    };
    remoteState.list = [mine];
    remoteState.record = mine;
    searchState.runtimeId = mine.runtimeId;
    sendMut.mutateAsync.mockResolvedValue("");
    const { rerender, unmount } = render(<Chat />);
    // The host lists its peko's own model first: the default, sent as no pick.
    expect(modelPicker()).toHaveTextContent("Work model");
    fireEvent.click(modelPicker());
    expect(screen.getByRole("option", { name: "Play model" })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "Fast model" })).toBeNull();
    fireEvent.click(modelPicker());
    expect(hostModelsState.asked).toContainEqual([mine.runtimeId, "alice", true]);
    sendMessage("on its own model");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({ runtimeId: mine.runtimeId });
    expect(sendMut.mutateAsync.mock.calls[0][0].overrideModel).toBeUndefined();
    pickModel("Play model");
    sendMessage("on the play model");
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(2));
    expect(sendMut.mutateAsync.mock.calls[1][0]).toMatchObject({
      runtimeId: mine.runtimeId,
      overrideModel: "play",
    });
    rerender(<Chat />);
    unmount();

    // Someone else's peko: no picker, and its host is not asked.
    const theirs = { ...mine, owner: "ada", fromAccount: false };
    remoteState.list = [theirs];
    remoteState.record = theirs;
    hostModelsState.asked = [];
    render(<Chat />);
    expect(screen.queryByRole("button", { name: /model for this message/i })).toBeNull();
    expect(hostModelsState.asked.every(([, , enabled]) => !enabled)).toBe(true);
  });

  it("lets you decide your peko's requests on another computer, and shows none for others' pekos", async () => {
    principalsState.data = [];
    const mine = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "alice",
      owner: "yumo",
      hubUrl: "https://pekohub.example",
      fromAccount: true,
    };
    remoteState.list = [mine];
    remoteState.record = mine;
    searchState.runtimeId = mine.runtimeId;
    approvalsState.data = [
      {
        id: "apr_0123456789ab",
        actor: "user:hub:noah",
        actorName: "Noah",
        trust: "untrusted",
        summary: "`Read` (file_path=finances/q3.md)",
        reason: "finances are private",
        createdAt: "2026-11-07T10:00:00Z",
        expiresAt: "2026-11-08T10:00:00Z",
      },
    ];
    decideMut.mutateAsync.mockResolvedValue("Denied apr_0123456789ab.");
    const { unmount } = render(<Chat />);
    expect(approvalsState.asked).toContainEqual(["alice", true, mine.runtimeId]);
    expect(screen.getByTestId("approval-cards")).toHaveTextContent(
      "Noah (user:hub:noah) asks alice to run Read (file_path=finances/q3.md)",
    );
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    await waitFor(() =>
      expect(decideMut.mutateAsync).toHaveBeenCalledWith({
        name: "alice",
        id: "apr_0123456789ab",
        approve: false,
        always: false,
        runtimeId: mine.runtimeId,
      }),
    );
    expect(await screen.findByText("Denied apr_0123456789ab.")).toBeInTheDocument();
    unmount();

    // Someone else's peko: its host is not asked, and no cards show.
    const theirs = { ...mine, owner: "ada", fromAccount: false };
    remoteState.list = [theirs];
    remoteState.record = theirs;
    approvalsState.asked = [];
    render(<Chat />);
    expect(approvalsState.asked.every(([, enabled]) => !enabled)).toBe(true);
    expect(screen.queryByTestId("approval-cards")).toBeNull();
  });

  it("retries the latest reply by sending its message again, and copies messages", async () => {
    logState.data = {
      messages: [
        { id: "chan_1", sender: "user:local", text: "summarize the doc", timestamp: "1" },
        { id: "chan_2", sender: "principal:prin_a", text: "Here it is.", timestamp: "2" },
      ],
    };
    sendMut.mutateAsync.mockResolvedValue("");
    render(<Chat />);
    // Only the latest reply offers Retry.
    const retries = screen.getAllByRole("button", { name: "Retry" });
    expect(retries).toHaveLength(1);
    fireEvent.click(retries[0]);
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({ message: "summarize the doc" });

    // The reply's own Copy: the retried message may already show below it
    // with a Copy of its own, so "the last Copy" isn't the reply's.
    const reply = screen.getByText("Here it is.").closest(".group") as HTMLElement;
    fireEvent.click(within(reply).getByRole("button", { name: "Copy" }));
    await waitFor(() => expect(copyMock).toHaveBeenCalledWith("Here it is."));
  });

  it("sends a suggested reply with one tap, as your own message", async () => {
    logState.data = {
      messages: [
        { id: "chan_1", sender: "user:local", text: "the build is green", timestamp: "1" },
        {
          id: "chan_2",
          sender: "principal:prin_a",
          text: "Ship today?",
          timestamp: "2",
          options: ["Ship it", "Hold off"],
        },
      ],
    };
    sendMut.mutateAsync.mockResolvedValue("");
    render(<Chat />);
    const group = screen.getByRole("group", { name: "Suggested replies" });
    expect(within(group).getAllByRole("button").map((b) => b.textContent)).toEqual([
      "Ship it",
      "Hold off",
    ]);
    fireEvent.click(within(group).getByRole("button", { name: "Ship it" }));
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({ message: "Ship it" });
    // The composer stays as it was.
    expect(screen.getByRole("textbox", { name: "Message" })).toHaveValue("");
  });

  it("shows suggested replies only on the latest message, and not while a reply streams", async () => {
    logState.data = {
      messages: [
        {
          id: "chan_1",
          sender: "principal:prin_a",
          text: "Tuesday or Thursday?",
          timestamp: "1",
          options: ["Tuesday", "Thursday"],
        },
        { id: "chan_2", sender: "user:local", text: "next week, actually", timestamp: "2" },
      ],
    };
    const { unmount } = render(<Chat />);
    expect(screen.queryByTestId("suggested-replies")).toBeNull();
    unmount();

    logState.data = {
      messages: [
        {
          id: "chan_1",
          sender: "principal:prin_a",
          text: "Ship today?",
          timestamp: "1",
          options: ["Ship it", "Hold off"],
        },
      ],
    };
    let finish: (v: string) => void = () => {};
    sendMut.mutateAsync.mockReturnValue(new Promise<string>((r) => (finish = r)));
    render(<Chat />);
    expect(screen.getByTestId("suggested-replies")).toBeTruthy();
    sendMessage("one more thing");
    await waitFor(() => expect(screen.queryByTestId("suggested-replies")).toBeNull());
    await act(async () => finish(""));
  });

  it("never shows suggested replies on your own messages", () => {
    logState.data = {
      messages: [
        { id: "chan_1", sender: "user:local", text: "hi", timestamp: "1", options: ["A", "B"] },
      ],
    };
    render(<Chat />);
    expect(screen.queryByTestId("suggested-replies")).toBeNull();
  });

  // Runtime ADR-114: a peko's questions are one card you answer together.
  const card = {
    id: "chan_1",
    sender: "principal:prin_a",
    text: "A few quick questions:",
    timestamp: "1",
    msgId: "msg_card",
    ask: {
      questions: [
        { text: "Which day?", options: ["Tue", "Thu"] },
        { text: "Which rooms?", options: ["A", "B", "C"], multi: true },
        { text: "Anything else?" },
      ],
    },
  };

  it("answers a question card as one message carrying the answers", async () => {
    logState.data = { messages: [card] };
    sendMut.mutateAsync.mockResolvedValue("");
    render(<Chat />);
    const box = screen.getByTestId("question-card");
    const send = within(box).getByRole("button", { name: /send answers/i }) as HTMLButtonElement;
    expect(send.disabled).toBe(true);
    fireEvent.click(within(box).getByRole("button", { name: "Tue" }));
    fireEvent.click(within(box).getByRole("button", { name: "Thu" }));
    fireEvent.click(within(box).getByRole("button", { name: "A" }));
    fireEvent.click(within(box).getByRole("button", { name: "C" }));
    expect(send.disabled).toBe(true);
    fireEvent.change(within(box).getByRole("textbox", { name: /Anything else/ }), {
      target: { value: " bring snacks " },
    });
    expect(send.disabled).toBe(false);
    fireEvent.click(send);
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({
      message: "Which day? → Thu\nWhich rooms? → A, C\nAnything else? → bring snacks",
      answers: {
        to: "msg_card",
        picks: [{ chosen: ["Thu"] }, { chosen: ["A", "C"] }, { other: "bring snacks" }],
      },
    });
  });

  it("keeps a card open past the peko's other messages, and closes it when you write", () => {
    logState.data = {
      messages: [
        card,
        { id: "chan_2", sender: "principal:prin_a", text: "Morning check-in.", timestamp: "2" },
      ],
    };
    const { unmount } = render(<Chat />);
    expect(screen.getByTestId("question-card").dataset.open).toBe("true");
    unmount();
    logState.data = {
      messages: [card, { id: "chan_2", sender: "user:local", text: "Tuesday, two rooms", timestamp: "2" }],
    };
    render(<Chat />);
    expect(screen.getByTestId("question-card").dataset.open).toBe("false");
  });

  it("shows what was chosen on an answered card", () => {
    logState.data = {
      messages: [
        card,
        {
          id: "chan_2",
          sender: "user:local",
          text: "Which day? → Tue",
          timestamp: "2",
          answers: { to: "msg_card", picks: [{ chosen: ["Tue"] }, { chosen: ["B"] }, { other: "no" }] },
        },
      ],
    };
    render(<Chat />);
    const box = screen.getByTestId("question-card");
    expect(box.dataset.open).toBe("false");
    expect(within(box).getByTestId("question-card-answered")).toBeTruthy();
    expect(within(box).getByRole("button", { name: "Tue" }).getAttribute("aria-pressed")).toBe("true");
    expect(within(box).getByRole("button", { name: "Thu" }).getAttribute("aria-pressed")).toBe("false");
  });

  it("shows the peko's name on its replies", () => {
    logState.data = {
      messages: [{ id: "chan_1", sender: "principal:prin_a", text: "hi", timestamp: "1" }],
    };
    render(<Chat />);
    // The header names the peko once; its reply names it again.
    expect(screen.getAllByText("alice").length).toBeGreaterThan(1);
    expect(screen.queryByText("Assistant")).toBeNull();
  });

  it("sends a first message handed over in the URL once, and drops it", async () => {
    searchState.say = "Help me plan my week.";
    sendMut.mutateAsync.mockResolvedValue("");
    const { rerender } = render(<Chat />);
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    expect(sendMut.mutateAsync.mock.calls[0][0]).toMatchObject({ message: "Help me plan my week." });
    expect(navigateMock).toHaveBeenCalledWith(
      expect.objectContaining({ to: "/chat/$pekoName", replace: true, search: { runtimeId: undefined } }),
    );
    rerender(<Chat />);
    expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1);
  });

  it("opens a peko on another computer when this one has none of its own", () => {
    principalsState.data = [];
    const bolt = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "alice",
      owner: "yumo",
      hubUrl: "https://pekohub.example",
    };
    remoteState.list = [bolt];
    remoteState.record = bolt;
    // The runtime comes from the whole URL (`?runtimeId=`), read where the
    // page renders, at `/chat`.
    searchState.runtimeId = bolt.runtimeId;
    render(<Chat />);
    expect(remoteState.asked).toContain(bolt.runtimeId);
    expect(screen.queryByText("No pekos yet")).toBeNull();
    expect(screen.getByRole("textbox")).toBeInTheDocument();
  });

  // The header reads like a local peko's for yours, and names the owner
  // for someone else's — even one known by its Hub ID through a DM.
  it.each([
    [true, "Your peko"],
    [false, "bob's peko"],
  ])("a remote peko from your account (%s) is headed %s", (fromAccount, subtitle) => {
    principalsState.data = [];
    const scout = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "scout",
      owner: "bob",
      hubUrl: "https://pekohub.example",
      hubId: "7f700f07-e081-4dd8-b0db-ae41c7efbaeb",
      fromAccount,
    };
    remoteState.list = [scout];
    remoteState.record = scout;
    searchState.runtimeId = scout.runtimeId;
    render(<Chat />);
    expect(screen.getByText(subtitle)).toBeInTheDocument();
  });

  // Runtime ADR-140: a peko on another computer streams nothing to this
  // window; its engine says what it is doing, and that shows the same way.
  it("shows what a peko on another computer is doing, beside its picture", () => {
    principalsState.data = [];
    const scout = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "scout",
      owner: "bob",
      hubUrl: "https://pekohub.example",
      hubId: "7f700f07-e081-4dd8-b0db-ae41c7efbaeb",
      fromAccount: false,
    };
    remoteState.list = [scout];
    remoteState.record = scout;
    searchState.runtimeId = scout.runtimeId;
    logState.data = { messages: [], channel: "dm_scout" };
    answeringState.list = [
      { channel: "dm_other", actor: "principal:hub:x", phase: "writing", since: "2026-12-03T10:00:00Z" },
    ];
    const { rerender } = render(<Chat />);
    // Someone answering in another conversation says nothing here.
    expect(screen.queryByTestId("peko-status")).toBeNull();
    expect(screen.getByText("bob's peko")).toBeInTheDocument();

    answeringState.list = [
      { channel: "dm_scout", actor: `principal:hub:${scout.hubId}`, phase: "working", since: "2026-12-03T10:00:00Z" },
    ];
    rerender(<Chat />);
    expect(screen.getByTestId("peko-status")).toHaveTextContent("Working");
    expect(screen.queryByText("bob's peko")).toBeNull();
  });

  it("with only pekos on other computers and none open, asks to pick one", () => {
    principalsState.data = [];
    remoteState.list = [{ runtimeId: "hub:https://pekohub.example", principalName: "bolt" }];
    render(<Chat />);
    expect(screen.getByText("Select a peko from the sidebar")).toBeInTheDocument();
    expect(screen.queryByText("No pekos yet")).toBeNull();
  });

  it("names the other computer one of your pekos runs on", () => {
    principalsState.data = [];
    const mine = {
      runtimeId: "hub:https://pekohub.example",
      principalName: "alice",
      owner: "yumo",
      hubUrl: "https://pekohub.example",
      fromAccount: true,
      runtimeName: "Maya's MacBook",
    };
    remoteState.list = [mine];
    remoteState.record = mine;
    searchState.runtimeId = mine.runtimeId;
    render(<Chat />);
    expect(screen.getByTestId("peko-computer")).toHaveTextContent("on Maya's MacBook");
  });

  it("empty state uses peko copy", () => {
    principalsState.data = [];
    render(<Chat />);
    expect(screen.getByText("No pekos yet")).toBeInTheDocument();
    expect(
      screen.getByRole("button", { name: /create a peko/i }),
    ).toBeInTheDocument();
  });

  it("a fresh computer not signed in points to signing in, which the profile menu starts", () => {
    principalsState.data = [];
    pekohubBundleMock.mockReturnValue({ data: null });
    const asked = vi.fn();
    window.addEventListener("peko:pekohub-sign-in", asked);
    render(<Chat />);
    fireEvent.click(screen.getByTestId("empty-sign-in"));
    expect(asked).toHaveBeenCalledTimes(1);
    window.removeEventListener("peko:pekohub-sign-in", asked);
  });

  it("a signed-in computer with no pekos does not ask to sign in", () => {
    principalsState.data = [];
    pekohubBundleMock.mockReturnValue({ data: { access_token: "t" } });
    render(<Chat />);
    expect(screen.queryByTestId("empty-sign-in")).toBeNull();
    pekohubBundleMock.mockReturnValue({ data: null });
  });
});

const msg = (id: string, sender: string, text: string) => ({
  id,
  sender,
  text,
  timestamp: "2026-10-28T10:00:00Z",
});

describe("Chat thread and peko lifecycle", () => {
  beforeEach(() => {
    navigateMock.mockReset();
    fetchOlderMock.mockReset();
    logState.data = undefined;
    principalsState.data = [{ name: "alice", owner: "user:local", runtimeId: "local" }];
    principalsState.isLoading = false;
  });

  it("leaves the address of a peko that no longer exists", () => {
    principalsState.data = [{ name: "bob", owner: "user:local", runtimeId: "local" }];
    render(<Chat />);
    expect(navigateMock).toHaveBeenCalledWith({ to: "/chat", replace: true });
  });

  it("leaves it even while the list refetches (a busy engine can hold that up)", () => {
    principalsState.data = [{ name: "bob", owner: "user:local", runtimeId: "local" }];
    (principalsState as Record<string, unknown>).isFetching = true;
    render(<Chat />);
    expect(navigateMock).toHaveBeenCalledWith({ to: "/chat", replace: true });
    delete (principalsState as Record<string, unknown>).isFetching;
  });

  it("stays on a peko that exists", () => {
    render(<Chat />);
    expect(navigateMock).not.toHaveBeenCalledWith({ to: "/chat", replace: true });
  });

  it("loads earlier messages above the latest page", async () => {
    logState.data = {
      messages: [msg("m3", "user:local", "latest question")],
      nextCursor: "c1",
      hasMore: true,
    };
    fetchOlderMock.mockResolvedValue({
      messages: [msg("m1", "user:local", "first question"), msg("m2", "principal:alice", "first answer")],
      nextCursor: null,
      hasMore: false,
    });
    render(<Chat />);
    expect(screen.queryByText("first question")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Load earlier messages" }));

    expect(await screen.findByText("first question")).toBeInTheDocument();
    expect(fetchOlderMock).toHaveBeenCalledWith(
      expect.objectContaining({ name: "alice", cursor: "c1", peer: "user:local" }),
    );
    const order = ["first question", "first answer", "latest question"].map(
      (t) => screen.getByText(t).compareDocumentPosition(screen.getByText("latest question")),
    );
    expect(order.slice(0, 2).every((pos) => pos & Node.DOCUMENT_POSITION_FOLLOWING)).toBe(true);
    // Nothing older remains.
    expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull();
  });

  // Runtime ADR-091: past the start of this computer's copy of a chat
  // with a peko on another computer, earlier messages come from its host
  // (`msg:` cursors), page by page, until there are none.
  it("keeps loading earlier messages from the host of a remote peko", async () => {
    logState.data = {
      messages: [msg("m5", "user:local", "latest question")],
      nextCursor: "msg:m5",
      hasMore: true,
    };
    fetchOlderMock
      .mockResolvedValueOnce({
        messages: [msg("m3", "user:local", "asked on my laptop"), msg("m4", "principal:hub:x", "answered there")],
        nextCursor: "msg:m3",
        hasMore: true,
      })
      .mockResolvedValueOnce({
        messages: [msg("m1", "user:local", "the very first")],
        nextCursor: null,
        hasMore: false,
      });
    render(<Chat />);
    fireEvent.click(screen.getByRole("button", { name: "Load earlier messages" }));
    expect(await screen.findByText("asked on my laptop")).toBeInTheDocument();
    expect(fetchOlderMock).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: "msg:m5" }));

    fireEvent.click(screen.getByRole("button", { name: "Load earlier messages" }));
    expect(await screen.findByText("the very first")).toBeInTheDocument();
    expect(fetchOlderMock).toHaveBeenLastCalledWith(expect.objectContaining({ cursor: "msg:m3" }));
    const before = (a: string, b: string) =>
      Boolean(screen.getByText(a).compareDocumentPosition(screen.getByText(b)) & Node.DOCUMENT_POSITION_FOLLOWING);
    expect(before("the very first", "asked on my laptop")).toBe(true);
    expect(before("answered there", "latest question")).toBe(true);
    expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull();
  });

  it("says so when the host can't be reached for earlier messages", async () => {
    logState.data = { messages: [msg("m5", "user:local", "latest")], nextCursor: "msg:m5", hasMore: true };
    fetchOlderMock.mockImplementation(async () => {
      throw new Error("Older messages couldn't be read from the computer hosting this peko.");
    });
    render(<Chat />);
    fireEvent.click(screen.getByRole("button", { name: "Load earlier messages" }));
    expect(await screen.findByText(/couldn't be read from the computer hosting this peko/)).toBeInTheDocument();
    expect(screen.getByText("latest")).toBeInTheDocument();
  });

  it("offers no earlier messages on a short thread", () => {

    logState.data = { messages: [msg("m1", "user:local", "hi")], nextCursor: null, hasMore: false };
    render(<Chat />);
    expect(screen.queryByRole("button", { name: "Load earlier messages" })).toBeNull();
  });
});

describe("Chat file changes", () => {
  beforeEach(() => {
    logState.data = undefined;
    principalsState.data = [{ name: "alice", owner: "user:local", runtimeId: "local" }];
    principalsState.isLoading = false;
    turnChangesState.data = [
      {
        turn: "run-1",
        updatedAt: new Date(Date.now() - 60_000).toISOString(),
        files: [{ path: "memory/prefs.md", change: "modified" }],
        shell: false,
        undoneAt: null,
      },
    ];
  });

  it("shows no card when the peko changes a file, and lists the changes from the header", () => {
    render(<Chat />);
    // A peko saving a preference is routine: nothing appears in the chat.
    expect(screen.queryByTestId("turn-changes")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Recent file changes" }));
    expect(screen.getByTestId("turn-changes")).toHaveTextContent("alice changed 1 file");
    expect(screen.getByRole("button", { name: /undo/i })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Hide" }));
    expect(screen.queryByTestId("turn-changes")).toBeNull();
  });

  it("offers no changes button when nothing recent changed", () => {
    turnChangesState.data = [];
    render(<Chat />);
    expect(screen.queryByRole("button", { name: "Recent file changes" })).toBeNull();
  });
});

describe("Picking messages to export or forward", () => {
  const thread = [
    { id: "chat_1", sender: "user:local", text: "first question", timestamp: "2026-12-01T09:00:01Z", msgId: "m1" },
    { id: "chat_2", sender: "principal:alice", text: "first answer", timestamp: "2026-12-01T09:00:02Z", msgId: "m2" },
    {
      id: "chat_3",
      sender: "user:local",
      text: "",
      timestamp: "2026-12-01T09:00:03Z",
      msgId: "m3",
      attachments: [{ name: "report.pdf", path: "C:\\peko\\attachments\\report.pdf", mime: "application/pdf", size: 4 }],
    },
    { id: "chat_4", sender: "principal:alice", text: "last answer", timestamp: "2026-12-01T09:00:04Z", msgId: "m4" },
  ];

  beforeEach(() => {
    routeState.pekoName = "alice";
    for (const k of Object.keys(searchState)) delete searchState[k];
    remoteState.list = [];
    remoteState.record = undefined;
    principalsState.data = [
      { name: "alice", owner: "user:local", runtimeId: "local" },
      { name: "bob", owner: "user:local", runtimeId: "local" },
    ];
    principalsState.isLoading = false;
    turnChangesState.data = [];
    logState.data = { messages: thread };
    logState.failed = false;
    logState.retrying = false;
    navigateMock.mockReset();
    sendMut.mutateAsync.mockReset();
    exportMock.mockReset();
    exportMock.mockResolvedValue(null);
  });

  const row = (msgId: string) => document.querySelector(`[data-msg-id="${msgId}"]`) as HTMLElement;
  // The forward dialog reads the groups and people to forward to.
  const queries = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  const withQueries = (ui: React.ReactElement) => (
    <QueryClientProvider client={queries}>{ui}</QueryClientProvider>
  );
  /** Start picking from `msgId`'s own actions. */
  const startPicking = (msgId: string) =>
    fireEvent.click(within(row(msgId)).getByRole("button", { name: "Select" }));
  const checkbox = (msgId: string) => within(row(msgId)).getByRole("checkbox") as HTMLInputElement;

  it("picks messages that are not next to each other, in place of the composer", () => {
    render(<Chat />);
    expect(screen.queryByTestId("selection-bar")).toBeNull();
    startPicking("m4");

    // The composer gives way to what can be done with the picked ones.
    expect(screen.queryByRole("textbox", { name: "Message" })).toBeNull();
    expect(screen.getByTestId("selection-bar")).toHaveTextContent("Selected: 1");
    expect(checkbox("m4").checked).toBe(true);
    expect(checkbox("m2").checked).toBe(false);

    // The checkbox, or anywhere on the message.
    fireEvent.click(checkbox("m1"));
    fireEvent.click(within(row("m3")).getByText("maya"));
    expect(screen.getByTestId("selection-bar")).toHaveTextContent("Selected: 3");
    expect(checkbox("m2").checked).toBe(false);

    fireEvent.click(checkbox("m1"));
    expect(screen.getByTestId("selection-bar")).toHaveTextContent("Selected: 2");
  });

  it("offers Select on a message that is only files", () => {
    render(<Chat />);
    startPicking("m3");
    expect(checkbox("m3").checked).toBe(true);
  });

  it("leaves picking with Cancel or Escape, and the composer comes back", () => {
    render(<Chat />);
    startPicking("m1");
    fireEvent.click(within(screen.getByTestId("selection-bar")).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByTestId("selection-bar")).toBeNull();
    expect(screen.getByRole("textbox", { name: "Message" })).toBeInTheDocument();

    startPicking("m1");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(screen.queryByTestId("selection-bar")).toBeNull();
  });

  it("exports only the picked messages, in the chat's order, with their sender, time and files", async () => {
    exportMock.mockResolvedValue("C:\\Users\\maya\\Downloads\\alice.zip");
    render(<Chat />);
    // Picked bottom-up; the one between them is left out.
    startPicking("m4");
    fireEvent.click(checkbox("m3"));
    fireEvent.click(checkbox("m1"));
    fireEvent.click(screen.getByTestId("selection-export"));

    await waitFor(() => expect(exportMock).toHaveBeenCalledTimes(1));
    const [name, content] = exportMock.mock.calls[0] as [
      string,
      { transcript: string; data: string; files: { name: string; path: string }[] },
    ];
    expect(name).toMatch(/^alice-\d{4}-\d{2}-\d{2}\.zip$/);
    const data = JSON.parse(content.data);
    expect(data.messages.map((m: { id: string }) => m.id)).toEqual(["chat_1", "chat_3", "chat_4"]);
    expect(data.messages[0]).toMatchObject({
      sender: "user:local",
      name: "maya",
      handle: "maya",
      timestamp: "2026-12-01T09:00:01Z",
      text: "first question",
    });
    // A peko goes by its owner's handle and its name.
    expect(data.messages[2]).toMatchObject({
      sender: "principal:alice",
      name: "alice",
      handle: "maya/alice",
      text: "last answer",
    });
    expect(content.files).toEqual([{ name: "report.pdf", path: "C:\\peko\\attachments\\report.pdf" }]);
    expect(content.transcript).not.toContain("first answer");

    // Saved: it says where, and picking is over.
    expect(await screen.findByTestId("export-note")).toHaveTextContent("alice.zip");
    expect(screen.queryByTestId("selection-bar")).toBeNull();
  });

  it("exports messages with no files as a single JSON file", async () => {
    exportMock.mockResolvedValue("C:\\Users\\maya\\Downloads\\alice.json");
    render(<Chat />);
    startPicking("m1");
    fireEvent.click(checkbox("m4"));
    fireEvent.click(screen.getByTestId("selection-export"));

    await waitFor(() => expect(exportMock).toHaveBeenCalledTimes(1));
    const [name, content] = exportMock.mock.calls[0] as [string, { data: string; files: unknown[] }];
    expect(name).toMatch(/^alice-\d{4}-\d{2}-\d{2}\.json$/);
    expect(content.files).toEqual([]);
    expect(JSON.parse(content.data).messages.map((m: { id: string }) => m.id)).toEqual([
      "chat_1",
      "chat_4",
    ]);
    expect(await screen.findByTestId("export-note")).toHaveTextContent("alice.json");
  });

  it("keeps the messages picked when the save dialog is cancelled, and says why a save failed", async () => {
    render(<Chat />);
    startPicking("m1");
    fireEvent.click(screen.getByTestId("selection-export"));
    await waitFor(() => expect(exportMock).toHaveBeenCalledTimes(1));
    expect(screen.getByTestId("selection-bar")).toHaveTextContent("Selected: 1");
    expect(screen.queryByTestId("export-note")).toBeNull();

    exportMock.mockRejectedValue(new Error("disk full"));
    fireEvent.click(screen.getByTestId("selection-export"));
    expect(await screen.findByTestId("export-note")).toHaveTextContent("Couldn't export the messages: disk full");
    expect(screen.getByTestId("selection-bar")).toBeInTheDocument();
  });

  it("forwards the picked messages to the chat you confirm, where they are sent with their files", async () => {
    sendMut.mutateAsync.mockResolvedValue("ok");
    const { rerender } = render(withQueries(<Chat />));
    startPicking("m1");
    fireEvent.click(checkbox("m3"));
    fireEvent.click(screen.getByTestId("selection-forward"));

    // The dialog shows what goes; nothing is sent by opening it.
    expect(within(screen.getByTestId("forward-review")).getAllByRole("listitem")).toHaveLength(2);
    expect(screen.getByTestId("forward-confirm")).toBeDisabled();
    fireEvent.click(screen.getByRole("radio", { name: /bob/ }));
    expect(sendMut.mutateAsync).not.toHaveBeenCalled();
    fireEvent.click(screen.getByTestId("forward-confirm"));

    expect(navigateMock).toHaveBeenCalledWith({
      to: "/chat/$pekoName",
      params: { pekoName: "bob" },
      search: { runtimeId: "local" },
    });
    expect(sendMut.mutateAsync).not.toHaveBeenCalled();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    // The other chat opens and sends them.
    routeState.pekoName = "bob";
    logState.data = { messages: [] };
    rerender(withQueries(<Chat />));
    await waitFor(() => expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1));
    const sent = sendMut.mutateAsync.mock.calls[0][0] as { name: string; message: string; attachments: string[] };
    expect(sent.name).toBe("bob");
    expect(sent.attachments).toEqual(["C:\\peko\\attachments\\report.pdf"]);
    expect(sent.message).toContain("Forwarded from the chat with alice");
    expect(sent.message).toContain("[maya (@maya) · ");
    expect(sent.message).toContain("first question");
    expect(sent.message).toContain("Files: report.pdf");
    expect(sent.message).not.toContain("first answer");

    // Once: coming back to that chat sends nothing more.
    rerender(withQueries(<Chat />));
    expect(sendMut.mutateAsync).toHaveBeenCalledTimes(1);
  });

  it("sends nothing when the forward dialog is cancelled, and keeps what was picked", () => {
    render(withQueries(<Chat />));
    startPicking("m2");
    fireEvent.click(screen.getByTestId("selection-forward"));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Cancel" }));
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(navigateMock).not.toHaveBeenCalled();
    expect(screen.getByTestId("selection-bar")).toHaveTextContent("Selected: 1");
  });
});
