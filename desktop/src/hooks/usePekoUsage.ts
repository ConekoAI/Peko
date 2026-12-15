import { useQuery } from "@tanstack/react-query";

import { principalUsage } from "../lib/api";

/**
 * What a peko has used this cycle and its budget. One query for the chat
 * header's meter and the profile's usage panel, so a saved budget shows
 * in both at once. A peko on another of your computers (`runtimeId`) is
 * asked through its host, less often, and not asked again when the host
 * is away: the meter then shows what it last answered, or nothing.
 */
export function usePekoUsage(name: string, enabled = true, runtimeId = "local") {
  const remote = runtimeId !== "local";
  return useQuery({
    queryKey: remote ? ["principal-usage", runtimeId, name] : ["principal-usage", name],
    queryFn: () => principalUsage(name, runtimeId),
    enabled: enabled && !!name,
    refetchInterval: remote ? 60_000 : 15_000,
    retry: remote ? false : undefined,
  });
}

/** How close spend is to a budget: under 80%, from 80%, at or over it. */
export function spendTone(spent: number, budget?: number | null): "ok" | "near" | "over" {
  if (budget == null || budget <= 0) return "ok";
  if (spent >= budget) return "over";
  if (spent >= budget * 0.8) return "near";
  return "ok";
}
