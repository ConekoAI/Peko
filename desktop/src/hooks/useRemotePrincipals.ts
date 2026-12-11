import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import {
  hubWebOrigin,
  pekohubListAccessiblePekos,
  remotePrincipalAdd,
  remotePrincipalAdopt,
  remotePrincipalAdoptDms,
  remotePrincipalList,
  remotePrincipalRemove,
  remotePrincipalResolve,
  runtimeDid,
  remotePekoUndelivered,
  type AccessiblePrincipal,
  type RemotePrincipalResolveResult,
  type RemotePrincipalSummary,
} from "../lib/api";
import { usePrincipalStatus } from "./usePrincipalStatus";
import { pekoIdentity, type PekoIdentity } from "../lib/pekoIdentity";

/**
 * PR #4: list the desktop's remote-principal table. The query key
 * is stable across mounts so React Query can dedupe the IPC round-
 * trip when the sidebar mounts alongside the chat.
 */
export function useRemotePrincipals() {
  return useQuery({
    queryKey: ["remote-principals"],
    queryFn: () => remotePrincipalList(),
    staleTime: 30_000,
    refetchOnWindowFocus: false,
  });
}

export type { RemotePrincipalSummary, RemotePrincipalResolveResult, AccessiblePrincipal };

/**
 * A remote peko as the app shows it: its saved record, its live status
 * from the hub, and its face — the avatar its runtime announced and
 * the accent its owner sees (keyed by its id on that runtime). `record`
 * is undefined for a peko on this runtime or one no longer saved.
 */
export function useRemotePeko(runtimeId: string | undefined, name: string) {
  const { data: remotes } = useRemotePrincipals();
  const record =
    runtimeId && runtimeId !== "local"
      ? remotes?.find((r) => r.runtimeId === runtimeId && r.principalName === name)
      : undefined;
  const status = usePrincipalStatus(
    record ? record.runtimeId : "local",
    name,
    record?.owner,
    record?.hubUrl,
    record?.hubId,
  );
  const profile = record ? status.data?.profile : undefined;
  const identity: PekoIdentity = pekoIdentity({
    name,
    localId: profile?.localId ?? undefined,
    avatar: profile?.avatar,
    // Runtime ADR-137 D4: its own picture comes from its computer, found
    // by its PekoHub ID; PekoHub's copy stands in for a public one.
    source: {
      hubId: record?.hubId ?? null,
      public: record?.exposure === "public",
    },
  });
  return {
    record,
    status,
    identity,
    description: profile?.description ?? record?.description ?? null,
    /** What it is called on screen (runtime ADR-142 D7): its display name, else its handle. */
    title: profile?.displayName?.trim() || record?.displayName?.trim() || name,
  };
}

/**
 * Translate a share URL into a `RemotePrincipalResolveResult` so the
 * modal can show a confirmation card before the user clicks "Add".
 * The query is enabled only when the URL parses to the right shape;
 * `parseShareUrl` is a tiny inline helper that mirrors the Rust
 * `parse_share_url` rules.
 *
 * Accepted shapes:
 *   - `/{owner}/{name}`                     — the peko's page (pekohub
 *                                             ADR-009, amended 2026-11-28)
 *   - `/v1/public/pekos/{owner}/{name}`     — current API URL form
 *   - `/v1/public/principals/{owner}/{name}`— legacy API URL form
 * Each accepts an optional `?token=...` invite-token query. The older
 * pages (`/@{owner}/{name}`, `/peko/…`, `/p/…`) are retired with the
 * website's.
 */
export function parseShareUrl(raw: string):
  | { hubUrl: string; owner: string; principalName: string; inviteToken?: string }
  | null {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") return null;
  const path = url.pathname.replace(/\/$/, "").replace(/^\/v1\/public\/(?:pekos|principals)(?=\/)/, "");
  const token = url.searchParams.get("token") ?? undefined;
  // /{owner}/{name} — the owner is a handle, which a link may capitalise.
  const page = path.match(/^\/([a-z0-9][a-z0-9_-]*)\/([^/]+)$/i);
  if (!page) return null;
  return {
    hubUrl: url.origin,
    owner: page[1].toLowerCase(),
    principalName: decodeURIComponent(page[2]),
    inviteToken: token,
  };
}

