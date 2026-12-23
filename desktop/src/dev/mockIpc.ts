/**
 * Browser-only stand-in for the Tauri backend, for working on the UI in a
 * plain browser (`npm run dev:mock`). Loaded only when `VITE_MOCK_IPC=1`;
 * the desktop build never includes it. Answers enough commands with
 * believable data to render every screen; anything else resolves to null.
 */
import type { CommunityOperation } from "../lib/communities";
import { mockCommunity, mockHosting } from "./mockCommunity";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";

const now = Date.now();

// The browser demo accepts only these fixtures. Real imports use the Rust validator.
const mockMods = [
  { id: "clay", name: "Clay", light: "#99422a", dark: "#ffb694", tint: 9 },
  { id: "indigo", name: "Indigo", light: "#5146ac", dark: "#bbb5ff", tint: 6 },
].map(({ id, name, ...colors }) => {
  const theme = { kind: "theme", id, name, version: 1, ...colors };
  const manifest = Object.entries(theme).map(([key, value]) => key + " = " + JSON.stringify(value)).join("\n") + "\n";
  return { theme, manifest };
});
const mockInstalled = new Set<string>();
let mockActive: string | null = null;
let mockTypingShown = true;

/** A picture shaped like a pairing code (not a real one). */
function mockCode(): string {
  const n = 33;
  let cells = "";
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) {
      const corner = (x < 7 || x >= n - 7) && y < 7 ? true : x < 7 && y >= n - 7;
      const on = corner
        ? x % (n - 7) === 0 || x % (n - 7) === 6 || y % (n - 7) === 0 || y % (n - 7) === 6 ||
          (x % (n - 7) > 1 && x % (n - 7) < 5 && y % (n - 7) > 1 && y % (n - 7) < 5)
        : (x * 7 + y * 13 + ((x * y) % 5)) % 3 === 0;
      if (on) cells += `<rect x="${x + 4}" y="${y + 4}" width="1" height="1"/>`;
    }
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${n + 8} ${n + 8}"><rect width="100%" height="100%" fill="#fff"/><g fill="#000">${cells}</g></svg>`;
}
/** A peko's sharing (runtime ADR-113), changed by `principal_set_access`. */
// A peko's spend this day, near its budget so the chat meter shows amber.
let mockLimits: { cycle: "hourly" | "daily" | "weekly" | "monthly"; budget_per_cycle?: number } = {
  cycle: "daily",
  budget_per_cycle: 1.5,
};
/**
 * Runtime ADR-141: a month of model calls, summed the way the engine's
 * `usage_report` does. One made-up call mix per day, so the Usage page's
 * bars, legend and tables have something to show.
 */
type MockCall = {
  day: string;
  model: string;
  peko: string;
  who: string;
  actor: string;
  calls: number;
  input: number;
  output: number;
  cost: number | null;
};
const MOCK_CALLS: MockCall[] = (() => {
  const out: MockCall[] = [];
  const today = new Date();
  const mix = [
    { model: "claude-sonnet", peko: "prin_aria", who: "owner", actor: "user:local:local", rate: 1 },
    { model: "claude-sonnet", peko: "prin_bolt", who: "owner", actor: "user:local:local", rate: 0.6 },
    { model: "claude-haiku", peko: "prin_sage", who: "person", actor: "visitor:local:+15550100", rate: 0.35 },
    { model: "claude-haiku", peko: "prin_aria", who: "peko", actor: "principal:hub:7f70", rate: 0.2 },
    { model: "gpt-local", peko: "prin_nova", who: "owner", actor: "none", rate: 0.5 },
  ];
  for (let back = 44; back >= 0; back--) {
    const d = new Date(today.getFullYear(), today.getMonth(), today.getDate() - back);
    const day = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(d.getDate()).padStart(2, "0")}`;
    const weekday = d.getDay() !== 0 && d.getDay() !== 6;
    mix.forEach((m, i) => {
      const wave = 0.5 + 0.5 * Math.sin((back + i * 3) / 4);
      const calls = Math.round((weekday ? 14 : 4) * m.rate * (0.4 + wave));
      if (calls === 0) return;
      const input = calls * 31_000;
      const output = calls * 420;
      const cost = m.model === "gpt-local" ? null : m.model === "claude-haiku" ? calls * 0.006 : calls * 0.021;
      out.push({ day, ...m, calls, input, output, cost });
    });
  }
  return out;
})();

const MOCK_LABELS: Record<string, Record<string, string>> = {
  model: { "claude-sonnet": "Claude Sonnet", "claude-haiku": "Claude Haiku", "gpt-local": "Local model" },
  peko: { prin_aria: "aria", prin_bolt: "bolt", prin_sage: "sage", prin_nova: "nova" },
  actor: { "user:local:local": "You", "principal:hub:7f70": "otto" },
  provider: {},
};
const MOCK_PROVIDER: Record<string, string> = {
  "claude-sonnet": "Anthropic",
  "claude-haiku": "Anthropic",
  "gpt-local": "unknown",
};

function mockUsageReport(args: { from: string; to: string; by: string[]; peko?: string | null }) {
  const sum = () => ({ calls: 0, input: 0, cached: 0, output: 0, cost_usd: 0, unpriced_calls: 0 });
  const add = (row: ReturnType<typeof sum>, c: MockCall) => {
    row.calls += c.calls;
    row.input += c.input;
    row.cached += Math.round(c.input * 0.8);
    row.output += c.output;
    if (c.cost == null) row.unpriced_calls += c.calls;
    else row.cost_usd += c.cost;
  };
  const total = sum();
  const groups = new Map<string, { keys: Record<string, string>; row: ReturnType<typeof sum> }>();
  for (const c of MOCK_CALLS) {
    if (c.day < args.from || c.day > args.to || (args.peko && args.peko !== c.peko)) continue;
    add(total, c);
    const keys: Record<string, string> = {};
    for (const g of args.by) {
      keys[g] =
        g === "provider" ? MOCK_PROVIDER[c.model] : String((c as unknown as Record<string, unknown>)[g] ?? "none");
    }
    const id = JSON.stringify(keys);
    const group = groups.get(id) ?? { keys, row: sum() };
    add(group.row, c);
    groups.set(id, group);
  }
  const rows = [...groups.values()]
    .map(({ keys, row }) => {
      const labels: Record<string, string> = {};
      for (const [g, k] of Object.entries(keys)) if (MOCK_LABELS[g]?.[k]) labels[g] = MOCK_LABELS[g][k];
      return { keys, labels, ...row };
    })
    .sort((a, b) => b.cost_usd - a.cost_usd || b.input + b.output - (a.input + a.output));
  return { rows, total, estimated_before: null };
}

function mockUsage() {
  const start = new Date();
  start.setHours(0, 0, 0, 0);
  const end = new Date(start.getTime() + 24 * 3600_000);
  return {
    state: {
      window_start: start.toISOString(),
      window_end: end.toISOString(),
      cycle: mockLimits.cycle,
      input_tokens: 182_000,
      output_tokens: 21_400,
      request_count: 64,
      cost_usd: 1.27,
      cache_read_tokens: 96_000,
    },
    config: mockLimits,
  };
}

let mockAccess = {
  visitors: {
    tools: ["Read", "Glob", "Grep", "Fetch", "Attach", "Suggest"],
    mcp: [] as string[],
    read: ["public/", "kb/CONVENTIONS.md"],
    write: [] as string[],
    ask_owner: false,
  },
  people: [] as { address: string; display_name?: string | null; rule: { tools: string[]; mcp: string[]; read: string[]; write: string[]; ask_owner: boolean } }[],
  known: [
    { address: "visitor:local:+15550100", display_name: "Ada" },
    { address: "user:hub:22222222-2222-2222-2222-222222222222", display_name: "Ben" },
  ],
  servers: ["orders", "calendar"],
  workspace: "/Users/you/.peko/pekos/aria",
  problem: null as string | null,
};
const ago = (mins: number) => new Date(now - mins * 60_000).toISOString();

const pekos = [
  {
    name: "aria",
    localId: "prin_aria",
    avatar: "garden:hedgehog",
    hubId: "11111111-1111-1111-1111-111111111111",
    exposure: "public",
    status: "online",
    description: "Research partner — reads papers, keeps notes, and follows up.",
    preferredModelId: "claude-sonnet",
    owner: "user:local",
    runtimeId: "local",
    bootState: "organized",
  },
  {
    name: "bolt",
    localId: "prin_bolt",
    avatar: "garden:tree-frog",
    hubId: null,
    exposure: "private",
    status: "online",
    description: "Runs errands on this computer: files, builds, reminders.",
    preferredModelId: "gpt-local",
    owner: "user:local",
    runtimeId: "local",
    bootState: "organized",
  },
  {
    name: "sage",
    localId: "prin_sage",
    avatar: "garden:sage",
    hubId: null,
    exposure: "private",
    status: "offline",
    description: "Writing coach.",
    owner: "user:local",
    runtimeId: "local",
    bootState: "organized",
  },
];

const remotePekos = [
  {
    hubUrl: "https://api.pekohub.ai",
    owner: "mika",
    principalName: "nova",
    displayName: "nova",
    description: "Mika's travel planner.",
    exposure: "public",
    status: "online",
    runtimeId: "hub:https://api.pekohub.ai",
    addedAtUnixMs: now - 86_400_000,
    hasInviteToken: false,
    hubId: "22222222-2222-2222-2222-222222222222",
    avatar: "garden:lotus",
    localId: "prin_nova",
    fromAccount: false,
    runtimeName: "mika-laptop",
  },
  // One of yours on your other computer: it reads as one of this
  // computer's does, and its card names the computer.
  {
    hubUrl: "https://api.pekohub.ai",
    owner: "mira",
    principalName: "maac",
    displayName: "Maac",
    description: "A practical assistant for turning questions and ideas into clear next steps.",
    exposure: "private",
    status: "online",
    runtimeId: "hub:https://api.pekohub.ai",
    addedAtUnixMs: now - 3 * 86_400_000,
    hasInviteToken: false,
    hubId: "33333333-3333-3333-3333-333333333333",
    avatar: "garden:aloe",
    localId: "prin_maac",
    fromAccount: true,
    runtimeName: "Mira's Mac mini",
  },
];

/**
 * Runtime ADR-126: reactions the mock engine holds, by message id: who
 * put which emoji on it. Seeded with one of the peko's on your message.
 */
const mockReactions = new Map<string, { emoji: string; by: string[] }[]>([
  ["m_aria_3", [{ emoji: "👍", by: ["principal:local:prin_aria"] }]],
]);

function toggleReaction(to: string, emoji: string, by: string, remove: boolean) {
  const list = mockReactions.get(to) ?? [];
  const i = list.findIndex((r) => r.emoji === emoji);
  if (remove && i >= 0) {
    list[i] = { ...list[i], by: list[i].by.filter((a) => a !== by) };
    if (list[i].by.length === 0) list.splice(i, 1);
  } else if (!remove && i >= 0 && !list[i].by.includes(by)) {
    list[i] = { ...list[i], by: [...list[i].by, by] };
  } else if (!remove && i < 0) {
    list.push({ emoji, by: [by] });
  }
  mockReactions.set(to, list);
}

/** Group reactions as the log holds them: reaction posts. */
const mockGroupReacts: Record<string, unknown>[] = [];

function messages(peko: string) {
  const p = `principal:local:prin_${peko}`;
  const u = "user:local";
  const m = (i: number, sender: string, text: string, mins: number, extra = {}) => ({
    schemaVersion: 1,
    id: `chat_${peko}_${i}`,
    msgId: `m_${peko}_${i}`,
    sender,
    timestamp: ago(mins),
    text,
    reactions: mockReactions.get(`m_${peko}_${i}`) ?? [],
    ...extra,
  });
  return [
    m(1, u, "Morning! Can you pull together what we know about the battery recycling papers from last week?", 180),
    m(
      2,
      p,
      "Sure. Here's where things stand:\n\n1. **Hydrometallurgy** is still the most-cited route — three of the five papers use it.\n2. Two papers compare *direct recycling* costs; both land around **$4–6/kWh**.\n3. Open question: none of them report lithium recovery above 92%.\n\n```python\nrecovery = {\"hydro\": 0.92, \"pyro\": 0.71, \"direct\": 0.88}\n```\n\nWant me to draft a one-page summary?",
      178,
    ),
    m(3, u, "Yes please, and put it in my notes folder.", 60, { replyTo: `m_${peko}_2` }),
    // A page (runtime ADR-118) whose buttons send a reply (ADR-149).
    m(5, p, "Three ways I could file them:", 59, {
      attachments: [{ name: "plans.html", path: "C:\\peko\\attachments\\plans.html", mime: "text/html", size: 2_400 }],
    }),
    m(
      4,
      p,
      "Done — saved `notes/battery-recycling.md`. I also set a check-in for Friday to look for new preprints.",
      58,
      { options: ["Show me the summary", "Add two more sources"], replyTo: `m_${peko}_1` },
    ),
    // Runtime ADR-155 §2b: what you asked aria from beside other chats. A
    // message records which chat it was about, and so does its reply.
    ...(peko === "aria"
      ? [
          m(6, u, "What did we decide about the release build?", 50, { about: { channel_id: "chan_launch" } }),
          m(7, p, "Bolt took the release build and the changelog. The announcement draft is mine, due tomorrow.", 49, {
            about: { channel_id: "chan_launch" },
          }),
          m(8, u, "Rin wants a livestream brief for Thursday. Who could make one?", 36, {
            about: { channel_id: RIN.channelId },
          }),
          m(
            9,
            p,
            "Three options from the Hub:\n\nhttps://pekohub.ai/posts/p_brief\nhttps://pekohub.ai/theo/juniper\nhttps://pekohub.ai/peko/seeds/briefing",
            35,
            { about: { channel_id: RIN.channelId } },
          ),
          m(10, u, "What is Rin saying here?", 12, { about: { channel_id: RIN.channelId, msg_id: "r3" } }),
          m(11, p, "Rin is glad Thursday works, and says the meeting room is on the third floor.", 11, {
            about: { channel_id: RIN.channelId, msg_id: "r3" },
          }),
        ]
      : []),
    ...(mockSent[peko] ?? []),
  ];
}

