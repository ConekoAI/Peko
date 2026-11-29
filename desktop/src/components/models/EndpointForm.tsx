import { useEffect, useState } from "react";
import { ChevronRight, ExternalLink, Loader2 } from "lucide-react";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useTranslation } from "react-i18next";

import { useEndpointModels } from "../../hooks/useEndpointModels";
import { isPlanOnly, useProviders } from "../../hooks/useProviders";
import ProviderPicker, { providerFormat } from "./ProviderPicker";
import { API_FORMATS, apiFormatHint, apiFormatLabel, type ApiFormat } from "../../lib/apiFormats";
import type { DiscoveredModel, ModelAddArgs, ProviderInfo } from "../../types";

/**
 * A model endpoint as the runtime configures it (ADR-068): a base URL,
 * an API format, the wire model id, and a credential. A provider from
 * the runtime's list (ADR-132) only fills in the first two; nothing of
 * it is kept. The configured name is optional and defaults to the
 * model id.
 */
export interface EndpointDraft {
  baseUrl: string;
  apiFormat: ApiFormat;
  modelId: string;
  /** Optional configured name; empty uses the model id. */
  name: string;
  /** False for keyless endpoints (local servers). */
  needsKey: boolean;
  key: string;
  /** An existing vault credential instead of a new key. */
  credentialId: string;
}

export const EMPTY_ENDPOINT: EndpointDraft = {
  baseUrl: "",
  apiFormat: "openai",
  modelId: "",
  name: "",
  needsKey: true,
  key: "",
  credentialId: "",
};

const NAME_RE = /^[A-Za-z0-9_.-]+$/;
const URL_RE = /^https?:\/\/\S+$/;

/** The id the model will have in the catalog. */
export function endpointName(draft: EndpointDraft): string {
  return draft.name.trim() || draft.modelId.trim();
}

export function isEndpointValid(draft: EndpointDraft): boolean {
  if (!URL_RE.test(draft.baseUrl.trim())) return false;
  if (!draft.modelId.trim()) return false;
  if (draft.name.trim() && !NAME_RE.test(draft.name.trim())) return false;
  if (draft.needsKey && !draft.key.trim() && !draft.credentialId) return false;
  return true;
}

/** The `model_add` arguments for a draft. */
export function endpointArgs(draft: EndpointDraft): ModelAddArgs {
  const name = draft.name.trim();
  return {
    custom: true,
    apiFormat: draft.apiFormat,
    baseUrl: draft.baseUrl.trim(),
    model: [draft.modelId.trim()],
    requiresKey: draft.needsKey,
    ...(name && { name }),
    ...(draft.needsKey && draft.key.trim() && { key: draft.key.trim() }),
    ...(draft.needsKey && !draft.key.trim() && draft.credentialId && {
      credentialId: draft.credentialId,
    }),
  };
}

const INPUT =
  "input";
const LABEL = "field-label mb-1.5 block";

/** Where the form stands: choosing a provider, on one, or typing an address. */
type Chosen = null | "custom" | ProviderInfo;

/**
 * Fields for one endpoint. It starts with the providers Peko names:
 * choosing one fills in the address and the API format and leaves the
 * key and the model; "Custom endpoint" shows every field for any
 * address. With no provider list (an older engine) it is the custom
 * form. The name, the keyless switch, and reusing a stored credential
 * sit under "Advanced". Once the base URL and key are in, the endpoint
 * is asked for its models, and the model id can be picked from that
 * list (an endpoint with only one fills it in).
 */
