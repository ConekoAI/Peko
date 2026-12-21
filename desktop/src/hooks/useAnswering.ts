/**
 * Who is answering in your conversations (runtime ADR-140): asked of the
 * engine about once a second while the window is in front, so a peko on
 * another computer, or a turn something else started, shows as
 * Thinking, Working or Writing too. One query, shared by everything
 * that shows it.
 */
import { useEffect, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";

import { activity, type Answering } from "../lib/api";
import { isWorkPhase, workStatusLine, type WorkPhase } from "../lib/answering";

const ASK_EVERY_MS = 1000;
const NO_ONE: Answering[] = [];

/**
 * Everyone answering in your conversations right now. The same question
 * brings who is typing (runtime ADR-161), kept for `useTyping`.
 */
export function useAnswering(): Answering[] {
  const client = useQueryClient();
  const { data } = useQuery({
    queryKey: ["answering"],
    queryFn: async () => {
      const now = await activity();
      client.setQueryData(["typing"], now.typing);
      return now.answering;
    },
    refetchInterval: ASK_EVERY_MS,
    staleTime: 0,
    retry: false,
  });
  return data ?? NO_ONE;
}

/** Whole seconds since `since` (ISO), ticking while there is one. */
function useSecondsSince(since: string | undefined): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!since) return;
    setNow(Date.now());
    const id = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [since]);
  if (!since) return 0;
  const began = Date.parse(since);
  return Number.isNaN(began) ? 0 : Math.max(0, Math.floor((now - began) / 1000));
}

/** The pekos answering in `channel`, with what each is doing. */
export function useAnsweringIn(
  channel: string | null | undefined,
): { actor: string; phase: WorkPhase; since: string }[] {
  const all = useAnswering();
  if (!channel) return [];
  return all.flatMap((entry) =>
    entry.channel === channel && isWorkPhase(entry.phase)
      ? [{ actor: entry.actor, phase: entry.phase, since: entry.since }]
      : [],
  );
}

/**
 * The line beside a peko's picture for a conversation with one peko:
 * "Thinking · 12s", or null when it is not answering there.
 */
export function useAnsweringLine(channel: string | null | undefined): string | null {
  const first = useAnsweringIn(channel)[0];
  const seconds = useSecondsSince(first?.since);
  return first ? workStatusLine(first.phase, seconds) : null;
}
