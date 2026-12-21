/**
 * *Show when I'm typing* (runtime ADR-161 D3): kept by the engine for you
 * on this computer, for every window, community and phone paired here.
 */
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import { typingSettings, type TypingSettings } from "../lib/api";

const KEY = ["typing-settings"];

/** The setting, or undefined while unknown (an engine without it never answers). */
export function useTypingSettings(): TypingSettings | undefined {
  const { data } = useQuery({
    queryKey: KEY,
    queryFn: () => typingSettings(),
    staleTime: 60_000,
    retry: false,
  });
  return data;
}

/** Turn it on or off; every window is told. */
export function useSetTypingShown() {
  const client = useQueryClient();
  return useMutation({
    mutationFn: (enabled: boolean) => typingSettings(enabled),
    onSuccess: (settings) => client.setQueryData(KEY, settings),
  });
}
