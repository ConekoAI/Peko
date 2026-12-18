import { useEffect, useId, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { Loader2, Search } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useLocalPerson, usePrincipals } from "../../hooks/usePrincipals";
import { usePekohubBundle } from "../../hooks/useRuntimes";
import { useSettings } from "../../hooks/useSettings";
import { resolveHubUrl } from "../../lib/discovery";
import {
  ABOUT_MAX,
  MAX_TOPICS,
  pekoListing,
  setPekoListing,
  topicsOf,
  type PekoListing,
  type PekoService,
} from "../../lib/hubListing";
import { pekoTitle } from "../../lib/pekoIdentity";

interface Draft {
  about: string;
  topics: string;
  place: string;
  site: string;
}

function draftOf(service: PekoService | null | undefined): Draft {
  return {
    about: service?.about ?? "",
    topics: (service?.topics ?? []).join(", "),
    place: service?.place ?? "",
    site: service?.site ?? "",
  };
}

function serviceOf(draft: Draft): PekoService {
  return {
    about: draft.about.trim(),
    topics: topicsOf(draft.topics),
    place: draft.place.trim() || null,
    site: draft.site.trim() || null,
  };
}

/**
 * Whether a public peko is found in the Hub's search (pekohub ADR-016
 * D1), and what it says when it answers for a business (D2): a line on
 * what it does, up to four topics, a place and a website.
 *
 * It is the owner's setting on PekoHub, so it shows only for a public
 * peko while this computer is signed in, and not at all on a PekoHub
 * from before listing. The two switches apply at once; the words are
 * saved with their button. Turning the first switch off and on again
 * loses nothing the peko said.
 */