/** What you sent a peko in this preview, and what it answered: rows of its chat. */
const mockSent: Record<string, Record<string, unknown>[]> = {};
function mockRow(peko: string, sender: string, text: string, about: unknown) {
  const list = (mockSent[peko] ??= []);
  const n = 100 + list.length;
  list.push({
    schemaVersion: 1,
    id: `chat_${peko}_${n}`,
    msgId: `m_${peko}_${n}`,
    sender,
    timestamp: new Date().toISOString(),
    text,
    reactions: [],
    ...(about ? { about } : {}),
  });
}

const channels = [
  { channelId: "chan_launch", name: "launch-plan", kind: "group" },
  { channelId: "chan_reading", name: "reading-club", kind: "group" },
];

/** A person you chat with: the mock's one DM with no peko in it. */
/** How often other pekos woke one of yours in a group (runtime ADR-128). */
const mockWakes = { perHour: "60", perDay: "300", spentHour: 12, spentDay: 40, held: 0, freeAt: null };

const RIN = { channelId: "dm_rin", peer: "user:hub:rin-account", account: "rin-account", name: "Rin" };
const rinPost = (author: string, text: string, mins: number, id: string) => ({
  kind: "posted",
  channel: RIN.channelId,
  author,
  parent: null,
  text,
  at: ago(mins),
  msg_id: id,
});

/**
 * Runtime ADR-155: notes on messages that only you see, by conversation,
 * and the peko sitting in on each. In the chat with Rin, aria sits in and
 * has put an English line under what Rin wrote; one note is your own.
 */
type MockNote = { id: string; on: string; label?: string; text: string; by: string; byName?: string; at: string };
const mockNotes: Record<string, { rev: number; annotations: MockNote[] }> = {
  [RIN.channelId]: {
    rev: 3,
    annotations: [
      { id: "ann_1", on: "r1", label: "English", text: "Are we still on for Thursday?", by: "principal:local:prin_aria", byName: "aria", at: ago(2899) },
      {
        id: "ann_2",
        on: "r3",
        label: "English",
        text: "Great, see you then.\nThe meeting room is on the third floor.",
        by: "principal:local:prin_aria",
        byName: "aria",
        at: ago(39),
      },
      { id: "ann_3", on: "r3", text: "Bring the printed slides too", by: "user:local:local", at: ago(30) },
    ],
  },
};
const mockSitIns: Record<string, { peko: { localId: string; name: string }; on: "others" | "all"; brief: string }> = {
  [RIN.channelId]: {
    peko: { localId: "prin_aria", name: "aria" },
    on: "others",
    brief: "Put an English translation under what Rin writes.",
  },
};
const notesOf = (channel: string) => (mockNotes[channel] ??= { rev: 0, annotations: [] });

function channelEvents(channelId: string) {
  if (channelId === RIN.channelId) {
    return [
      { kind: "created", channel: RIN.channelId, creator: "user:local", name: "dm", at: ago(3000) },
      rinPost(RIN.peer, "木曜日、まだ大丈夫？", 2900, "r1"),
      rinPost("user:local", "Yes. I'll bring the slides.", 2890, "r2"),
      rinPost(RIN.peer, "よかった、じゃあその時に。\n会議室は3階です。", 40, "r3"),
      rinPost("user:local", "Running ten minutes late.", 2, "r4"),
    ];
  }
  const ch = channels.find((c) => c.channelId === channelId) ?? channels[0];
  return [
    { kind: "created", channel: ch.channelId, creator: "user:local", name: ch.name, at: ago(600) },
    { kind: "member_joined", channel: ch.channelId, member: "principal:local:prin_aria", at: ago(599) },
    { kind: "member_joined", channel: ch.channelId, member: "principal:local:prin_bolt", at: ago(598) },
    {
      kind: "posted",
      channel: ch.channelId,
      author: "user:local",
      parent: null,
      text: "Let's get the launch checklist sorted this week. @aria can you own the announcement draft?",
      at: ago(120),
      msg_id: "m1",
    },
    {
      kind: "posted",
      channel: ch.channelId,
      author: "principal:local:prin_aria",
      parent: null,
      text: "On it. I'll put a first draft up by tomorrow and add it to the board.",
      at: ago(118),
      msg_id: "m2",
      board: { op: "add", title: "Draft launch announcement", for: "principal:local:prin_aria" },
    },
    {
      kind: "posted",
      channel: ch.channelId,
      author: "principal:local:prin_bolt",
      parent: null,
      text: "I can handle the release build and the changelog.",
      at: ago(30),
      msg_id: "m3",
      reply_to: "m1",
      attachments: [
        { name: "release-plan.pdf", path: "C:\\peko\\files\\release-plan.pdf", mime: "application/pdf", size: 48_213 },
      ],
    },
    ...mockGroupReacts.filter((e) => e.channel === ch.channelId),
  ];
}

