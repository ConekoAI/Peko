import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";

import { modelBalance, providerList } from "../lib/api";
import type { ProviderInfo } from "../types";

/** How long typing must pause before models.dev is searched. */
export const PROVIDER_SEARCH_DEBOUNCE_MS = 300;
/** A search shorter than this only filters the bundled list. */
const MIN_SEARCH = 2;

const NONE: ProviderInfo[] = [];

/** Paid for only by a sign-in: there is no key to give it. */
export function isPlanOnly(provider: ProviderInfo): boolean {
  return provider.auth.length > 0 && provider.auth.every((a) => a === "plan");
}

/** Whether `provider` matches what was typed: its name, id or address. */
export function providerMatches(provider: ProviderInfo, search: string): boolean {
  const needle = search.trim().toLowerCase();
  if (!needle) return true;
  return (
    provider.name.toLowerCase().includes(needle) ||
    provider.id.includes(needle) ||
    provider.baseUrl.toLowerCase().includes(needle)
  );
}

/**
 * The providers Peko names (runtime ADR-132). `bundled` is the list
 * shipped with the engine, asked once; `more` is what models.dev adds
 * for `search`, asked after typing pauses. An engine from before the
 * list, or one that cannot be reached, gives none, and the endpoint is
 * typed in as before.
 */
export function useProviders(search = "") {
  const bundled = useQuery({
    queryKey: ["providers"],
    queryFn: () => providerList(),
    retry: false,
    staleTime: 10 * 60_000,
  });

  const wanted = search.trim().length >= MIN_SEARCH ? search.trim() : "";
  const [settled, setSettled] = useState(wanted);
  useEffect(() => {
    const t = window.setTimeout(() => setSettled(wanted), PROVIDER_SEARCH_DEBOUNCE_MS);
    return () => window.clearTimeout(t);
  }, [wanted]);
  const searched = useQuery({
    queryKey: ["providers", "search", settled],
    queryFn: () => providerList(settled),
    enabled: !!settled && settled === wanted,
    retry: false,
    staleTime: 10 * 60_000,
  });

  const all = bundled.data ?? NONE;
  return {
    /** Every bundled provider, for the lookup by address. */
    all,
    bundled: all.filter((p) => providerMatches(p, search)),
    more: wanted && settled === wanted ? (searched.data ?? NONE).filter((p) => p.source !== "bundled") : NONE,
    searching: !!wanted && (settled !== wanted || searched.isFetching),
    /** The list could not be asked for at all (the engine did not answer). */
    failed: bundled.isError,
    retry: () => void bundled.refetch(),
  };
}

/**
 * What is left on a configured model's account. Asked while the model's
 * card is shown, again every few minutes (a balance is asked of the
 * provider; limits are what the last reply said); an answer with
 * nothing in it is normal.
 */
export function useModelLeft(id: string, enabled = true) {
  return useQuery({
    queryKey: ["model-left", id],
    queryFn: () => modelBalance(id),
    enabled,
    retry: false,
    staleTime: 60_000,
    refetchInterval: 5 * 60_000,
  });
}
