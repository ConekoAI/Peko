import { emit, listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrent as getCurrentDeepLinks } from "@tauri-apps/plugin-deep-link";

import { offerMod } from "./mods";
import { remotePrincipalAdd } from "./api";
import { t } from "../i18n";
import { parseShareUrl } from "../hooks/useRemotePrincipals";

/**
 * PR #6: deep-link handler for share URLs from chat apps / browsers.
 *
 * Mod links carry a small manifest for owner preview. Two share URL shapes are accepted:
 *
 * 1. `peko://add-peko?url=<encoded share URL>`
 *    The explicit "share with peko-desktop" link form, generated
 *    by the SPA when the user clicks "Add to my desktop" on a
 *    discover card (PR #8). The inner URL is always a pekohub
 *    share URL (canonical or legacy API form). The legacy
 *    `peko://add-principal?url=...` form is still accepted on
 *    receipt but never emitted.
 *
 * 2. `https://<hub>/<owner>/<name>?token=<optional>`
 *    The pekohub share link itself — the peko's page (pekohub
 *    ADR-009, amended 2026-11-28).
 *    When the OS hands this to the desktop (because the user has
 *    peko-desktop installed and the link was clicked from another
 *    app), the desktop treats it as an add request directly.
 *
 * Both paths converge on `addByDeepLink(url)` which (a) parses the
 * URL through the same `parseShareUrl` rule the modal uses, (b)
 * calls `remotePrincipalAdd` so the HubRemoteClient is registered
 * in AppState, and (c) emits `deep-link-handled` so the React
 * layer can navigate to the new principal's chat.
 */

/**
 * Parsed result of a deep-link URL. `null` means the URL didn't
 * match either expected shape — the caller surfaces a visible
 * "unsupported link" error to the user.
 *
 * The `add-principal` kind is an internal machine identifier and
 * keeps its name even though the emitted deep link is now
 * `peko://add-peko` — it covers both the current and the legacy
 * `peko://add-principal` forms.
 */
export type DeepLinkIntent =
  | { kind: "install-mod"; manifest: string }
  | { kind: "add-principal"; shareUrl: string }
  | { kind: "pekohub-share"; shareUrl: string }
  | { kind: "community"; slug: string; channel?: string; invite?: string };

/**
 * Parse a raw URL into a `DeepLinkIntent`. Pure function — no
 * side effects, no network. Used both by the live deep-link
 * handler and by unit tests.
 */
export function parseDeepLink(raw: string): DeepLinkIntent | null {
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }

  // Shape 1: `peko://add-peko?url=...` (current) or
  // `peko://add-principal?url=...` (legacy — accepted on receipt,
  // never emitted).
  if (url.protocol === "peko:") {
    if (url.hostname === "install-mod") {
      const manifest = url.searchParams.get("manifest");
      if (!manifest || manifest.length > 1024 || url.username || url.password || url.port ||
          url.hash || (url.pathname && url.pathname !== "/") || url.searchParams.size !== 1) return null;
      return { kind: "install-mod", manifest };
    }
    // `peko://c/<community>[/<channel>][?invite=<code>]` opens a community
    // (ADR-159 D2a); the website offers it beside channels and invite links.
    if (url.hostname === "c") {
      const slug = /^[a-z0-9]+(-[a-z0-9]+)*$/;
      const [community, channel, ...rest] = url.pathname.split("/").filter(Boolean);
      const invite = url.searchParams.get("invite") ?? undefined;
      if (!community || !slug.test(community) || (channel && !slug.test(channel)) || rest.length) return null;
      if (url.username || url.password || url.port || url.hash) return null;
      if (invite !== undefined && !/^[A-Za-z0-9_-]{16,64}$/.test(invite)) return null;
      return { kind: "community", slug: community, ...(channel && { channel }), ...(invite && { invite }) };
    }
    if (url.hostname !== "add-peko" && url.hostname !== "add-principal") {
      return null;
    }
    const inner = url.searchParams.get("url");
    if (!inner) return null;
    return { kind: "add-principal", shareUrl: inner };
  }

  // Shape 2: `https://<hub>/<owner>/<name>`, the peko's page, or the
  // `https://<hub>/v1/public/pekos/<owner>/<name>` API form.
  // `parseShareUrl` encodes those shapes plus the optional `?token=...`
  // query; we only need to check that the URL has one of them.
  if (url.protocol === "http:" || url.protocol === "https:") {
    if (parseShareUrl(raw)) {
      return { kind: "pekohub-share", shareUrl: raw };
    }
  }

  return null;
}

// The plugin retains its last URL. Never replay a launch across logins.
// Rust forwards live URLs, so another plugin listener would handle them twice.
let checkedLaunch = false;
export async function installDeepLinkHandler(): Promise<UnlistenFn> {
  const stop = await listen<string>("deep-link-received", (event) => {
    void handleRawUrl(event.payload);
  });
  if (!checkedLaunch) {
    checkedLaunch = true;
    try {
      const initial = await getCurrentDeepLinks();
      for (const url of initial ?? []) void handleRawUrl(url);
    } catch {
      // No plugin in browser development.
    }
  }
  return stop;
}

async function handleRawUrl(raw: string): Promise<void> {
  const intent = parseDeepLink(raw);
  if (!intent) {
    await emit("deep-link-error", t("errors.unsupportedLink", { link: raw }));
    return;
  }
  if (intent.kind === "install-mod") return offerMod(intent.manifest);
  if (intent.kind === "community") {
    await emit("deep-link-community", intent);
    return;
  }
  try {
    await remotePrincipalAdd(intent.shareUrl);
    await emit("deep-link-handled", intent);
  } catch (e) {
    const message = e instanceof Error ? e.message : String(e);
    await emit("deep-link-error", t("errors.addRemotePekoFailed", { message }));
  }
}