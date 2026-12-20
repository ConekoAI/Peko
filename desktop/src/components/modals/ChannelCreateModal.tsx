import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Check, Users, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import { useChannelCreate } from "../../hooks/useChannels";
import { usePrincipals } from "../../hooks/usePrincipals";
import { useModalA11y } from "../../hooks/useModalA11y";

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { channelInvite, personDms } from "../../lib/api";
import { personLabel } from "../../lib/people";
import { useRemotePrincipals } from "../../hooks/useRemotePrincipals";

export default function ChannelCreateModal({
  open,
  onClose,
  onCreated,
}: {
  open: boolean;
  onClose: () => void;
  onCreated?: (channelId: string) => void;
}) {
  const { t } = useTranslation();
  // You start the group and own it (runtime ADR-150 D1). One of your
  // pekos on this computer can start it instead, and then owns it.
  const { data: principals } = usePrincipals();
  const [name, setName] = useState("");
  const [creatorName, setCreatorName] = useState<string | null>(null);

  const createMut = useChannelCreate();
  const qc = useQueryClient();
  const { data: people } = useQuery({ queryKey: ["person-dms"], queryFn: personDms, enabled: open });
  const { data: remotes } = useRemotePrincipals();
  const [selected, setSelected] = useState<string[]>([]);
  const [partial, setPartial] = useState<{ id: string; errors: string[] }>();
  const [inviting, setInviting] = useState(false);
  const choices = [
    ...(people ?? []).filter(p => !p.waiting).map(p => ({ id: p.peer, label: personLabel(p) })),
    ...(principals ?? []).filter(p => p.name !== creatorName).map(p => ({ id: p.name, label: p.name })),
    ...(remotes ?? []).map(p => ({ id: p.principalName + "@" + p.runtimeId, label: p.principalName + " (" + p.hubUrl + ")" })),
  ];
  const invitees = choices.filter(p => selected.includes(p.id));

  // Reset form when reopened so a previous attempt doesn't bleed in.
  useEffect(() => {
    if (open) {
      setName("");
      setSelected([]);
      setPartial(undefined);
      setCreatorName(null);
      createMut.reset();
    }
    // We intentionally exclude `createMut` to avoid resetting on every
    // mutation status change — only on open transitions.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const fallback = Array.from(invitees.map(p => p.label).join(", ")).slice(0, 64).join("");
  const trimmedName = name.trim() || fallback;
  const nameValid = trimmedName.length > 0 && Array.from(trimmedName).length <= 64;
  const busy = createMut.isPending || inviting;
  const canSubmit = !busy && (!!partial || nameValid);

  function finish(id: string) {
    onCreated?.(id);
    onClose();
  }

  function handleSubmit() {
    if (!canSubmit) return;
    if (partial) return finish(partial.id);
    createMut.mutate({ creatorName, name: trimmedName }, {
      onSuccess: async id => {
        // Invitations follow the committed create. A failed invitation
        // must never turn a retry into a second group.
        setInviting(true);
        const errors: string[] = [];
        for (const person of invitees) {
          try {
            await channelInvite(id, creatorName, person.id);
          } catch (error) {
            errors.push(person.label + " — " + (error instanceof Error ? error.message : String(error)));
          }
        }
        setInviting(false);
        void qc.invalidateQueries({ queryKey: ["person-groups"] });
        void qc.invalidateQueries({ queryKey: ["channel-info", id] });
        if (errors.length) setPartial({ id, errors });
        else finish(id);
      },
    });
  }

  const principalItems = useMemo(
    () =>
      (principals ?? []).map((p) => ({
        name: p.name,
        label: p.name,
      })),
    [principals],
  );

  const errorMessage =
    createMut.error instanceof Error
      ? createMut.error.message
      : createMut.error
        ? String(createMut.error)
        : null;

  const containerRef = useRef<HTMLDivElement | null>(null);
  const dismiss = useCallback(() => {
    if (!busy) onClose();
  }, [busy, onClose]);
  useModalA11y(open, containerRef, dismiss);

  if (!open) return null;

  return (
    <div
      ref={containerRef}
      role="dialog"
      aria-modal="true"
      aria-labelledby="channel-create-modal-title"
      onClick={(e) => {
        // Backdrop click closes the modal — clicking inside the
        // inner card stops propagation so the form fields don't
        // accidentally dismiss the dialog. P1.5 UX parity.
        if (e.target === e.currentTarget) dismiss();
      }}
      className="modal-backdrop"
    >
      <div className="modal-panel flex w-full max-w-md flex-col">
        <div className="modal-header shrink-0 justify-between">
          <div className="flex items-center gap-2">
            <Users className="h-5 w-5 text-brand-text" />
            <h2
              id="channel-create-modal-title"
              className="modal-title"
            >
              {t("channel.create.title")}
            </h2>
          </div>
          <button
            disabled={busy}
            onClick={dismiss}
            className="btn-icon -mr-1.5"
            aria-label={t("common.close")}
            title={t("common.close")}
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="max-h-[65vh] space-y-4 overflow-y-auto p-5 text-sm text-fg-soft">
          <p className="text-xs text-fg-muted">
            {t("channel.create.intro")}
          </p>

          {choices.length > 0 && <fieldset disabled={busy || !!partial} className="max-h-44 space-y-1 overflow-y-auto">
            <legend className="field-label mb-1">{t("channel.invite.invite")}</legend>
            {choices.map(({ id, label }) => <label key={id} className="flex cursor-pointer items-center gap-2 rounded px-2 py-1 hover:bg-surface-sunken">
              <input type="checkbox" checked={selected.includes(id)} onChange={event =>
                setSelected(event.target.checked ? [...selected, id] : selected.filter(x => x !== id))} />
              <span className="truncate">{label}</span>
            </label>)}
          </fieldset>}
          {partial && <div role="alert" className="note-danger">
            <p>{t("channel.create.partial")}</p>
            {partial.errors.map(error => <p key={error}>{error}</p>)}
          </div>}
          <div>
            <label
              htmlFor="channel-name"
              className="field-label mb-1.5 block"
            >
              {t("channel.create.name")}
            </label>
            <input
              id="channel-name"
              autoFocus
              disabled={busy || !!partial}
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder={fallback || t("channel.create.title")}
              maxLength={64}
              className="input"
              data-testid="channel-create-name"
            />
            {name && !nameValid && (
              <p className="mt-1 text-xs text-danger">
                {t("channel.create.nameInvalid")}
              </p>
            )}
          </div>

          {/* You start it unless you hand that to one of your pekos here. */}
          {principalItems.length > 0 && (
            <div>
              <label htmlFor="channel-creator" className="field-label mb-1.5 block">
                {t("channel.create.startedBy")}
              </label>
              <select
                id="channel-creator"
                disabled={busy || !!partial}
                value={creatorName ?? ""}
                onChange={(e) => setCreatorName(e.target.value || null)}
                className="select"
                data-testid="channel-create-creator"
              >
                <option value="">{t("common.you")}</option>
                {principalItems.map((p) => (
                  <option key={p.name} value={p.name}>
                    {p.label}
                  </option>
                ))}
              </select>
            </div>
          )}

          {errorMessage && (
            <div className="rounded-lg border border-danger/30 bg-danger-soft px-3 py-2 text-xs text-danger">
              {errorMessage}
            </div>
          )}
        </div>

        <div className="modal-footer shrink-0">
          <button
            disabled={busy}
            onClick={dismiss}
            className="btn-secondary"
          >
            {t("common.cancel")}
          </button>
          <button
            onClick={handleSubmit}
            disabled={!canSubmit}
            className="btn-primary"
            data-testid="channel-create-submit"
          >
            <Check className="h-3.5 w-3.5" />
            {partial ? t("common.done") : busy ? t("channel.create.creating") : t("channel.create.create")}
          </button>
        </div>
      </div>
    </div>
  );
}