/** A peko's ID as people write it (pekohub ADR-009): `@alice/ada`. */
const PEKO_ID = /^@([a-z0-9][a-z0-9_-]{0,127})\/([A-Za-z0-9][A-Za-z0-9_-]{0,63})$/i;

/**
 * What someone typed into "add a peko", as a share link: a link stays as
 * it is; a peko's ID, `@alice/ada`, becomes its page on `hubUrl`'s website,
 * `/alice/ada`.
 */
export function shareLinkFromInput(input: string, hubUrl: string): string {
  const text = input.trim();
  const id = text.match(PEKO_ID);
  if (!id) return text;
  return `${hubWebOrigin(hubUrl)}/${id[1].toLowerCase()}/${id[2]}`;
}

/**
 * Resolver used by the modal's "Check" step. We don't auto-call
 * the hub on every keystroke — the form only invokes the IPC
 * resolver when the user explicitly clicks the check button.
 */
export function useRemotePrincipalResolve() {
  return useMutation({
    mutationFn: (shareUrl: string) => remotePrincipalResolve(shareUrl),
  });
}

/**
 * Add a remote principal to the desktop's table. The run-time
 * re-resolves the principal against the hub (so the persisted row
 * reflects the latest canonical fields) and then writes the JSON
 * file. Invalidates the cache so the sidebar updates.
 */
export function useRemotePrincipalAdd() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (shareUrl: string) => remotePrincipalAdd(shareUrl),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["remote-principals"] });
    },
  });
}

/**
 * Remove a remote principal. The row leaves the cached list at once (a
 * chat open on it then leaves its address) and the list is read again.
 */
export function useRemotePrincipalRemove() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (args: {
      hubUrl: string;
      owner: string;
      principalName: string;
    }) => remotePrincipalRemove(args),
    onSuccess: (_removed, args) => {
      qc.setQueryData<RemotePrincipalSummary[]>(["remote-principals"], (list) =>
        list?.filter(
          (r) =>
            !(
              r.hubUrl === args.hubUrl &&
              r.owner === args.owner &&
              r.principalName === args.principalName
            ),
        ),
      );
      qc.invalidateQueries({ queryKey: ["remote-principals"] });
    },
  });
}

// ─── Accessible pekos (pekohub ADR-005) ──────────────────────────
//
// The hub's `/v1/me/accessible-pekos` endpoint replaced
// `/v1/me/accessible-principals` (old path is 404) and narrowed in
// semantics: it now returns the caller's own pekos plus
// `private`-exposure entries they can reach — not "shared with me"
// in the old sense. Grouping copy should say "accessible" / "My
// private pekos", not "shared".

/**
 * List the pekos the signed-in user can reach on `hubUrl`
 * (owner-only + private exposure). The query is disabled until both
 * a hub URL and an access token are supplied — callers source those
 * from the PekoHub OAuth bundle (`usePekohubBundle` /
 * `loadOAuthBundle` in `useRuntimes.ts`) and the
 * `pekohub.base_url` setting.
 */
export function useAccessiblePrincipals(hubUrl?: string, accessToken?: string) {
  return useQuery({
    queryKey: ["accessible-principals", hubUrl ?? null],
    enabled: !!hubUrl && !!accessToken,
    queryFn: () => pekohubListAccessiblePekos(hubUrl!, accessToken!),
    // Your pekos on other computers come and go online as those
    // computers wake and sleep: read again on focus and every 30 s.
    staleTime: 15_000,
    refetchInterval: 30_000,
    refetchOnWindowFocus: true,
  });
}

/**
 * This computer's runtime DID, from its engine: your account lists each
 * peko with the DID of the computer it runs on. Undefined until read (or
 * when the engine can't say), and then nothing is decided by it.
 */
export function useThisRuntimeDid() {
  return useQuery({
    queryKey: ["runtime-did"],
    queryFn: runtimeDid,
    staleTime: Infinity,
    retry: false,
  });
}

/**
 * Save one of your own pekos on another computer (from your account's
 * list) so it sits in Chats like a peko of this computer.
 */
