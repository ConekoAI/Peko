import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { useLocalPerson } from "../hooks/usePrincipals";
import { usePekohubBundle } from "../hooks/useRuntimes";
import { useSettings } from "../hooks/useSettings";
import { resolveHubUrl } from "../lib/discovery";
import { personListing, setPersonListing } from "../lib/hubListing";

/**
 * Whether you are found in the Hub's search (pekohub ADR-016 D1). Off,
 * which is how everyone starts, you are found only by your exact ID; on,
 * by your name too. It says nothing about your pekos: each has its own
 * switch, in its settings.
 *
 * Your setting on PekoHub, so it shows only while this computer is
 * signed in, and not at all on a PekoHub from before listing.
 */
export default function HubListingSetting({ className }: { className?: string }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const { data: settings } = useSettings();
  const { data: bundle } = usePekohubBundle();
  const { data: person } = useLocalPerson();
  const hub = resolveHubUrl(settings?.find((s) => s.key === "pekohub.base_url")?.value);
  const key = ["hub-person-listing", hub] as const;
  const { data: listed } = useQuery({
    queryKey: key,
    queryFn: () => personListing(hub),
    enabled: !!bundle,
    retry: false,
  });
  const change = useMutation({
    mutationFn: (next: boolean) => setPersonListing(hub, next),
    onSuccess: (now) => qc.setQueryData(key, now),
  });

  if (!bundle || listed === undefined || listed === null) return null;
  return (
    <div className={className} data-testid="hub-listing-setting">
      <label className="flex cursor-pointer items-start gap-3">
        <input
          type="checkbox"
          role="switch"
          aria-checked={listed}
          checked={listed}
          disabled={change.isPending}
          onChange={(e) => change.mutate(e.target.checked)}
          className="mt-1 h-4 w-4 shrink-0"
          data-testid="hub-listing-switch"
        />
        <span>
          <span className="h-section block">{t("settings.listing.title")}</span>
          <span className="field-hint mt-0.5 block">
            {person?.handle
              ? t("settings.listing.hint", { handle: person.handle })
              : t("settings.listing.hintNoHandle")}
          </span>
        </span>
      </label>
      {change.error && (
        <p role="alert" className="mt-2 text-xs text-danger">
          {change.error instanceof Error ? change.error.message : String(change.error)}
        </p>
      )}
    </div>
  );
}
