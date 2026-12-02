import { useQuery } from "@tanstack/react-query";

import { principalUsage } from "../lib/api";

/**
 * What a local peko has used this cycle and its budget. One query for
 * the chat header's meter and the profile's usage panel, so a saved
 * budget shows in both at once.
 */
export function usePekoUsage(name: string, enabled = true) {
  return useQuery({
    queryKey: ["principal-usage", name],
    queryFn: () => principalUsage(name),
    enabled: enabled && !!name,
    refetchInterval: 15_000,
  });
}

/** How close spend is to a budget: under 80%, from 80%, at or over it. */
export function spendTone(spent: number, budget?: number | null): "ok" | "near" | "over" {
  if (budget == null || budget <= 0) return "ok";
  if (spent >= budget) return "over";
  if (spent >= budget * 0.8) return "near";
  return "ok";
}