export function useRemotePrincipalAdopt() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ hubUrl, peko }: { hubUrl: string; peko: AccessiblePrincipal }) =>
      remotePrincipalAdopt(hubUrl, peko),
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["remote-principals"] });
    },
  });
}

/**
 * Which of `own` (your account's pekos) to save as remote pekos: those
 * with a Hub ID that live on another computer (not one of `here`, this
 * computer's pekos, by Hub ID or local id) and aren't saved under that
 * name as yours yet (one first saved from a DM becomes yours). Never one
 * your account lists on this computer (`thisRuntime`, its DID): this
 * computer's engine is the authority on its pekos, and one listed here
 * that it doesn't have was removed — your account lists it until the
 * engine next tells PekoHub.
 */
export function ownPekosToAdopt(
  own: AccessiblePrincipal[],
  here: { hubId?: string | null; localId?: string }[],
  saved: RemotePrincipalSummary[],
  thisRuntime?: string | null,
): AccessiblePrincipal[] {
  const hereHub = new Set(here.map((p) => p.hubId).filter(Boolean));
  const hereLocal = new Set(here.map((p) => p.localId).filter(Boolean));
  return sameNameCollapsed(own, saved).filter(
    (p) =>
      !!p.hubId &&
      !(thisRuntime && p.runtimeId === thisRuntime) &&
      !hereHub.has(p.hubId) &&
      !(p.localId && hereLocal.has(p.localId)) &&
      !saved.some(
        (r) => r.hubId === p.hubId && r.principalName === p.principalName && r.fromAccount,
      ),
  );
}

/**
 * One peko per name. The app keeps one entry per name, and an account can
 * list several pekos with the same name: a peko re-created after its
 * computer was wiped leaves the old one behind, offline for good
 * (2026-11-08 field test: the app showed a stale "kit" whose chat and
 * approvals went nowhere). Of each name, keep the one online, else the
 * one already saved (so the entry doesn't flip between leftovers), else
 * the first listed.
 */
function sameNameCollapsed(
  own: AccessiblePrincipal[],
  saved: RemotePrincipalSummary[],
): AccessiblePrincipal[] {
  const best = new Map<string, AccessiblePrincipal>();
  const rank = (p: AccessiblePrincipal) =>
    p.status === "online"
      ? 2
      : saved.some((r) => r.hubId === p.hubId && r.principalName === p.principalName)
        ? 1
        : 0;
  for (const p of own) {
    const current = best.get(p.principalName);
    if (!current || rank(p) > rank(current)) {
      best.set(p.principalName, p);
    }
  }
  return own.filter((p) => best.get(p.principalName) === p);
}

/**
 * Your messages to the remote peko `name` that haven't reached it yet,
 * by message id: its computer has been asleep or off since. Read often
 * while that computer is `offline`, now and then otherwise (a link that
 * just dropped holds messages too).
 */
export function useUndeliveredMessages(
  runtimeId: string,
  name: string,
  remote: boolean,
  offline: boolean,
) {
  return useQuery({
    queryKey: ["remote-undelivered", runtimeId, name],
    enabled: remote && !!name,
    queryFn: () => remotePekoUndelivered(name, runtimeId),
    refetchInterval: offline ? 5_000 : 30_000,
  });
}

/** Days a computer can be away before its pekos are set aside. */
export const AWAY_AFTER_DAYS = 3;

/**
 * Whether `remote`, one of your pekos on another computer, has been away
 * long enough to set aside in the list: your account lists it offline,
 * last seen over [`AWAY_AFTER_DAYS`] ago. Leftovers of wiped or retired
 * computers stay there for good (2026-11-09 field test: kit, zed and ada
 * sat beside the live peko); a computer that comes back brings its pekos
 * back to the list.
 */
export function longAway(
  remote: RemotePrincipalSummary,
  own: AccessiblePrincipal[] | undefined,
  now: number = Date.now(),
): boolean {
  if (!remote.fromAccount || !remote.hubId) return false;
  const listed = own?.find((p) => p.hubId === remote.hubId);
  if (!listed || listed.status === "online" || !listed.lastSeenAt) return false;
  const seen = Date.parse(listed.lastSeenAt);
  return !isNaN(seen) && now - seen > AWAY_AFTER_DAYS * 24 * 3_600_000;
}

