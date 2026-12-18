import { useCallback, useEffect, useMemo, useRef } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import {
  channelAnnotate,
  channelAnnotationRemove,
  channelAnnotations,
  type Annotated,
  type Annotation,
  type Annotations,
} from "../lib/api";
import { useNotesRev } from "../lib/unread";

const NONE: Annotation[] = [];

/**
 * `prev` after a write or a removal the engine answered with `done`. An
 * author has one note per label on a message, so a note written again
 * takes the place of the one it had there.
 */
function applied(prev: Annotations | undefined, done: Annotated): Annotations {
  const gone = new Set([done.removed?.id, done.annotation?.id]);
  const now = done.annotation;
  const replaced = (a: Annotation) =>
    !!now && a.on === now.on && a.by === now.by && (a.label ?? "") === (now.label ?? "");
  const kept = (prev?.annotations ?? []).filter((a) => !gone.has(a.id) && !replaced(a));
  return {
    rev: done.rev,
    annotations: done.annotation ? [...kept, done.annotation] : kept,
  };
}

/**
 * The notes on a conversation's messages (runtime ADR-155 D1): what one
 * of your pekos, or you, wrote on a message for you alone. They are kept
 * on this computer by the engine and never sent to anyone else.
 *
 * Read when the conversation opens, and again whenever the engine's read
 * state gives a revision other than the one held here: there is no event
 * for them. `add` writes a note of your own; `remove` takes any note off.
 * An engine too old to have notes simply has none.
 */
export function useAnnotations(channelId: string | undefined | null) {
  const qc = useQueryClient();
  const key = useMemo(() => ["channel-annotations", channelId] as const, [channelId]);
  const { data, refetch } = useQuery({
    queryKey: key,
    queryFn: () => channelAnnotations(channelId!),
    enabled: !!channelId,
    retry: false,
  });

  // The revision held, read by the effect below without re-running it:
  // only a change in the engine's revision asks again. A write made here
  // is ahead of the read state until the next poll, and that is not news.
  const held = useRef<number | undefined>(undefined);
  held.current = data?.rev;
  const rev = useNotesRev(channelId);
  useEffect(() => {
    if (held.current !== undefined && rev !== held.current) void refetch();
  }, [rev, refetch]);

  const byMessage = useMemo(() => {
    const map = new Map<string, Annotation[]>();
    for (const note of data?.annotations ?? NONE) {
      const list = map.get(note.on);
      if (list) list.push(note);
      else map.set(note.on, [note]);
    }
    return map;
  }, [data]);

  const add = useCallback(
    async (on: string, text: string) => {
      if (!channelId) return;
      const done = await channelAnnotate(channelId, on, text);
      qc.setQueryData<Annotations>(key, (prev) => applied(prev, done));
    },
    [channelId, key, qc],
  );
  const remove = useCallback(
    async (id: string) => {
      if (!channelId) return;
      const done = await channelAnnotationRemove(channelId, id);
      // Gone already (removed from another window): drop it here too.
      qc.setQueryData<Annotations>(key, (prev) =>
        applied(prev, done.removed ? done : { ...done, removed: { id } as Annotation }),
      );
    },
    [channelId, key, qc],
  );

  return {
    /** The notes on a message, oldest first; none is the same empty list. */
    on: useCallback((msgId: string | undefined | null) => (msgId && byMessage.get(msgId)) || NONE, [byMessage]),
    add,
    remove,
  };
}
