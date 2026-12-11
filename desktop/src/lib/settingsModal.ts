import { useSyncExternalStore } from "react";

/** The pages of Settings. */
export type SettingsTab =
  | "account"
  | "devices"
  | "privacy"
  | "appearance"
  | "models"
  | "usage"
  | "computer"
  | "network"
  | "advanced"
  | "about";

/** Which page Settings is open on, and how many times it was opened. */
type Open = { tab: SettingsTab; nonce: number };

let current: Open | null = null;
let opened = 0;
const listeners = new Set<() => void>();

function emit() {
  for (const listener of listeners) listener();
}

/**
 * Open Settings, from anywhere in the app. It is a window over the page
 * you are on, so nothing navigates.
 */
export function openSettings(tab: SettingsTab = "account") {
  opened += 1;
  current = { tab, nonce: opened };
  emit();
}

export function closeSettings() {
  if (!current) return;
  current = null;
  emit();
}

/** Settings as it is open now, or null. */
export function useSettingsOpen(): Open | null {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => current,
  );
}