export default function PekoHubListing({ name }: { name: string }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const ids = { about: useId(), topics: useId(), place: useId(), site: useId() };
  const { data: principals } = usePrincipals();
  const { data: settings } = useSettings();
  const { data: bundle } = usePekohubBundle();
  const peko = principals?.find((p) => p.name === name);
  const hubId = peko?.exposure === "public" ? (peko.hubId ?? null) : null;
  const hub = resolveHubUrl(settings?.find((s) => s.key === "pekohub.base_url")?.value);

  // Read from the peko's public page data, by your handle and its name.
  const { data: person } = useLocalPerson();
  const handle = person?.handle ?? null;
  const key = ["hub-peko-listing", hub, hubId] as const;
  const { data } = useQuery({
    queryKey: key,
    queryFn: () => pekoListing(hub, handle as string, name),
    enabled: !!hubId && !!bundle && !!handle,
    retry: false,
  });

  // "It answers for a business" opens the words before any are saved.
  const [business, setBusiness] = useState(false);
  const [draft, setDraft] = useState<Draft>(draftOf(null));
  const [saved, setSaved] = useState(false);
  useEffect(() => {
    if (!data) return;
    setBusiness(!!data.service);
    setDraft(draftOf(data.service));
  }, [data]);

  const change = useMutation({
    mutationFn: (next: { listed: boolean; service?: PekoService | null }) =>
      setPekoListing(hub, hubId as string, next.listed, next.service),
    onSuccess: (now: PekoListing, asked) => {
      qc.setQueryData(key, now);
      setSaved(asked.service != null);
    },
  });

  if (!hubId || !bundle || !data) return null;
  const shown = pekoTitle(peko ?? { name });
  const busy = change.isPending;
  const words = serviceOf(draft);
  const changed = JSON.stringify(words) !== JSON.stringify(serviceOf(draftOf(data.service)));
  const edit = (patch: Partial<Draft>) => {
    setSaved(false);
    setDraft((d) => ({ ...d, ...patch }));
  };

  return (
    <section
      aria-label={t("peko.listing.show")}
      className="rounded-xl border border-line bg-surface-raised p-3.5"
      data-testid="peko-listing"
    >
      <label className="flex cursor-pointer items-start gap-3">
        <input
          type="checkbox"
          role="switch"
          aria-checked={data.listed}
          checked={data.listed}
          disabled={busy}
          onChange={(e) => change.mutate({ listed: e.target.checked })}
          className="mt-0.5 h-4 w-4 shrink-0"
          data-testid="peko-listing-switch"
        />
        <span className="min-w-0">
          <span className="flex items-center gap-1.5 text-xs font-semibold text-fg">
            <Search className="h-3.5 w-3.5 text-fg-muted" />
            {t("peko.listing.show")}
          </span>
          <span className="field-hint mt-0.5 block text-2xs">{t("peko.listing.showHint", { name: shown })}</span>
        </span>
      </label>

      {data.listed && (
        <div className="mt-3 border-t border-line pt-3">
          <label className="flex cursor-pointer items-start gap-3">
            <input
              type="checkbox"
              role="switch"
              aria-checked={business}
              checked={business}
              disabled={busy}
              onChange={(e) => {
                setBusiness(e.target.checked);
                setSaved(false);
                // Off: it stops being a service now. On: once it says what it does.
                if (!e.target.checked && data.service) change.mutate({ listed: true, service: null });
              }}
              className="mt-0.5 h-4 w-4 shrink-0"
              data-testid="peko-listing-business"
            />
            <span className="min-w-0">
              <span className="text-xs font-medium text-fg">{t("peko.listing.business")}</span>
              <span className="field-hint mt-0.5 block text-2xs">{t("peko.listing.businessHint")}</span>
            </span>
          </label>

          {business && (
            <form
              className="mt-3 space-y-3 pl-7"
              onSubmit={(e) => {
                e.preventDefault();
                if (words.about && changed && !busy) change.mutate({ listed: true, service: words });
              }}
            >
              <div>
                <label htmlFor={ids.about} className="field-label mb-1.5 block text-xs">
                  {t("peko.listing.about")}
                </label>
                <input
                  id={ids.about}
                  type="text"
                  value={draft.about}
                  maxLength={ABOUT_MAX}
                  onChange={(e) => edit({ about: e.target.value })}
                  placeholder={t("peko.listing.aboutPlaceholder")}
                  className="input input-sm"
                  data-testid="peko-listing-about"
                />
              </div>
              <div>
                <label htmlFor={ids.topics} className="field-label mb-1.5 block text-xs">
                  {t("peko.listing.topics")}
                </label>
                <input
                  id={ids.topics}
                  type="text"
                  value={draft.topics}
                  onChange={(e) => edit({ topics: e.target.value })}
                  aria-describedby={`${ids.topics}-hint`}
                  className="input input-sm"
                  data-testid="peko-listing-topics"
                />
                <p id={`${ids.topics}-hint`} className="field-hint mt-1 text-2xs">
                  {t("peko.listing.topicsHint", { max: MAX_TOPICS })}
                </p>
              </div>
              <div className="grid grid-cols-2 gap-3">
                <div>
                  <label htmlFor={ids.place} className="field-label mb-1.5 block text-xs">
                    {t("peko.listing.place")}
                  </label>
                  <input
                    id={ids.place}
                    type="text"
                    value={draft.place}
                    maxLength={80}
                    onChange={(e) => edit({ place: e.target.value })}
                    className="input input-sm"
                    data-testid="peko-listing-place"
                  />
                </div>
                <div>
                  <label htmlFor={ids.site} className="field-label mb-1.5 block text-xs">
                    {t("peko.listing.site")}
                  </label>
                  <input
                    id={ids.site}
                    type="url"
                    inputMode="url"
                    value={draft.site}
                    maxLength={200}
                    onChange={(e) => edit({ site: e.target.value })}
                    autoCapitalize="off"
                    autoCorrect="off"
                    spellCheck={false}
                    className="input input-sm"
                    data-testid="peko-listing-site"
                  />
                </div>
              </div>
              <div className="flex items-center gap-2">
                <button
                  type="submit"
                  className="btn-secondary btn-sm"
                  disabled={!words.about || !changed || busy}
                  data-testid="peko-listing-save"
                >
                  {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                  {t("common.save")}
                </button>
                {saved && !changed && (
                  <span className="text-2xs text-fg-muted" data-testid="peko-listing-saved">
                    {t("peko.sharing.saved")}
                  </span>
                )}
              </div>
            </form>
          )}
        </div>
      )}

      {change.error && (
        <p role="alert" className="mt-2 text-2xs text-danger" data-testid="peko-listing-error">
          {change.error instanceof Error ? change.error.message : String(change.error)}
        </p>
      )}
    </section>
  );
}
