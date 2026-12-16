import { useEffect, useSyncExternalStore } from "react";

/**
 * What a conversation's menu (a group's in the rail, a person's in the
 * chat list) asks its page to open. `peko` (your peko's column beside
 * the chat) is the one a chat with a person takes too.
 */
export type GroupAction = "profile" | "settings" | "invite" | "leave" | "peko";

type Pending = { channelId: string; action: GroupAction; nonce: number };

let pending: Pending | null = null;
let asked = 0;
const listeners = new Set<() => void>();

function emit() {
  for (const listener of listeners) listener();
}

/**
 * Ask a group's page to open something (its card, its settings, Invite,
 * Leave). The page may not be on screen yet: it takes the request when
 * it is.
 */
export function requestGroupAction(channelId: string, action: GroupAction) {
  asked += 1;
  pending = { channelId, action, nonce: asked };
  emit();
}

/** On a group's page: run `handle` for each request made of this group, once. */
export function useGroupActions(channelId: string, handle: (action: GroupAction) => void) {
  const request = useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => pending,
  );
  useEffect(() => {
    if (!request || request.channelId !== channelId) return;
    pending = null;
    handle(request.action);
    // `handle` is the page's own closure; the request is what changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [request, channelId]);
}
