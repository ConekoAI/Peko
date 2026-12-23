/**
 * Finding people, pekos and seeds on a PekoHub (pekohub ADR-009).
 *
 * The hub lists no one: a person (`@alice`) or a public peko
 * (`@alice/ada`) is found only by its exact ID. Seeds, which you
 * download, are searched by text. The search itself is in `hubSearch.ts`;
 * this holds what an ID matches, the hub's address and its links.
 */

import { hubApiBase, hubWebOrigin } from "./api";

/** An exact match for an ID: a person, a public peko, or a seed. */
export type ExactHit =
  | { kind: "person"; id: string; handle: string; displayName: string; avatarUrl: string | null; url: string }
  | {
      kind: "peko";
      id: string;
      owner: string;
      name: string;
      displayName: string;
      description: string | null;
      avatar: string | null;
      status: string;
      url: string;
    }
  | {
      kind: "seed";
      id: string;
      owner: string;
      name: string;
      displayName: string | null;
      description: string | null;
      version: string;
      url: string;
    };

/**
 * The PekoHub to search: the app's `pekohub.base_url` setting (the
 * same hub sign-in and the peko list use), else the default hub.
 * Self-hosted hubs are supported; `parseShareUrl` accepts any host.
 */
export function resolveHubUrl(configured?: string | null): string {
  return hubApiBase(configured);
}

/**
 * A peko's share link: its page on the hub's website,
 * `https://pekohub.ai/alice/ada` (pekohub ADR-009, amended 2026-11-28). Mirrors the hub's
 * own `shareUrl`, so both emit the same input to `parseDeepLink`.
 */
export function shareUrlFor(hubUrl: string, peko: { owner: string; name: string }): string {
  return `${hubWebOrigin(hubUrl)}/${encodeURIComponent(peko.owner)}/${encodeURIComponent(peko.name)}`;
}

/**
 * The deep link the desktop itself accepts. The share URL is wrapped
 * so the OS hands it back to the desktop (not the browser) when the
 * user clicks the link. Emits only the current `peko://add-peko` form;
 * `parseDeepLink` still accepts the legacy `peko://add-principal` form
 * on receipt.
 */
export function deepLinkFor(hubUrl: string, peko: { owner: string; name: string }): string {
  return `peko://add-peko?url=${encodeURIComponent(shareUrlFor(hubUrl, peko))}`;
}

/** A seed and a peko can have the same name on the same account. */
export function seedUrlFor(hubUrl: string, seed: { namespace: string; name: string }): string {
  return `${hubWebOrigin(hubUrl)}/${encodeURIComponent(seed.namespace)}/seeds/${encodeURIComponent(seed.name)}`;
}
