import { useState } from "react";
import { ChevronRight, Loader2, Search, SlidersHorizontal } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useProviders } from "../../hooks/useProviders";
import type { ApiFormat } from "../../lib/apiFormats";
import type { ProviderInfo } from "../../types";

/** The form's short API format id for a provider's. */
export function providerFormat(provider: ProviderInfo): ApiFormat {
  if (provider.apiFormat === "anthropic_messages") return "anthropic";
  if (provider.apiFormat === "openai_responses") return "responses";
  return "openai";
}

/** A provider's address without the scheme, for a second line. */
function shortUrl(url: string): string {
  return url.replace(/^https?:\/\//, "");
}

function Row({
  provider,
  onChoose,
}: {
  provider: ProviderInfo;
  onChoose: (provider: ProviderInfo) => void;
}) {
  const { t } = useTranslation();
  return (
    <li>
      <button
        type="button"
        data-testid={`provider-${provider.id}`}
        onClick={() => onChoose(provider)}
        className="group flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-surface-sunken"
      >
        <span className="min-w-0 flex-1">
          <span className="flex items-center gap-2">
            <span className="truncate text-sm text-fg">{provider.name}</span>
            {provider.auth.includes("plan") && (
              <span
                data-testid={`provider-plan-${provider.id}`}
                className="shrink-0 rounded bg-brand-soft px-1.5 py-0.5 text-[10px] font-medium text-brand-text"
              >
                {t("models.provider.planTag")}
              </span>
            )}
          </span>
          <span className="block truncate font-mono text-[11px] text-fg-subtle">
            {shortUrl(provider.baseUrl)}
          </span>
        </span>
        <ChevronRight className="h-3.5 w-3.5 shrink-0 text-fg-subtle opacity-0 group-hover:opacity-100" />
      </button>
    </li>
  );
}

/**
 * Choose where a model is: search the providers Peko names (runtime
 * ADR-132), or take "Custom endpoint" and type any address. Typing two
 * letters or more also searches models.dev; what it adds is listed
 * apart, since Peko has not checked those addresses.
 */
export default function ProviderPicker({
  onChoose,
  onCustom,
}: {
  onChoose: (provider: ProviderInfo) => void;
  onCustom: () => void;
}) {
  const { t } = useTranslation();
  const [search, setSearch] = useState("");
  const { bundled, more, searching } = useProviders(search);
  const nothing = bundled.length === 0 && more.length === 0 && !searching;

  return (
    <div data-testid="provider-picker" className="space-y-2">
      <label className="block">
        <span className="field-label mb-1.5 block">{t("models.provider.label")}</span>
        <span className="relative block">
          <Search className="pointer-events-none absolute left-2.5 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-fg-subtle" />
          <input
            type="search"
            autoFocus
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            data-testid="provider-search"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            placeholder={t("models.provider.searchPlaceholder")}
            className="input pl-8"
          />
        </span>
      </label>

      <div className="max-h-48 overflow-y-auto rounded-lg border border-line">
        <ul className="divide-y divide-line">
          {bundled.map((p) => (
            <Row key={p.id} provider={p} onChoose={onChoose} />
          ))}
        </ul>
        {more.length > 0 && (
          <>
            <p
              data-testid="provider-more"
              className="border-y border-line bg-surface-sunken px-3 py-1.5 text-[11px] text-fg-subtle"
            >
              {t("models.provider.more")}
            </p>
            <ul className="divide-y divide-line">
              {more.map((p) => (
                <Row key={`more-${p.id}`} provider={p} onChoose={onChoose} />
              ))}
            </ul>
          </>
        )}
        {searching && (
          <p className="flex items-center gap-1.5 px-3 py-2 text-[11px] text-fg-subtle">
            <Loader2 className="h-3 w-3 animate-spin" /> {t("models.provider.searching")}
          </p>
        )}
        {nothing && (
          <p data-testid="provider-none" className="px-3 py-2 text-xs text-fg-muted">
            {t("models.provider.none", { search: search.trim() })}
          </p>
        )}
      </div>

      <button
        type="button"
        data-testid="provider-custom"
        onClick={onCustom}
        className="flex w-full items-center gap-2 rounded-lg border border-dashed border-line px-3 py-2 text-left hover:bg-surface-sunken"
      >
        <SlidersHorizontal className="h-3.5 w-3.5 shrink-0 text-fg-muted" />
        <span className="min-w-0 flex-1">
          <span className="block text-sm text-fg">{t("models.provider.custom")}</span>
          <span className="block text-[11px] text-fg-subtle">{t("models.provider.customHint")}</span>
        </span>
      </button>
    </div>
  );
}
