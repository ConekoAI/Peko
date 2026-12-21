/**
 * Who is typing in your conversations (runtime ADR-161 D3), never you.
 * It comes with the once-a-second question about who is answering
 * (`useAnswering`), which keeps it.
 */
import { useQuery } from "@tanstack/react-query";

import type { Typing } from "../lib/api";
import { useAnswering } from "./useAnswering";

const NO_ONE: Typing[] = [];

/** Who is typing in your conversations. */
export function useTyping(): Typing[] {
  useAnswering();
  const { data } = useQuery<Typing[] | null>({
    queryKey: ["typing"],
    queryFn: () => null,
    enabled: false,
  });
  return data ?? NO_ONE;
}

/** Who is typing in `channel`, in the order they started. */
export function useTypingIn(channel: string | null | undefined): Typing[] {
  const all = useTyping();
  if (!channel) return NO_ONE;
  return all.filter((entry) => entry.channel === channel);
}