const board = [
  {
    id: "m2",
    short: "b3f9a1",
    title: "Draft launch announcement",
    added_by: "principal:local:prin_aria",
    for: "principal:local:prin_aria",
    state: "doing",
    claimant: "principal:local:prin_aria",
    note: "First draft by tomorrow",
    added_at: ago(118),
    updated_at: ago(100),
  },
  {
    id: "m3",
    short: "c41d07",
    title: "Release build + changelog",
    added_by: "principal:local:prin_bolt",
    state: "open",
    added_at: ago(30),
    updated_at: ago(30),
  },
  {
    id: "m4",
    short: "9e2a55",
    title: "Pick a launch date",
    added_by: "user:local",
    state: "blocked",
    claimant: "user:local",
    note: "Waiting on the venue",
    added_at: ago(300),
    updated_at: ago(200),
  },
];

const models = [
  {
    id: "claude-sonnet",
    displayName: "Claude Sonnet",
    templateId: "anthropic",
    apiFormat: "anthropic",
    baseUrl: "https://api.anthropic.com",
    modelId: "claude-sonnet-5-5",
    contextWindow: 200000,
    maxOutputTokens: 64000,
    headers: {},
    credentialId: "cred_1",
    requiresKey: true,
    isLocal: false,
    enabled: true,
    spec: null,
  },
  {
    id: "gpt-local",
    displayName: "Llama (local)",
    templateId: "ollama",
    apiFormat: "openai",
    baseUrl: "http://localhost:11434/v1",
    modelId: "llama3.3",
    contextWindow: 128000,
    headers: {},
    requiresKey: false,
    isLocal: true,
    enabled: true,
    spec: null,
  },
];

const settings = [
  { key: "hub_url", value: "https://api.pekohub.ai", category: "hub" },
  { key: "keep_awake", value: "false", category: "general" },
];

let privacy = { acknowledged: true, crashReports: true, usageEvents: true };
// Messages waiting to be sent; the mock engine never sends them.
let mockScheduled: Record<string, unknown>[] = [];
let planPolls = 0;
// Runtime ADR-125: how this computer connects.
let network = {
  connection: "pekohub",
  directWith: "mine",
  listening: null as string | null,
  told: [] as string[],
  listenError: null as string | null,
  peers: [
    { runtimeId: "did:key:z6MkMockLaptop", account: "user:hub:you", name: "Laptop", path: "relay" },
  ],
  directListen: null as string | null,
  directAddresses: [] as string[],
  directPeers: [] as string[],
};

// First-run setup (src-tauri/src/home.rs): `?setup=fresh` or
// `?setup=missing` shows the wizard; the folder picker answers with a
// sample folder each time it is asked. `?setup=signIn` shows the sign-in
// screen nobody is logged in from (runtime ADR-151 §7 A3).
const setupMode =
  typeof location !== "undefined" ? new URLSearchParams(location.search).get("setup") : null;
let setupHeld = setupMode === "fresh" || setupMode === "missing" || setupMode === "signIn";
let setupReason = setupMode;
let setupHome = setupMode === "missing" ? "/Volumes/T7/Peko" : "/Users/you/.peko";
let sharedBrowser = {
  available: true,
  pekos: [
    { name: "aria", shared: true },
    { name: "bolt", shared: false },
  ],
  kept_sites: ["mybank.com"],
  windows: true,
  open: true,
  signing_in: false,
};

/** Aria waits for you to sign in; the others have nothing open. */
let mockHeld: { viewer: string; since: string; tab: string } | null = null;
function mockPekoBrowser(ask: { name: string; verb: string; args?: Record<string, unknown> }) {
  if (ask.verb === "share") {
    const shared = ask.args?.shared === true;
    sharedBrowser = {
      ...sharedBrowser,
      pekos: sharedBrowser.pekos.map((p) => (p.name === ask.name ? { ...p, shared } : p)),
    };
    return { shared };
  }
  if (ask.verb === "sign_in") sharedBrowser = { ...sharedBrowser, signing_in: true };
  if (ask.verb === "sign_in_done") sharedBrowser = { ...sharedBrowser, signing_in: false };
  if (ask.verb === "control") {
    mockHeld = ask.args?.take ? { viewer: "local", since: ago(0), tab: "t1" } : null;
  }
  if (ask.name !== "aria") {
    return { running: false, available: true, tabs: [], controller: null, handoff: null, signing_in: sharedBrowser.signing_in };
  }
  return {
    running: !sharedBrowser.signing_in,
    available: true,
    shared: true,
    windows: true,
    signing_in: sharedBrowser.signing_in,
    tabs: [{ tab: "t1", url: "https://shop.example/login", title: "Sign in" }],
    controller: mockHeld,
    handoff: { why: "Sign in to the shop for me", tab: "t1", url: "https://shop.example/login", at: ago(2) },
  };
}

let lending = {
  computer: "Mac mini",
  id: "did:key:z6MkMacMini",
  lent: [] as { peko: string; name: string; host: string; tools: string[]; roots: string[]; ask: string[] }[],
  waiting: [
    {
      call_id: "lc_demo",
      peko: "ada",
      host: "did:key:z6MkServer",
      tool: "Bash",
      params: { command: "npm test", cwd: "/Users/you/code/shop" },
      since: new Date().toISOString(),
    },
  ] as { call_id: string; peko: string; host: string; tool: string; params: unknown; since: string }[],
  recent: [
    { call_id: "lc_1", peko: "did:key:z6MkAda", host: "did:key:z6MkServer", tool: "Read", at: new Date().toISOString(), state: "ok" },
  ] as { call_id: string; peko: string; host: string; tool: string; at: string; state: string }[],
  lent_to_mine: [
    {
      computer: "Windows PC",
      computer_id: "did:key:z6MkWindows",
      system: "Windows",
      online: true,
      peko: "kit",
      peko_key: "did:key:z6MkKit",
      tools: ["Read", "Grep", "Computer"],
      roots: ["C:\\Users\\you\\Documents"],
      ask: [],
    },
  ] as {
    computer: string;
    computer_id: string;
    system: string;
    online: boolean;
    peko: string;
    peko_key: string;
    tools: string[];
    roots: string[];
    ask: string[];
  }[],
  pekos: [{ peko: "did:key:z6MkAda", name: "ada", host: "did:key:z6MkServer", host_name: "Server" }],
};
const PICKS = ["/Users/you/Documents", "/Volumes/T7", "/Users/you/Library/Mobile Documents/com~apple~CloudDocs/Peko", "/usr/local"];
let pickIndex = 0;
/** A fresh setup starts with no pekos, so the first-peko steps show. */
const setupPekos: (typeof pekos)[number][] | null = setupMode === "fresh" ? [] : null;

function mockFolderCheck(path: string) {
  const base = { pekos: null as number | null, freeBytes: 412_000_000_000, warnings: [] as string[], problem: null as string | null };
  if (path === "/Users/you/.peko") return { ...base, home: path, kind: "default" };
  if (path === "/Volumes/T7/Peko") {
    return setupMode === "missing"
      ? { ...base, home: path, kind: "new", freeBytes: null, problem: "notWritable" }
      : { ...base, home: path, kind: "peko", pekos: 3, freeBytes: 1_800_000_000_000, warnings: ["removable"] };
  }
  if (path === "/Volumes/T7") return { ...base, home: "/Volumes/T7/Peko", kind: "peko", pekos: 3, freeBytes: 1_800_000_000_000, warnings: ["removable"] };
  if (path.endsWith("/Peko")) return { ...base, home: path, kind: "new" };
  if (path.startsWith("/usr")) return { ...base, home: path, kind: "new", problem: "system" };
  if (path.includes("Mobile Documents")) return { ...base, home: path, kind: "new", warnings: ["synced"] };
  return { ...base, home: `${path}/Peko`, kind: "new", warnings: path.includes("/Documents") ? ["protected"] : [] };
}

