import { useEffect, useState, type ReactNode } from "react";
import { Circle, SlidersHorizontal, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import PekoAvatar from "../peko/PekoAvatar";
import UsageMeter from "../peko/UsageMeter";
import AnchoredCard from "../AnchoredCard";
import { openSettings } from "../../lib/settingsModal";
import { IdentityCodeRow } from "../IdentityCode";
import PrincipalProfileModal, {
  effectiveRegistration,
  ownerLabel,
  registrationLabel,
} from "./PrincipalProfileModal";
import { useLocalUserAccount, usePrincipal, useYou } from "../../hooks/usePrincipals";
import { isLocalUser } from "../../hooks/usePekoDirectory";
import { useModels } from "../../hooks/useModels";
import { usePrincipalStatus, statusBadge } from "../../hooks/usePrincipalStatus";
import { pekoIdentity, pekoTitle } from "../../lib/pekoIdentity";

interface Props {
  open: boolean;
  principalName: string;
  /** Where the peko runs: `local` (default), or `hub:<url>` for a remote one. */
  runtimeId?: string;
  onClose: () => void;
  onRemoved?: () => void;
  /** What it was opened from (a face, a member's row): it opens beside it. */
  anchor?: HTMLElement | null;
  /** More in its usage card (in a group: its wake limit there). */
  usageExtra?: (close: () => void) => ReactNode;
}

/**
 * A peko's profile card, as a person has one: its face, name, handle,
 * status and bio, and what there is to know about it. Its owner sees its
 * spend in the card's header and goes on from here to its settings. A
 * peko on another computer has its own profile (`RemotePekoProfile`).
 */
export default function PekoProfileModal({ runtimeId, ...rest }: Props) {
  if (runtimeId && runtimeId !== "local") {
    const { open, principalName, onClose, onRemoved } = rest;
    return (
      <PrincipalProfileModal
        open={open}
        principalName={principalName}
        runtimeId={runtimeId}
        onClose={onClose}
        onRemoved={onRemoved}
      />
    );
  }
  return <LocalPekoCard {...rest} />;
}

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="flex items-start justify-between gap-6 text-sm">
      <span className="shrink-0 text-fg-muted">{label}</span>
      <span className="min-w-0 break-words text-right font-medium text-fg">{children}</span>
    </div>
  );
}

function LocalPekoCard({ open, principalName, onClose, onRemoved, anchor, usageExtra }: Omit<Props, "runtimeId">) {
  const { t } = useTranslation();
  const { data: principal } = usePrincipal(principalName);
  const { data: models } = useModels();
  const { data: linked } = useLocalUserAccount();
  const you = useYou();
  const status = usePrincipalStatus("local", principalName).data?.status ?? "unknown";
  // Its settings take the card's place, at its usage when asked from there.
  const [settings, setSettings] = useState<false | "profile" | "usage">(false);
  useEffect(() => {
    if (!open) setSettings(false);
  }, [open]);

  if (!open) return null;
  if (settings) {
    return (
      <PrincipalProfileModal
        open
        principalName={principalName}
        focus={settings === "usage" ? "usage" : undefined}
        onClose={onClose}
        onRemoved={onRemoved}
      />
    );
  }

  const title = principal ? pekoTitle(principal) : principalName;
  const model = principal?.preferredModelId
    ? (models?.find((m) => m.id === principal.preferredModelId)?.displayName ?? principal.preferredModelId)
    : "—";
  const isOwner = !!principal && isLocalUser(principal.owner, linked?.id);
  const badge = statusBadge(status);

  const label = t("peko.remote.profileLabel", { name: title });
  const body = (
    <>
      {/* Its spend, only to its owner. */}
      <div className="flex min-h-9 items-center justify-end gap-1 p-2 pb-0">
        {isOwner && (
          <UsageMeter
            name={principalName}
            onOpen={() => setSettings("usage")}
            onSeeAll={() => {
              onClose();
              openSettings("usage");
            }}
            extra={usageExtra}
          />
        )}
        {!anchor && (
          <button onClick={onClose} className="btn-icon" aria-label={t("common.close")} title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        )}
      </div>
      <div className="flex items-start gap-3 px-5" data-testid="peko-profile-card">
        <PekoAvatar peko={pekoIdentity(principal ?? { name: principalName })} size="lg" />
        <div className="min-w-0 flex-1">
          <p className="truncate text-sm font-semibold text-fg">{title}</p>
          <p className="truncate text-xs text-fg-muted" data-testid="peko-handle">
            @{principalName}
          </p>
          {status !== "unknown" && (
            <p className="mt-1 inline-flex items-center gap-1.5 text-xs text-fg-muted">
              <Circle className={`h-2 w-2 fill-current ${badge.color}`} aria-hidden="true" />
              <span data-testid="live-status-label">{badge.label}</span>
            </p>
          )}
          {principal?.description && (
            <p className="mt-1.5 whitespace-pre-line break-words text-xs text-fg-soft">
              {principal.description}
            </p>
          )}
          {!principal && <p className="mt-1.5 text-xs text-fg-subtle">{t("peko.profile.notFound")}</p>}
        </div>
      </div>
      {principal && (
        <div className="mx-5 mt-4 space-y-2.5 border-t border-line pt-4">
          <Fact label={t("peko.profile.hub")}>{registrationLabel(effectiveRegistration(principal))}</Fact>
          <Fact label={t("common.model")}>{model}</Fact>
          <Fact label={t("peko.profile.owner")}>{ownerLabel(principal.owner, linked, you)}</Fact>
          <IdentityCodeRow
            of={principal.name}
            label={t("peko.code.label")}
            hint={t("peko.code.ownHint", { name: principal.name })}
            testId="peko-code"
            copyOnly
          />
        </div>
      )}
      <div className="flex justify-end px-5 pb-5 pt-4">
        {isOwner && (
          <button
            type="button"
            onClick={() => setSettings("profile")}
            className="btn-secondary btn-sm"
            data-testid="open-peko-settings"
          >
            <SlidersHorizontal className="h-3.5 w-3.5" />
            {t("peko.settings.title")}
          </button>
        )}
      </div>
    </>
  );

  if (anchor) {
    return (
      <AnchoredCard anchor={anchor} onClose={onClose} label={label} testId="peko-profile-modal">
        {body}
      </AnchoredCard>
    );
  }
  return (
    <div className="modal-backdrop" onClick={onClose} data-testid="peko-profile-modal">
      <div role="dialog" aria-label={label} className="modal-panel w-full max-w-sm" onClick={(e) => e.stopPropagation()}>
        {body}
      </div>
    </div>
  );
}