/**
 * Hub IDs of your account's pekos whose computer is not on your device
 * list (runtime ADR-111). PekoHub lists a peko under your account because
 * its computer registered there, but nothing is sealed to that computer
 * and nothing it says as you is acted on until it joins the list, so its
 * pekos are hidden until then. Nothing is hidden until this computer holds
 * the list and is on it, nor a peko whose computer PekoHub doesn't name.
 */
export function pekosOnUnlistedComputers(
  own: AccessiblePrincipal[] | undefined,
  devices: { onList: boolean; devices: { id: string; kind: string }[] } | undefined,
): Set<string> {
  if (!own || !devices?.onList) return new Set();
  const listed = new Set(devices.devices.filter((d) => d.kind === "computer").map((d) => d.id));
  return new Set(
    own.filter((p) => p.hubId && p.runtimeId && !listed.has(p.runtimeId)).map((p) => p.hubId),
  );
}

/**
 * Whether this computer is linked to the account the app is signed in
 * as, so that account's pekos are yours here: `undefined` while either is
 * unknown, `false` when it is linked to another account or to none. Signed
 * in as one account on a computer another has (PekoHub refuses to link
 * it), the app listed the signed-in account's pekos as yours, and its
 * chats with them went out as the computer's account (2026-12-11).
 */
export function signedInHere(
  account: { id?: string | null } | null | undefined,
  linked: { id: string } | null | undefined,
): boolean | undefined {
  if (account === null || linked === null) return false;
  if (!account?.id || !linked) return undefined;
  return account.id === linked.id;
}

/**
 * Saved pekos of the signed-in account (`fromAccount`, by its handle)
 * while this computer is linked to another one: they aren't yours here,
 * so they leave the list. Nothing when not linked at all, or linked to
 * this account.
 */
export function pekosOfAnotherAccount(
  saved: RemotePrincipalSummary[],
  account: { id?: string | null; handle: string } | null | undefined,
  linked: { id: string } | null | undefined,
): RemotePrincipalSummary[] {
  if (!account?.id || !linked || account.id === linked.id) return [];
  return saved.filter((r) => r.fromAccount && r.owner === account.handle);
}

/**
 * Saved pekos of yours (`fromAccount`) that your account no longer
 * lists — deleted, made local-only, or given to someone else on their
 * computer — so they leave this computer's list too. So does one your
 * account lists on this computer (`thisRuntime`, its DID): it is a peko
 * of this computer, listed as one while the engine has it and gone when
 * it doesn't, never one on another computer.
 */
export function ownPekosToForget(
  own: AccessiblePrincipal[],
  hubUrl: string,
  saved: RemotePrincipalSummary[],
  thisRuntime?: string | null,
): RemotePrincipalSummary[] {
  const listed = new Map(own.filter((p) => p.hubId).map((p) => [p.hubId, p]));
  const sameHub = (url: string) => url.replace(/\/+$/, "") === hubUrl.replace(/\/+$/, "");
  return saved.filter((r) => {
    if (!r.fromAccount || !r.hubId || !sameHub(r.hubUrl)) return false;
    const peko = listed.get(r.hubId);
    return !peko || (!!thisRuntime && peko.runtimeId === thisRuntime);
  });
}

/**
 * Keep the pekos you have DMs with on other computers in the list: the
 * runtime's DMs (opened here or followed from your other computers) are
 * saved as remote pekos, checked on focus and every minute while this
 * computer is signed in to `hubUrl`.
 */
export function useAdoptPekoDms(hubUrl: string | undefined) {
  const qc = useQueryClient();
  return useQuery({
    queryKey: ["adopt-peko-dms", hubUrl ?? null],
    enabled: !!hubUrl,
    queryFn: async () => {
      const added = await remotePrincipalAdoptDms(hubUrl!);
      if (added > 0) await qc.invalidateQueries({ queryKey: ["remote-principals"] });
      return added;
    },
    refetchInterval: 60_000,
    refetchOnWindowFocus: true,
    retry: false,
  });
}