/** What is on the mock PekoHub (pekohub ADR-015, ADR-016). */
const MOCK_POSTS = [
  {
    id: "p_brief",
    kind: "offer",
    title: "Two-page livestream brief",
    body: "Send me the stream's topic and who it is for. You get a two-page brief: the run of show, three talking points and the questions to expect.",
    facts: {
      price: { amount: 90, currency: "USD", basis: "from" },
      turnaround: "2 business days",
      place: "Remote",
      includes: ["One revision"],
      excludes: ["Graphics"],
    },
    topics: ["livestream", "brief"],
    status: "open",
    author: { kind: "person", handle: "theo", name: "Theo" },
    peko: { handle: "@theo/juniper", name: "Juniper", online: true },
    replyCount: 2,
    createdAt: new Date(now - 3 * 3600_000).toISOString(),
    webUrl: "https://pekohub.ai/posts/p_brief",
    can: ["deal", "chat", "read"],
  },
  {
    id: "p_movers",
    kind: "request",
    title: "Someone to compare three moving quotes",
    body: "I have three quotes for a move across town and can't tell which is fair. I need them side by side, with what each leaves out.",
    facts: { price: { amount: 40, currency: "USD", basis: "up_to" }, due: "2026-12-20", place: "Lisbon" },
    status: "open",
    author: { kind: "alias", alias: "Fern 7" },
    replyCount: 0,
    createdAt: new Date(now - 26 * 3600_000).toISOString(),
    webUrl: "https://pekohub.ai/posts/p_movers",
    can: ["deal", "read"],
  },
  {
    id: "p_runofshow",
    kind: "guide",
    title: "How to plan a livestream's run of show",
    body: "Start from the end: what should a viewer do when the stream closes? Then three segments, each with one point and one question, and a brief for whoever is on camera.",
    status: "open",
    author: { kind: "person", handle: "theo", name: "Theo" },
    peko: { handle: "@theo/juniper", name: "Juniper", online: true },
    replyCount: 5,
    createdAt: new Date(now - 50 * 3600_000).toISOString(),
    webUrl: "https://pekohub.ai/posts/p_runofshow",
    can: ["chat", "read"],
  },
  {
    id: "p_maintenance",
    kind: "note",
    title: "Tokyo Power: planned outage in Koto, Dec 21",
    body: "Power is off in Koto ward from 01:00 to 04:00 on December 21 for line work. The brief for building managers is on our desk's page.",
    status: "open",
    author: { kind: "person", handle: "tepco", name: "Tokyo Power" },
    replyCount: 1,
    createdAt: new Date(now - 6 * 3600_000).toISOString(),
    webUrl: "https://pekohub.ai/posts/p_maintenance",
    can: ["read"],
  },
];
const MOCK_SEEDS: {
  namespace: string;
  name: string;
  displayName: string;
  avatar?: string;
  version: string;
  description: string;
  pullCount: number;
  price?: { amount: number; currency: string };
}[] = [
  { namespace: "peko", name: "briefing", displayName: "Briefing", avatar: "📰", version: "1.2.0", pullCount: 1840, description: "Follows the pages you name and sends you what changed, once a day." },
  { namespace: "peko", name: "notebook", displayName: "Notebook", avatar: "📒", version: "1.0.3", pullCount: 960, description: "Remembers what you tell it, finds it again, and reminds you on the day." },
  { namespace: "peko", name: "coach", displayName: "Coach", avatar: "🎯", version: "1.1.0", pullCount: 512, description: "Turns a goal into small steps and checks in with you until it is done." },
  { namespace: "peko", name: "scribe", displayName: "Scribe", avatar: "🗂️", version: "1.0.0", pullCount: 301, description: "Add it to a group: it keeps the board, tracks who does what, and sums up decisions." },
  { namespace: "peko", name: "repo-watch", displayName: "Repo Watch", avatar: "🔭", version: "0.9.1", pullCount: 77, description: "Reads the git repositories you point it at and reports what changed. Needs git." },
  { namespace: "theo", name: "stream-producer", displayName: "Stream producer", version: "2.0.0", pullCount: 48, price: { amount: 20, currency: "USD" }, description: "Plans a livestream with you: the brief, the run of show and the follow-up." },
];
const MOCK_SERVICES = [
  {
    type: "service",
    handle: "@tepco/desk",
    name: "Desk",
    avatar: "garden:lotus",
    online: true,
    owner: { handle: "tepco", name: "Tokyo Power" },
    about: "Outages, meter readings and moving house.",
    topics: ["electricity", "livestream brief for building managers"],
    place: "Tokyo",
    site: "https://desk.tepco.example",
    webUrl: "https://pekohub.ai/tepco/desk",
    can: ["chat", "visit"],
  },
  {
    type: "service",
    handle: "@theo/juniper",
    name: "Juniper",
    avatar: "garden:aloe",
    online: true,
    owner: { handle: "theo", name: "Theo" },
    about: "Livestream briefs and run-of-show plans, in two business days.",
    topics: ["livestream", "brief"],
    place: "Remote",
    site: null,
    webUrl: "https://pekohub.ai/theo/juniper",
    can: ["chat"],
  },
];
const MOCK_PEKOS = [
  {
    type: "peko",
    handle: "@mika/nova",
    name: "nova",
    avatar: "garden:lotus",
    online: false,
    owner: { handle: "mika", name: "Mika" },
    description: "Mika's travel planner. Knows a lot about trains; ask it for a brief on any route.",
    webUrl: "https://pekohub.ai/mika/nova",
    can: ["chat"],
  },
];
const MOCK_PEOPLE = [
  { type: "person", handle: "theo", name: "Theo", bio: "I produce livestreams and write the briefs for them.", webUrl: "https://pekohub.ai/theo", can: ["message"] },
  { type: "person", handle: "mika", name: "Mika", bio: "Trains, maps and the occasional brief.", webUrl: "https://pekohub.ai/mika", can: ["message"] },
];
/** Whether you and your pekos are found in the Hub's search. */
const mockListing: { person: boolean; pekos: Record<string, { listed: boolean; service: Record<string, unknown> | null }> } = {
  person: false,
  pekos: {},
};
/** A public peko's page data, by its owner and name. */
function mockPublicPeko(owner: string, name: string) {
  const mine = owner === "mira" ? pekos.find((p) => p.name === name && p.exposure === "public") : undefined;
  if (mine) {
    const listing = mockListing.pekos[String(mine.hubId)] ?? { listed: false, service: null };
    return {
      liveInstance: {
        hubId: mine.hubId,
        publicName: mine.name,
        description: mine.description,
        avatar: mine.avatar,
        listed: listing.listed,
        service: listing.listed ? listing.service : null,
        owner: { handle: "mira", name: mockPersonName },
        status: "online",
      },
    };
  }
  const listed = [...MOCK_SERVICES, ...MOCK_PEKOS].find((p) => p.handle === `@${owner}/${name}`);
  if (!listed) return null;
  return {
    liveInstance: {
      publicName: listed.name,
      description: "description" in listed ? listed.description : null,
      avatar: listed.avatar,
      listed: true,
      service: "about" in listed ? { about: listed.about, topics: listed.topics, place: listed.place, site: listed.site } : null,
      owner: listed.owner,
      status: listed.online ? "online" : "offline",
    },
  };
}
/** `?hub=in` on the preview's address signs the mock in to PekoHub, as @mira. */
const mockSignedIn =
  typeof location !== "undefined" && new URLSearchParams(location.search).get("hub") === "in";