export default function EndpointForm({
  value,
  onChange,
  onPicked,
  onUsePlan,
  onPicking,
  credentialOptions = [],
  disabled,
}: {
  value: EndpointDraft;
  onChange: (next: EndpointDraft) => void;
  /** The listed model the model id names, or `null`; told on change. */
  onPicked?: (model: DiscoveredModel | null) => void;
  /** Opens the sign-in when a plan is chosen; without it, plans are not listed. */
  onUsePlan?: () => void;
  /** Told whether the provider list is showing instead of the fields. */
  onPicking?: (picking: boolean) => void;
  credentialOptions?: { value: string; label: string }[];
  disabled?: boolean;
}) {
  const { t } = useTranslation();
  const [advanced, setAdvanced] = useState(false);
  const [chosen, setChosen] = useState<Chosen>(null);
  const { all: providers, failed: listFailed, retry: retryList } = useProviders();
  const set = (patch: Partial<EndpointDraft>) => onChange({ ...value, ...patch });
  // The picker shows until something is chosen. An address already in
  // the draft (typed, or filled in by the parent) is a choice made.
  const picking = providers.length > 0 && chosen === null && !value.baseUrl.trim();
  const provider = chosen !== null && chosen !== "custom" ? chosen : null;
  useEffect(() => {
    onPicking?.(picking);
    // The callback's identity is the parent's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [picking]);

  function choose(next: ProviderInfo) {
    // A plan is signed in to; there is no key or address to fill in.
    if (isPlanOnly(next)) {
      onUsePlan?.();
      return;
    }
    setChosen(next);
    const keyless = next.auth.length > 0 && next.auth.every((a) => a === "none");
    onChange({
      ...value,
      baseUrl: next.baseUrl,
      apiFormat: providerFormat(next),
      modelId: "",
      needsKey: !keyless,
      ...(keyless && { key: "", credentialId: "" }),
    });
  }

  function pickAgain() {
    setChosen(null);
    onChange({ ...value, baseUrl: "", modelId: "", needsKey: true });
  }
  const formatHint = apiFormatHint(value.apiFormat);
  const nameBad = !!value.name.trim() && !NAME_RE.test(value.name.trim());
  const canList =
    URL_RE.test(value.baseUrl.trim()) &&
    !value.credentialId &&
    (!value.needsKey || !!value.key.trim());
  const listed = useEndpointModels(
    value.baseUrl,
    value.apiFormat,
    value.needsKey ? value.key : undefined,
    canList,
  );
  const ids = listed.data?.map((m) => m.id);
  const only = listed.data?.length === 1 ? listed.data[0].id : null;
  const picked = listed.data?.find((m) => m.id === value.modelId.trim()) ?? null;
  useEffect(() => {
    onPicked?.(picked);
    // A new list or a new model id; the callback's identity is the parent's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [picked]);
  useEffect(() => {
    if (only && !value.modelId.trim()) onChange({ ...value, modelId: only });
    // Only when a one-model list arrives; typing stays the person's.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [only]);

  if (picking) {
    return (
      <fieldset disabled={disabled}>
        <ProviderPicker
          onChoose={choose}
          onCustom={() => setChosen("custom")}
          plans={!!onUsePlan}
        />
      </fieldset>
    );
  }

  return (
    <fieldset disabled={disabled} className="space-y-3">
      {provider && (
        <div
          data-testid="provider-chosen"
          className="flex items-center gap-3 rounded-lg border border-line bg-surface-sunken px-3 py-2"
        >
          <span className="min-w-0 flex-1">
            <span className="block truncate text-sm font-medium text-fg">{provider.name}</span>
            <span className="block truncate font-mono text-[11px] text-fg-subtle">
              {value.baseUrl}
            </span>
          </span>
          <button
            type="button"
            data-testid="provider-edit-address"
            onClick={() => setChosen("custom")}
            className="shrink-0 text-xs text-fg-muted hover:text-fg-soft"
          >
            {t("models.provider.editAddress")}
          </button>
          <button
            type="button"
            data-testid="provider-change"
            onClick={pickAgain}
            className="shrink-0 text-xs font-medium text-brand-text hover:underline"
          >
            {t("models.provider.change")}
          </button>
        </div>
      )}
      {listFailed && providers.length === 0 && (
        <p data-testid="provider-list-failed" className="note-warn text-xs">
          {t("models.provider.unavailable")}{" "}
          <button type="button" onClick={retryList} className="font-medium underline">
            {t("common.retry")}
          </button>
        </p>
      )}
      {!provider && providers.length > 0 && (
        <button
          type="button"
          data-testid="provider-back"
          onClick={pickAgain}
          className="text-xs font-medium text-brand-text hover:underline"
        >
          {t("models.provider.back")}
        </button>
      )}

      {!provider && (
      <>
      <label className="block">
        <span className={LABEL}>{t("models.endpoint.baseUrl")}</span>
        <input
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          value={value.baseUrl}
          onChange={(e) => set({ baseUrl: e.target.value })}
          placeholder="https://api.example.com/v1"
          className={`${INPUT} font-mono`}
        />
      </label>

      <div>
        <label className="block">
          <span className={LABEL}>{t("models.endpoint.apiFormat")}</span>
          <select
            value={value.apiFormat}
            onChange={(e) => set({ apiFormat: e.target.value as ApiFormat })}
            className={INPUT}
          >
            {API_FORMATS.map((f) => (
              <option key={f} value={f}>
                {apiFormatLabel(f)}
              </option>
            ))}
          </select>
        </label>
        {formatHint && <p className="mt-1 text-[11px] text-fg-subtle">{formatHint}</p>}
      </div>
      </>
      )}

      {value.needsKey && !value.credentialId && (
        <div>
          <label className="block">
            <span className={LABEL}>{t("models.endpoint.apiKey")}</span>
            <input
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              type="password"
              autoComplete="off"
              value={value.key}
              onChange={(e) => set({ key: e.target.value })}
              placeholder={t("models.endpoint.keyPlaceholder")}
              className={`${INPUT} font-mono`}
            />
          </label>
          <p className="mt-1 text-[11px] text-fg-subtle">
            {t("models.endpoint.keyHint")}
            {provider?.keyUrl && (
              <>
                {" "}
                <button
                  type="button"
                  data-testid="provider-key-link"
                  onClick={() => void openUrl(provider.keyUrl!).catch(() => {})}
                  className="inline-flex items-center gap-0.5 font-medium text-brand-text hover:underline"
                >
                  {t("models.provider.getKey", { name: provider.name })}
                  <ExternalLink className="h-3 w-3" />
                </button>
              </>
            )}
          </p>
        </div>
      )}

      <div>
        <label className="block">
          <span className={LABEL}>{t("models.endpoint.modelId")}</span>
          <input
            autoCapitalize="off"
            autoCorrect="off"
            spellCheck={false}
            value={value.modelId}
            onChange={(e) => set({ modelId: e.target.value })}
            placeholder={
              listed.data?.length
                ? t("models.endpoint.modelIdPlaceholderPick")
                : t("models.endpoint.modelIdPlaceholder")
            }
            className={`${INPUT} font-mono`}
          />
        </label>
        {listed.isFetching && (
          <p className="mt-1 inline-flex items-center gap-1 text-[11px] text-fg-subtle">
            <Loader2 className="h-3 w-3 animate-spin" /> {t("models.endpoint.listing")}
          </p>
        )}
        {!listed.isFetching && listed.data && listed.data.length > 0 && (
          <label className="mt-2 block">
            <span className="sr-only">{t("models.endpoint.offeredLabel")}</span>
            <select
              data-testid="endpoint-models"
              value={ids?.includes(value.modelId.trim()) ? value.modelId.trim() : ""}
              onChange={(e) => e.target.value && set({ modelId: e.target.value })}
              className={INPUT}
            >
              <option value="">
                {t("models.endpoint.offered", { count: listed.data.length })}
              </option>
              {listed.data.map((m) => (
                <option key={m.id} value={m.id}>
                  {m.id}
                </option>
              ))}
            </select>
          </label>
        )}
        {!listed.isFetching && listed.error && (
          <p data-testid="endpoint-models-error" className="mt-1 text-[11px] text-fg-subtle">
            {t("models.endpoint.listFailed", {
              error: listed.error instanceof Error ? listed.error.message : String(listed.error),
            })}
          </p>
        )}
      </div>

      <div>
        <button
          type="button"
          onClick={() => setAdvanced((a) => !a)}
          aria-expanded={advanced}
          className="inline-flex items-center gap-1 text-xs font-medium text-fg-muted hover:text-fg-soft"
        >
          <ChevronRight className={`h-3.5 w-3.5 transition-transform ${advanced ? "rotate-90" : ""}`} />
          {t("common.advanced")}
        </button>
        {advanced && (
          <div className="mt-2 space-y-3 border-l-2 border-line pl-3">
            <div>
              <label className="block">
                <span className={LABEL}>{t("models.endpoint.name")}</span>
                <input
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  value={value.name}
                  onChange={(e) => set({ name: e.target.value })}
                  placeholder={value.modelId.trim() || t("models.endpoint.namePlaceholder")}
                  aria-invalid={nameBad}
                  className={INPUT}
                />
              </label>
              {nameBad && (
                <p className="mt-1 text-[11px] text-danger">{t("models.endpoint.nameInvalid")}</p>
              )}
            </div>
            <label className="flex items-center gap-2 text-xs text-fg-soft">
              <input
                type="checkbox"
                checked={!value.needsKey}
                onChange={(e) => set({ needsKey: !e.target.checked, key: "", credentialId: "" })}
              />
              {t("models.endpoint.noKey")}
            </label>
            {value.needsKey && credentialOptions.length > 0 && (
              <label className="block">
                <span className={LABEL}>{t("models.endpoint.storedCredential")}</span>
                <select
                  value={value.credentialId}
                  onChange={(e) => set({ credentialId: e.target.value, key: "" })}
                  className={INPUT}
                >
                  <option value="">{t("models.endpoint.pasteNewKey")}</option>
                  {credentialOptions.map((c) => (
                    <option key={c.value} value={c.value}>
                      {c.label}
                    </option>
                  ))}
                </select>
              </label>
            )}
          </div>
        )}
      </div>
    </fieldset>
  );
}