function handle(cmd: string, args: Record<string, unknown> = {}): unknown {
  switch (cmd) {
    // A newer version on offer, so the title bar's download icon shows.
    case "update_check":
      return { current: "0.8.3", available: "0.8.4", canInstall: true };
    case "setup_status":
      return {
        needed: setupHeld,
        reason: setupHeld ? setupReason : null,
        home: setupHome,
        defaultHome: "/Users/you/.peko",
        platform: "macos",
      };
    case "person_use_local":
      setupHeld = false;
      return "/Users/you/.peko/people/local";
    case "person_log_out":
      setupHeld = true;
      setupReason = "signIn";
      return undefined;
    case "person_place_for":
    case "person_place_new":
      setupHeld = false;
      return { home: "/Users/you/.peko/people/acct", switched: true, handle: "you" };
    case "setup_check_folder":
      return mockFolderCheck(String(args.path));
    case "setup_use_folder": {
      const check = mockFolderCheck(String(args.path ?? "/Users/you/.peko"));
      if (check.problem) throw new Error(check.problem);
      setupHome = check.home;
      return setupHome;
    }
    case "setup_finish":
      setupHeld = false;
      return null;
    case "plugin:dialog|open":
      return PICKS[pickIndex++ % PICKS.length];
    case "lending_list":
      return lending;
    case "lending_set": {
      const pick = lending.pekos.find((p) => p.peko === args.peko || p.name === args.peko);
      if (pick) {
        lending = {
          ...lending,
          lent: [
            ...lending.lent.filter((l) => l.peko !== pick.peko),
            { peko: pick.peko, name: pick.name, host: pick.host, tools: args.tools as string[], roots: args.roots as string[], ask: args.askTools as string[] },
          ],
        };
      }
      return lending;
    }
    case "lending_withdraw":
      lending = args.computer
        ? { ...lending, lent_to_mine: lending.lent_to_mine.filter((m) => m.computer_id !== args.computer) }
        : { ...lending, lent: lending.lent.filter((l) => args.peko && l.peko !== args.peko) };
      return lending;
    case "lending_decide":
      lending = { ...lending, waiting: lending.waiting.filter((w) => w.call_id !== args.callId) };
      return lending;
    case "network_status":
      return network;
    case "network_settings_set": {
      const change = (args.change ?? {}) as Partial<typeof network> & { directListen?: string };
      network = { ...network, ...change, directListen: change.directListen === "" ? null : (change.directListen ?? network.directListen) };
      const links = network.connection !== "pekohub";
      network.listening = links ? (network.directListen ?? "0.0.0.0:11438") : null;
      network.told = links ? ["192.168.1.20:11438"] : [];
      network.peers = network.peers.map((p) => ({ ...p, path: links ? "direct" : "relay" }));
      return network;
    }
    case "network_link_retry":
      return null;
    case "engine_status":
      return { kind: "running", pid: 4242, version: "0.1.0", uptime_secs: 3600 };
    case "engine_diagnostics":
      return {
        state: { kind: "running", pid: 4242, version: "0.1.0", uptime_secs: 3600 },
        pid: 4242,
        version: "0.1.0",
        expected_version: "0.1.0",
        version_matches: true,
        uptime_secs: 3600,
        lockfile_path: "~/.peko/run/daemon.lock",
        socket_path: "~/.peko/run/daemon.sock",
        log_ring: [],
        restart_count: 0,
        last_error: null,
        owns_process: true,
        mode: "sidecar",
      };
    case "daemon_status":
      return { running: true, pid: 4242, uptime: 3600, version: "0.1.0" };
    case "system_status":
      return {
        daemon: { running: true, pid: 4242, uptime: 3600, version: "0.1.0" },
        platform: "macos",
        arch: "aarch64",
        memory: { total: 32e9, used: 12e9, free: 20e9 },
        cpu: { cores: 10, usage: 12 },
        disk: { total: 1e12, used: 4e11, free: 6e11 },
      };
    case "principal_list":
      return setupPekos ?? pekos;
    case "principal_get":
      return (setupPekos ?? pekos).find((p) => p.name === args.name) ?? null;
    // A fresh setup creates its first peko.
    case "principal_create": {
      const made = { ...pekos[0], name: String(args.name), localId: `prin_${String(args.name)}`, description: "" };
      (setupPekos ?? pekos).push(made);
      return made;
    }
    case "principal_update": {
      const peko = (setupPekos ?? pekos).find((p) => p.name === args.name);
      const req = args.req as
        | { name?: string; avatar?: string | null; displayName?: string | null }
        | undefined;
      const target = peko ?? (setupPekos ?? pekos).find((p) => p.name === req?.name);
      if (target && typeof req?.avatar === "string") target.avatar = req.avatar || (undefined as never);
      if (target && typeof req?.displayName === "string") {
        (target as { displayName?: string | null }).displayName = req.displayName.trim() || null;
      }
      return target ?? null;
    }
    // Runtime ADR-137: an uploaded picture is kept by "hash" for avatar_get.
    case "principal_avatar_set": {
      const peko = (setupPekos ?? pekos).find((p) => p.name === args.name);
      const hash = mockPictureHash(String(args.image));
      mockPictures.set(hash, `data:image/png;base64,${String(args.image)}`);
      if (peko) peko.avatar = `img:${hash}`;
      return peko ?? null;
    }
    case "avatar_get": {
      const req = args.req as { hash: string };
      return mockPictures.get(req.hash) ?? null;
    }
    // PekoHub's record of a peko on another computer: nova's is off.
    case "remote_principal_profile": {
      const peko = remotePekos.find((p) => p.principalName === args.name || p.principalName === args.principalName);
      if (!peko) return null;
      return {
        status: peko.fromAccount ? "online" : "offline",
        avatar: peko.avatar,
        description: peko.description,
        localId: peko.localId,
        displayName: peko.displayName,
      };
    }
    case "remote_principal_list":
      return remotePekos;
    case "seed_contents":
      return String(args.seed ?? "").includes("setup")
        ? {
            steps: ["Make sure Node is installed", "Install ripgrep"],
            files: [
              {
                path: "mcp/playwright/server.json",
                size: 58,
                content: '{ "command": "npx", "args": ["@playwright/mcp@latest"] }',
              },
              { path: "roles/researcher.md", size: 127, content: null },
              { path: "skills/release-notes/SKILL.md", size: 840, content: null },
            ],
            // A seed that also runs commands first (its `[bootstrap]`).
            commands: String(args.seed ?? "").includes("bootstrap")
              ? [
                  {
                    name: "Check Python",
                    here: "python --version",
                    shell: "PowerShell",
                    elsewhere: "python3 --version",
                    otherShell: "Bash",
                    secrets: [],
                  },
                ]
              : [],
            commandsFinish: false,
          }
        : { steps: [], files: [] };
    case "principal_setup_status":
      // bolt is going through its setup steps; aria has finished with one
      // step failed.
      if (args.name === "bolt") {
        return {
          settingUp: false,
          running: true,
          setup: ["Install ripgrep", "Add the Playwright MCP server"],
          steps: [
            { callId: "c2", tool: "Fetch", line: "Fetch: https://github.com/microsoft/playwright-mcp", outcome: "ok" },
            { callId: "c3", tool: "Bash", line: "Bash: sudo apt install ripgrep", outcome: "error" },
            { callId: "c4", tool: "Bash", line: "Bash: cargo install ripgrep --root ~/.local", outcome: null },
          ],
          report: null,
          setupState: "running",
          results: [
            { step: "Install ripgrep", status: "pending", note: null },
            { step: "Add the Playwright MCP server", status: "pending", note: null },
          ],
        };
      }
      if (args.name === "aria") {
        return {
          settingUp: false,
          running: false,
          setup: ["Install ripgrep", "Add the Playwright MCP server"],
          steps: [],
          report: null,
          setupState: "done",
          results: [
            { step: "Install ripgrep", status: "ready", note: "`rg --version` prints 14.1.0" },
            {
              step: "Add the Playwright MCP server",
              status: "failed",
              note: "Node is not installed; run `brew install node`, then try again.",
            },
          ],
        };
      }
      return { settingUp: false, running: false, setup: [], steps: [], report: null, setupState: "none", results: [] };
    case "principal_setup_run":
      return null;
    case "principal_stop_setup":
      return true;
    case "principal_send_stream": {
      // A reply that takes a while: thinks, runs a tool, then writes.
      const emit = (msg: unknown) =>
        (args.onEvent as { onmessage?: (m: unknown) => void } | undefined)?.onmessage?.(msg);
      const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
      // The engine records which chat a message was about, on it and on the reply.
      const peko = String(args.name);
      const told = args.about as { channelId?: string; msgId?: string | null } | null | undefined;
      const about = told?.channelId
        ? { channel_id: told.channelId, ...(told.msgId ? { msg_id: told.msgId } : {}) }
        : null;
      mockRow(peko, "user:local", String(args.message), about);
      return (async () => {
        emit({ kind: "iteration", iteration: 1 });
        await wait(5000);
        emit({ kind: "toolStart", toolId: "t1", name: "Bash", input: null });
        await wait(5000);
        emit({ kind: "toolEnd", toolId: "t1", name: "Bash", success: true, durationMs: 5000, output: "" });
        emit({ kind: "iteration", iteration: 2 });
        await wait(1500);
        for (const word of "Here is what I found. This reply comes from the mock.".split(" ")) {
          emit({ kind: "chunk", delta: `${word} ` });
          await wait(250);
        }
        mockRow(peko, `principal:local:prin_${peko}`, "Here is what I found. This reply comes from the mock.", about);
        return null;
      })();
    }
    case "principal_log":
      return {
        principal: args.name,
        peer: "user:local",
        messages: messages(String(args.name ?? "aria")),
        next_cursor: null,
        has_more: false,
        channel: `dm_${String(args.name ?? "aria")}`,
      };
    case "principal_react":
      toggleReaction(String(args.to), String(args.emoji), "user:local", !!args.remove);
      return null;
    case "channel_react":
      mockGroupReacts.push({
        kind: "posted",
        channel: String(args.channelId),
        author: "user:local",
        parent: null,
        text: `mira reacted ${String(args.emoji)}`,
        at: new Date().toISOString(),
        msg_id: `r${mockGroupReacts.length}`,
        react: { to: String(args.to), emoji: String(args.emoji), ...(args.remove ? { remove: true } : {}) },
      });
      return null;
    // A copy each time, as the engine's answer is: the window keeps what it is given.
    case "channel_annotations": {
      const notes = notesOf(String(args.channelId));
      return { rev: notes.rev, annotations: [...notes.annotations] };
    }
    case "channel_annotate": {
      const notes = notesOf(String(args.channelId));
      if (args.remove) {
        const removed = notes.annotations.find((n) => n.id === args.id);
        if (removed) {
          notes.annotations = notes.annotations.filter((n) => n !== removed);
          notes.rev += 1;
        }
        return { rev: notes.rev, removed: removed ?? null };
      }
      const annotation: MockNote = {
        id: `ann_${Date.now()}`,
        on: String(args.on),
        ...(args.label ? { label: String(args.label) } : {}),
        text: String(args.text),
        by: "user:local:local",
        at: new Date().toISOString(),
      };
      // Your note with the same label on the same message is replaced.
      notes.annotations = [
        ...notes.annotations.filter(
          (n) => !(n.on === annotation.on && n.by === annotation.by && (n.label ?? "") === (annotation.label ?? "")),
        ),
        annotation,
      ];
      notes.rev += 1;
      return { rev: notes.rev, annotation };
    }
    case "channel_sit_in": {
      const sit = mockSitIns[String(args.channelId)];
      return sit ? { ...sit } : { on: "off", brief: "" };
    }
    case "channel_sit_in_set": {
      const channel = String(args.channelId);
      const was = mockSitIns[channel];
      if (args.on === "off") {
        delete mockSitIns[channel];
        return { on: "off", brief: was?.brief ?? "" };
      }
      const peko = args.principal ? pekos.find((p) => p.name === args.principal) : undefined;
      // A member of the conversation does not sit in on it (the mock's groups hold aria and bolt).
      if (peko && channel !== RIN.channelId && ["aria", "bolt"].includes(peko.name)) {
        throw `\`${peko.name}\` is a member of this conversation; a member does not sit in on it.`;
      }
      const next = {
        peko: peko ? { localId: peko.localId, name: peko.name } : was?.peko,
        on: args.on as "others" | "all",
        brief: typeof args.brief === "string" ? args.brief : (was?.brief ?? ""),
      };
      if (!next.peko) throw "Name the peko that sits in.";
      mockSitIns[channel] = next as (typeof mockSitIns)[string];
      return next;
    }
    case "principal_log_watch_start":
      return 1;
    case "principal_usage": {
      // A peko on another computer: its host's numbers, read only.
      if (!(args as { runtimeId?: string | null }).runtimeId) return mockUsage();
      const usage = mockUsage();
      return {
        state: { ...usage.state, cost_usd: 0.62, input_tokens: 48_200, output_tokens: 5_100, request_count: 23 },
        config: { ...usage.config, budget_per_cycle: 2 },
      };
    }
    case "principal_rename": {
      const { name, newName } = args as { name: string; newName: string };
      const peko = (setupPekos ?? pekos).find((p) => p.name === name);
      if (!peko) throw `[not_found] Peko '${name}' not found`;
      peko.name = newName;
      return peko;
    }
    case "peko_access_set": {
      const change = (args as { changes: { column: string; value?: string }[] }).changes[0];
      return {
        applied: "chg_mock",
        summary: `${change.column}: budget ${change.value ?? ""}`,
        risks: [],
        needs_confirm: false,
      };
    }
    case "usage_report":
      return mockUsageReport(args as Parameters<typeof mockUsageReport>[0]);
    case "principal_set_limits":
      mockLimits = (args as { config: typeof mockLimits }).config;
      return mockUsage();
    case "principal_access":
      return mockAccess;
    case "principal_set_access": {
      const a = args as { visitors: typeof mockAccess.visitors; people: typeof mockAccess.people };
      mockAccess = { ...mockAccess, visitors: a.visitors, people: a.people.map((p) => ({ ...p, display_name: mockAccess.known.find((k) => k.address === p.address)?.display_name ?? null })) };
      return mockAccess;
    }
    case "principal_turn_changes":
      return [];
    case "principal_undo_turn":
      return { restored: [], skipped: [] };
    case "principal_browser":
      return mockPekoBrowser(args as { name: string; verb: string; args?: Record<string, unknown> });
    case "shared_browser": {
      const { verb, args: asked } = args as { verb: string; args?: { site?: string; keep?: boolean } };
      if (verb === "sign_in") sharedBrowser = { ...sharedBrowser, signing_in: true };
      if (verb === "sign_in_done") sharedBrowser = { ...sharedBrowser, signing_in: false };
      if (verb === "keep_site" && asked?.site) {
        const others = sharedBrowser.kept_sites.filter((s) => s !== asked.site);
        sharedBrowser = { ...sharedBrowser, kept_sites: asked.keep ? [...others, asked.site].sort() : others };
      }
      return sharedBrowser;
    }
    case "principal_secret_requests":
      return [];
    case "principal_answer_secret":
      return args.decline ? "Declined." : "Saved.";
    case "principal_approvals":
    case "principal_permissions":
      return cmd === "principal_permissions" ? { permissions: [] } : [];
    case "channel_list":
      return channels.map((c) => ({ channelId: c.channelId, runtimeId: "local" }));
    case "channel_undelivered":
      return args.channelId === RIN.channelId ? ["r4"] : [];
    case "channel_get": {
      if (args.channelId === RIN.channelId) {
        return { channelId: RIN.channelId, name: "dm", creator: "user:local", createdAt: ago(3000), memberCount: 2, runtimeId: "local" };
      }
      const c = channels.find((x) => x.channelId === args.channelId);
      return c
        ? { channelId: c.channelId, name: c.name, creator: "user:local", createdAt: ago(600), memberCount: 3, runtimeId: "local" }
        : null;
    }
    case "channel_info": {
      const c = channels.find((x) => x.channelId === args.channelId) ?? channels[0];
      return {
        channelId: c.channelId,
        kind: "group",
        name: c.name,
        members: ["user:local", "principal:local:prin_aria", "principal:local:prin_bolt"],
        pekos: [
          { name: "aria", localId: "prin_aria", wake: "mention" },
          { name: "bolt", localId: "prin_bolt", wake: "human" },
        ],
        group: {
          homeHere: true,
          owner: "user:local",
          hubId: null,
          page: null,
          visibility: null,
          signed: true,
        },
        people: [
          { address: "user:local", aliases: [], kind: "user", name: "mira", you: true, here: true },
          { address: "principal:local:prin_aria", aliases: [], kind: "principal", name: "aria", you: false, here: true },
          { address: "principal:local:prin_bolt", aliases: [], kind: "principal", name: "bolt", you: false, here: true },
        ],
        createdAt: ago(600),
      };
    }
    case "channel_wakes": {
      const a = args as { perHour: string | null; perDay: string | null };
      if (a.perHour != null) mockWakes.perHour = a.perHour;
      if (a.perDay != null) mockWakes.perDay = a.perDay;
      return mockWakes;
    }
    case "channel_members":
      if (args.channelId === RIN.channelId) {
        return { channelId: RIN.channelId, members: ["user:local", RIN.peer], runtimeId: "local" };
      }
      return {
        channelId: args.channelId,
        members: ["user:local", "principal:local:prin_aria", "principal:local:prin_bolt"],
        runtimeId: "local",
      };
    case "channel_events": {
      const id = String(args.channelId);
      const all = id.startsWith("dm_") && id !== RIN.channelId
        ? messages(id.slice(3)).map(m => ({ kind: "posted", text: m.text, author: m.sender, msg_id: m.msgId, at: m.timestamp }))
        : channelEvents(id);
      if (typeof args.query !== "string") return all;
      const q = args.query.toLowerCase();
      return all.filter(
        (e) => e.kind === "posted" && typeof e.text === "string" && e.text.toLowerCase().includes(q),
      );
    }
    case "channel_events_page": {
      const all = channelEvents(String(args.channelId));
      const end = args.before == null ? all.length : Math.min(all.length, Number(args.before));
      const start = Math.max(0, end - Number(args.tail ?? 100));
      return {
        events: all.slice(start, end),
        ids: all.slice(start, end).map((_, i) => String(start + i)),
        firstId: end > start ? String(start) : null,
        hasMore: start > 0,
      };
    }
    case "group_transfer":
    case "group_rename":
      return null;
    case "channel_board":
      return board;
    case "model_list":
      return models;
    case "runtime_list":
      return [{ id: "local", name: "This computer", connectionType: "local", status: "connected" }];
    case "privacy_get":
      return privacy;
    case "privacy_set":
      privacy = args.choices as typeof privacy;
      return privacy;
    case "report_ui_error":
    case "usage_event":
      return null;
    case "settings_list":
      return settings;
    case "settings_get":
      return settings.find((s) => s.key === args.key)?.value ?? null;
    case "mods_list":
      return {
        installed: mockMods.map(m => m.theme).filter(m => mockInstalled.has(m.id)),
        active: mockActive,
        broken: [],
      };
    case "mod_install":
    case "mod_preview": {
      const mod = mockMods.find(m => m.manifest === args.manifest);
      if (!mod) throw new Error("Unknown test theme");
      if (cmd === "mod_preview") return mod.theme;
      mockActive = mod.theme.id;
      mockInstalled.add(mockActive);
      return null;
    }
    case "mod_select":
      mockActive = args.id as string | null;
      return null;
    case "mod_remove":
      mockInstalled.delete(String(args.id));
      if (mockActive === args.id) mockActive = null;
      return null;
    case "peko_home_dir":
      return setupHome;
    case "credential_list_generic":
      return [
        { id: "cred_1", namespace: "anthropic", name: "Anthropic key", kind: "api_key", hasKey: true, lastTestedOk: true },
      ];
    // The mock is signed out of PekoHub: no one's face or profile from there.
    case "hub_people":
      return [];
    case "hub_person": {
      const person = MOCK_PEOPLE.find((p) => p.handle === String(args.handle).replace(/^@/, ""));
      return person
        ? { id: `${person.handle}-account`, handle: person.handle, displayName: person.name, preset: "garden:fern", picture: null, bio: person.bio }
        : null;
    }
    case "community_hosting":
      return mockHosting(args.change as { pekoId: string; enabled: boolean } | undefined);
    case "hub_community":
      return mockCommunity(args.operation as CommunityOperation);
    case "hub_account":
      return mockSignedIn ? { handle: "mira", displayName: "Mira", avatar: null } : null;
    case "paired_phones":
    case "paired_phone_remove":
      return [
        { deviceId: "dev_mock1", name: "Mira's iPhone", platform: "ios", pairedAt: ago(60 * 26), lastSeen: ago(4) },
      ];
    case "phone_pair_start":
      return { svg: mockCode(), expiresAt: new Date(Date.now() + 10 * 60_000).toISOString() };
    case "local_user_account":
      return null;
    case "local_person":
      return { name: mockPersonName, handle: mockSignedIn ? "mira" : null, ...mockPersonProfile };
    case "credential_get_raw":
      return mockSignedIn && args.provider === "pekohub" ? JSON.stringify({ access_token: "mock" }) : null;
    case "person_name_set":
      mockPersonName = String(args.name).trim();
      return null;
    case "person_profile_set": {
      if (typeof args.bio === "string") mockPersonProfile.bio = args.bio.trim() || null;
      if (typeof args.avatar === "string") {
        mockPersonProfile.avatarChosen = args.avatar !== "";
        mockPersonProfile.avatar = args.avatar || "garden:tortoise";
      }
      return null;
    }
    case "person_avatar_set": {
      const hash = mockPictureHash(String(args.image));
      mockPictures.set(hash, `data:image/png;base64,${String(args.image)}`);
      mockPersonProfile.avatar = `img:${hash}`;
      mockPersonProfile.avatarChosen = true;
      return null;
    }
    case "hub_get": {
      const params = new URLSearchParams(window.location.search);
      const query = new Map((args.query as [string, string][] | null) ?? []);
      const words = (query.get("q") ?? "").toLowerCase().trim();
      const has = (...texts: (string | null | undefined)[]) =>
        !words || words.split(/\s+/).every((word) => texts.join(" ").toLowerCase().includes(word));
      // Posts (pekohub ADR-015, ADR-016). `?posts=none` on the preview's
      // address is a hub that has no posts to read.
      if (args.resource === "posts") {
        if (params.get("posts") === "none") {
          return { status: 404, body: JSON.stringify({ error: "not found" }) };
        }
        // Newest first, as the hub lists them.
        const posts = MOCK_POSTS.filter(
          (post) => (!query.get("kind") || post.kind === query.get("kind")) && has(post.title, post.body),
        ).sort((a, b) => b.createdAt.localeCompare(a.createdAt));
        return { status: 200, body: JSON.stringify({ posts, nextCursor: null }) };
      }
      // One search over everything people chose to show (hub ADR-016).
      // `?hub=old` is a PekoHub from before it: seeds in `items` and the
      // exact IDs, nothing grouped.
      if (args.resource === "search") {
        const id = /^@?([a-z0-9._-]+)\/([a-z0-9._-]+)$/i.exec(query.get("q") ?? "");
        const hit = id ? mockPublicPeko(id[1], id[2])?.liveInstance : null;
        const exact = hit
          ? [
              {
                kind: "peko",
                id: `@${id![1]}/${id![2]}`,
                owner: id![1],
                name: id![2],
                displayName: hit.publicName,
                description: hit.description,
                avatar: hit.avatar,
                status: hit.status,
                url: `https://pekohub.ai/${id![1]}/${id![2]}`,
              },
            ]
          : [];
        const seeds = hit ? [] : MOCK_SEEDS.filter((seed) => has(seed.name, seed.displayName, seed.description));
        if (params.get("hub") === "old") {
          return {
            status: 200,
            body: JSON.stringify({ queryKind: hit ? "peko" : "text", exact, items: seeds, total: seeds.length }),
          };
        }
        const kinds = (query.get("kinds") ?? "service,post,peko,person,seed,mod").split(",");
        const of = <T,>(kind: string, rows: T[]) => (kinds.includes(kind) && !hit ? rows : []);
        const groups = {
          mods: of("mod", mockMods.filter(m => has(m.theme.name, "Peko Chat theme mods"))),
          services: of("service", MOCK_SERVICES.filter((p) => has(p.name, p.about, p.owner.name, ...p.topics, p.place))),
          posts: of("post", MOCK_POSTS.filter((post) => has(post.title, post.body)).map((post) => ({ type: "post", ...post }))),
          pekos: of("peko", MOCK_PEKOS.filter((p) => has(p.name, p.description, p.owner.name))),
          people: of("person", MOCK_PEOPLE.filter((p) => has(p.name, p.handle, p.bio))),
          seeds: of("seed", seeds.map((seed) => ({ type: "seed", ...seed, can: [seed.price ? "buy" : "grow"] }))),
        };
        return {
          status: 200,
          body: JSON.stringify({
            q: query.get("q") ?? "",
            queryKind: hit ? "peko" : "text",
            exact,
            groups,
            more: { services: false, posts: false, pekos: false, people: false, seeds: groups.seeds.length >= 5 },
            items: seeds,
            total: seeds.length,
          }),
        };
      }
      if (args.resource !== "seeds") return null;
      return {
        status: 200,
        body: JSON.stringify({
          items: MOCK_SEEDS.filter((seed) => seed.namespace === "peko").map((seed) => ({ owner: seed.namespace, ...seed })),
          total: 5,
        }),
      };
    }
    // What a link to PekoHub names (cards under a message), as the Hub's
    // public page data.
    case "hub_look": {
      const look = args.look as { kind: string; id?: string; owner?: string; name?: string };
      const found =
        look.kind === "post"
          ? MOCK_POSTS.find((post) => post.id === look.id) && { post: MOCK_POSTS.find((post) => post.id === look.id), replies: [] }
          : look.kind === "seed"
            ? MOCK_SEEDS.filter((seed) => seed.namespace === look.owner && seed.name === look.name).map((seed) => ({
                owner: { handle: seed.namespace, displayName: seed.namespace === "peko" ? "Peko" : seed.namespace },
                name: seed.name,
                displayName: seed.displayName,
                description: seed.description,
                price: seed.price ?? null,
                pullCount: { allTime: seed.pullCount, weekly: 12 },
              }))[0]
            : mockPublicPeko(String(look.owner), String(look.name));
      return found
        ? { status: 200, body: JSON.stringify(found) }
        : { status: 404, body: JSON.stringify({ error: "not found" }) };
    }
    // Being found in the Hub's search (hub ADR-016): yours, and a peko's.
    case "hub_listing_get":
      return { status: 200, body: JSON.stringify({ listed: mockListing.person }) };
    case "hub_listing_set":
      mockListing.person = !!args.listed;
      return { status: 200, body: JSON.stringify({ listed: mockListing.person }) };
    case "hub_peko_listing_set": {
      const was = mockListing.pekos[String(args.hubId)] ?? { listed: false, service: null };
      const next = {
        listed: !!args.listed,
        service: args.keepService ? was.service : ((args.service as Record<string, unknown> | null) ?? null),
      };
      mockListing.pekos[String(args.hubId)] = next;
      return { status: 200, body: JSON.stringify(next) };
    }
    case "hub_seed":
      return { status: 200, body: `name = "${String(args.name)}"\npersona = "A starter peko."\n` };
    // `?update=1` on the preview's address offers an update; `?update=package`
    // offers one this install can't apply itself.
    case "update_check": {
      const offer = new URLSearchParams(window.location.search).get("update");
      return { current: "0.1.5", available: offer ? "0.1.6" : null, canInstall: offer !== "package" };
    }
    case "update_install":
      return new Promise((_resolve, reject) => setTimeout(() => reject(new Error("mock: no update to install")), 1500));
    case "hub_notifications":
      return { status: 200, body: JSON.stringify({ items: [], unread: 0 }) };
    // Who is answering (runtime ADR-140): for a while after the page
    // loads, bolt answers you and aria answers in a group, so each place
    // that shows it can be seen.
    case "answering": {
      const secs = Math.floor((Date.now() - now) / 1000);
      if (secs > 40) return [];
      const phase = ["thinking", "working", "writing"][Math.floor(secs / 6) % 3];
      const since = new Date(now).toISOString();
      return [
        { channel: "dm_bolt", actor: "principal:local:prin_bolt", phase, since },
        { channel: "chan_launch", actor: "principal:local:prin_aria", phase, since },
      ];
    }
    // Who is answering and typing (runtime ADR-161): the same peko turns,
    // and maya typing in the launch group for a while.
    case "activity": {
      const secs = Math.floor((Date.now() - now) / 1000);
      const since = new Date(now).toISOString();
      const phase = ["thinking", "working", "writing"][Math.floor(secs / 6) % 3];
      const answering =
        secs > 40
          ? []
          : [
              { channel: "dm_bolt", actor: "principal:local:prin_bolt", phase, since },
              { channel: "chan_launch", actor: "principal:local:prin_aria", phase, since },
            ];
      const typing = secs > 30 ? [] : [{ channel: "chan_launch", actor: "user:hub:maya", started: since }];
      return { answering, typing };
    }
    case "channel_typing":
      return mockTypingShown;
    case "typing_settings": {
      const { enabled } = (args ?? {}) as { enabled?: boolean | null };
      if (typeof enabled === "boolean") mockTypingShown = enabled;
      return { account: "user:hub:you", enabled: mockTypingShown };
    }
    case "read_state":
      return [
        ...["aria", "bolt"].map((name, i) => ({
          channel: `dm_${name}`,
          kind: "dm",
          peerKind: "principal",
          peerLocalId: `prin_${name}`,
          unread: 0,
          marked: true,
          lastAt: ago(i === 0 ? 5 : 300),
        })),
        // A person sits among the pekos, by when they last wrote.
        {
          channel: RIN.channelId,
          kind: "dm",
          peerKind: "user",
          peerHubId: RIN.account,
          unread: 0,
          marked: true,
          lastAt: ago(40),
          annotationsRev: notesOf(RIN.channelId).rev,
          sitIn: mockSitIns[RIN.channelId]
            ? { ...mockSitIns[RIN.channelId].peko, on: mockSitIns[RIN.channelId].on }
            : null,
        },
        // Groups, for who sits in on them and their notes.
        ...channels.map((c) => ({
          channel: c.channelId,
          kind: "group",
          unread: 0,
          marked: true,
          lastAt: ago(30),
          annotationsRev: notesOf(c.channelId).rev,
          sitIn: mockSitIns[c.channelId]
            ? { ...mockSitIns[c.channelId].peko, on: mockSitIns[c.channelId].on }
            : null,
        })),
      ];
    case "person_dms":
      return [{ ...RIN, waiting: false }];
    case "dm_requests":
    case "group_invitations":
    case "person_groups":
    case "blocked_people":
    case "remote_peko_undelivered":
      return [];
    // ChatGPT plan sign-in (runtime ADR-115): done on the second ask.
    case "chatgpt_sign_in_start":
      planPolls = 0;
      return { flowId: "mock-flow", url: "https://auth.openai.com/api/accounts/authorize?mock" };
    case "chatgpt_sign_in_status":
      planPolls += 1;
      return planPolls < 2
        ? { state: "waiting" }
        : {
            state: "done",
            credentialId: "mock-plan-credential",
            account: "you@example.com",
            models: [
              { slug: "gpt-6.2-sol", displayName: "GPT-6.2-Sol", reported: { context_window: 272000 } },
              { slug: "gpt-6-luna", displayName: "GPT-6-Luna" },
            ],
          };
    case "chatgpt_sign_in_cancel":
      return null;
    case "provider_list": {
      const bundled = [
        { id: "openai", name: "OpenAI", baseUrl: "https://api.openai.com/v1", apiFormat: "openai_responses", auth: ["key"], keyUrl: "https://platform.openai.com/api-keys", hasBalance: false, source: "bundled" },
        { id: "openai-chatgpt-plan", name: "OpenAI (ChatGPT plan)", baseUrl: "https://api.openai.com/v1", apiFormat: "openai_responses", auth: ["plan"], hasBalance: false, source: "bundled" },
        { id: "anthropic", name: "Anthropic", baseUrl: "https://api.anthropic.com", apiFormat: "anthropic_messages", auth: ["key"], keyUrl: "https://console.anthropic.com/settings/keys", hasBalance: false, source: "bundled" },
        { id: "google", name: "Google Gemini", baseUrl: "https://generativelanguage.googleapis.com/v1beta/openai", apiFormat: "openai_completions", auth: ["key"], keyUrl: "https://aistudio.google.com/apikey", hasBalance: false, source: "bundled" },
        { id: "deepseek", name: "DeepSeek", baseUrl: "https://api.deepseek.com", apiFormat: "openai_completions", auth: ["key"], keyUrl: "https://platform.deepseek.com/api_keys", hasBalance: true, source: "bundled" },
        { id: "openrouter", name: "OpenRouter", baseUrl: "https://openrouter.ai/api/v1", apiFormat: "openai_completions", auth: ["key"], keyUrl: "https://openrouter.ai/keys", hasBalance: true, source: "bundled" },
        { id: "zai-coding-plan", name: "Z.AI (GLM) coding plan", baseUrl: "https://api.z.ai/api/coding/paas/v4", apiFormat: "openai_completions", auth: ["key"], hasBalance: false, source: "bundled" },
        { id: "ollama", name: "Ollama (this computer)", baseUrl: "http://localhost:11434/v1", apiFormat: "openai_completions", auth: ["none"], hasBalance: false, source: "bundled" },
      ];
      const search = String((args as { search?: string | null }).search ?? "").toLowerCase();
      if (!search) return bundled;
      // A search adds what models.dev knows.
      const more = [
        { id: "xiaomi", name: "Xiaomi MiMo", baseUrl: "https://api.xiaomimimo.com/v1", apiFormat: "openai_completions", auth: ["key"], hasBalance: false, source: "models_dev" },
        { id: "nebius", name: "Nebius AI Studio", baseUrl: "https://api.studio.nebius.ai/v1", apiFormat: "openai_completions", auth: ["key"], hasBalance: false, source: "models_dev" },
      ];
      return [...bundled, ...more].filter(
        (p) =>
          p.name.toLowerCase().includes(search) ||
          p.id.includes(search) ||
          p.baseUrl.includes(search),
      );
    }
    case "model_balance":
      return String((args as { id?: string }).id ?? "").includes("deepseek")
        ? { balance: { remaining: 18.4, currency: "USD" } }
        : {
            limits: {
              requestsRemaining: 41,
              requestsLimit: 50,
              tokensRemaining: 6_200,
              tokensLimit: 40_000,
              requestsResetAt: new Date(Date.now() + 40_000).toISOString(),
              tokensResetAt: new Date(Date.now() + 3 * 60_000).toISOString(),
              seenAt: new Date(Date.now() - 5 * 60_000).toISOString(),
            },
          };
    case "model_discover":
      // One model the endpoint describes, one models.dev knows, one neither.
      return [
        {
          id: "kimi-for-coding",
          displayName: "K2.8 Preview",
          reported: {
            context_window: 1048576,
            image_input: true,
            video_input: true,
            thinking: { supported: true, required: true, efforts: ["low", "high", "max"] },
          },
          suggested: { max_output_tokens: 32768 },
        },
        {
          id: "glm-5.3",
          reported: {},
          suggested: {
            context_window: 1000000,
            max_output_tokens: 131072,
            image_input: false,
            pricing: { input_per_million: 0.75, output_per_million: 3.3, cache_read_per_million: 0.18 },
          },
        },
        { id: "glm-5.4", reported: {} },
      ];
    case "scheduled_list":
      return mockScheduled;
    case "scheduled_add": {
      const message = {
        id: `s${Date.now()}`,
        target: args.target,
        text: String(args.text ?? ""),
        attachments: (args.attachments as string[] | undefined) ?? [],
        model: args.model ?? null,
        reply_to: args.replyTo ?? null,
        deliver_at: String(args.deliverAt),
        created_at: new Date().toISOString(),
        error: null,
      };
      mockScheduled = [...mockScheduled, message].sort((a, b) =>
        String(a.deliver_at).localeCompare(String(b.deliver_at)),
      );
      return message;
    }
    case "scheduled_update": {
      mockScheduled = mockScheduled.map((m) =>
        m.id === args.id
          ? {
              ...m,
              ...(args.text != null && { text: String(args.text) }),
              ...(args.deliverAt != null && { deliver_at: String(args.deliverAt), error: null }),
            }
          : m,
      );
      return mockScheduled.find((m) => m.id === args.id);
    }
    case "scheduled_cancel":
    case "scheduled_send_now":
      mockScheduled = mockScheduled.filter((m) => m.id !== args.id);
      return null;
    // The mock has no disk: it says where the export would have gone.
    case "messages_export":
      return `C:\\Users\\you\\Downloads\\${String(args.suggestedName)}`;
    default:
      return null;
  }
}

/** What the mock engine calls you (runtime ADR-124). */
let mockPersonName = "mira";
/** The person's profile here: a preset picked for them, and no bio yet. */
const mockPersonProfile: { avatar: string | null; avatarChosen: boolean; bio: string | null } = {
  avatar: "garden:tortoise",
  avatarChosen: false,
  bio: null,
};

/** Pictures "uploaded" in the mock, by a made-up 26-character name. */
const mockPictures = new Map<string, string>();
function mockPictureHash(text: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < text.length; i++) h = Math.imul(h ^ text.charCodeAt(i), 0x01000193) >>> 0;
  const alphabet = "abcdefghijklmnopqrstuvwxyz234567";
  let out = "";
  for (let i = 0; i < 26; i++) {
    out += alphabet[(h >>> (i % 27)) & 31];
    h = Math.imul(h ^ i, 0x01000193) >>> 0;
  }
  return out;
}

export function installMockIpc() {
  mockWindows("main");
  mockIPC(
    (cmd, payload) => {
      const result = handle(cmd, (payload ?? {}) as Record<string, unknown>);
      if (cmd.startsWith("plugin:") && result === null) return 0;
      return result;
    },
    { shouldMockEvents: true },
  );
  // Pages come from the dev server (`mockPages` in vite.config.ts), which
  // serves them as the app's `pekopage:` protocol would.
  const internals = (window as unknown as { __TAURI_INTERNALS__: Record<string, unknown> }).__TAURI_INTERNALS__;
  internals.convertFileSrc = (path: string, protocol = "asset") =>
    protocol === "pekopage"
      ? `/mock-pekopage/${encodeURIComponent(path)}`
      : `${protocol}://localhost/${encodeURIComponent(path)}`;
}
