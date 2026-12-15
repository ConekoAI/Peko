import { useEffect, useState, type ReactNode } from "react";
import { Check, Copy, Loader2, SlidersHorizontal, Trash2, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import PekoAvatar from "../peko/PekoAvatar";
import UsageMeter from "../peko/UsageMeter";
import ReportPicture from "../peko/ReportPicture";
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
import { usePrincipalStatus, type PrincipalStatusValue } from "../../hooks/usePrincipalStatus";
import { useRemotePeko, useRemotePrincipalRemove } from "../../hooks/useRemotePrincipals";
import { pekoIdentity, pekoTitle, type PekoIdentity } from "../../lib/pekoIdentity";
import { pictureHash } from "../../lib/avatarPresets";
import { hubWebOrigin } from "../../lib/api";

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
 * A peko's profile card, as a person has one: its face with its dot, its
 * name, handle and bio, and what there is to know about it. It is one
 * card (`PekoCard`) wherever the peko runs: one on another computer adds
 * the line that names that computer, and nothing else tells them apart.
 * Its owner sees its spend in the card's header, wherever it runs, and
 * goes on from here to its settings on the computer it runs on.
 */
export default function PekoProfileModal({ runtimeId, ...rest }: Props) {
  if (runtimeId && runtimeId !== "local") return <RemotePekoCard {...rest} runtimeId={runtimeId} />;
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

/** `https://pekohub.org/` → `pekohub.org`. */
function hostOf(url: string): string {
  try {
    return new URL(url).host;
  } catch {
    return url;
  }
}

/** The card itself: the same for every peko. */
function PekoCard({
  name,
  title,
  peko,
  presence,
  bio,
  missing,
  meter,
  facts,
  foot,
  anchor,
  onClose,
}: {
  /** Its handle. */
  name: string;
  title: string;
  peko: PekoIdentity;
  presence: PrincipalStatusValue;
  bio?: string | null;
  /** Said in the bio's place when the peko isn't there. */
  missing?: string | null;
  /** Its spend, in the card's header. */
  meter?: ReactNode;
  facts?: ReactNode;
  foot?: ReactNode;
  anchor?: HTMLElement | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const label = t("peko.remote.profileLabel", { name: title });
  const body = (
    <>
      <div className="flex min-h-9 items-center justify-end gap-1 p-2 pb-0">
        {meter}
        {!anchor && (
          <button onClick={onClose} className="btn-icon" aria-label={t("common.close")} title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        )}
      </div>
      <div className="flex items-start gap-3 px-5" data-testid="peko-profile-card">
        <PekoAvatar peko={peko} size="lg" presence={presence} />
        <div className="min-w-0 flex-1">
          <p className="truncate text-sm font-semibold text-fg">{title}</p>
          <p className="truncate text-xs text-fg-muted" data-testid="peko-handle">
            @{name}
          </p>
          {bio && <p className="mt-1.5 whitespace-pre-line break-words text-xs text-fg-soft">{bio}</p>}
          {missing && <p className="mt-1.5 text-xs text-fg-subtle">{missing}</p>}
        </div>
      </div>
      {facts && <div className="mx-5 mt-4 space-y-2.5 border-t border-line pt-4">{facts}</div>}
      {foot ? <div className="flex justify-end px-5 pb-5 pt-4">{foot}</div> : <div className="pb-5" />}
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

/** A peko of this computer. */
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

  const model = principal?.preferredModelId
    ? (models?.find((m) => m.id === principal.preferredModelId)?.displayName ?? principal.preferredModelId)
    : "—";
  const isOwner = !!principal && isLocalUser(principal.owner, linked?.id);

  return (
    <PekoCard
      name={principalName}
      title={principal ? pekoTitle(principal) : principalName}
      peko={pekoIdentity(principal ?? { name: principalName })}
      presence={status}
      bio={principal?.description}
      missing={principal ? null : t("peko.profile.notFound")}
      anchor={anchor}
      onClose={onClose}
      // Its spend, only to its owner.
      meter={
        isOwner && (
          <UsageMeter
            name={principalName}
            onOpen={() => setSettings("usage")}
            onSeeAll={() => {
              onClose();
              openSettings("usage");
            }}
            extra={usageExtra}
          />
        )
      }
      facts={
        principal && (
          <>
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
          </>
        )
      }
      foot={
        isOwner && (
          <button
            type="button"
            onClick={() => setSettings("profile")}
            className="btn-secondary btn-sm"
            data-testid="open-peko-settings"
          >
            <SlidersHorizontal className="h-3.5 w-3.5" />
            {t("peko.settings.title")}
          </button>
        )
      }
    />
  );
}

/**
 * A peko on another computer, from PekoHub's record of it. One of yours
 * reads as one of this computer's does, with the computer it runs on.
 * Someone else's has its page's link and leaves your list from here.
 */
function RemotePekoCard({
  open,
  principalName,
  runtimeId,
  onClose,
  onRemoved,
  anchor,
}: Omit<Props, "runtimeId" | "usageExtra"> & { runtimeId: string }) {
  const { t } = useTranslation();
  const { record, status, identity, description, title } = useRemotePeko(runtimeId, principalName);
  const you = useYou();
  const removeMut = useRemotePrincipalRemove();
  const [confirmingRemove, setConfirmingRemove] = useState(false);
  const [copied, setCopied] = useState(false);

  if (!open) return null;

  const mine = !!record?.fromAccount;
  // The peko's page on the hub's website, `/owner/name` (pekohub ADR-009). A
  // private peko has no page there, so it has no link to share.
  const shareUrl =
    record && !mine && record.exposure !== "private"
      ? `${hubWebOrigin(record.hubUrl)}/${record.owner}/${encodeURIComponent(record.principalName)}`
      : null;
  const removeError =
    removeMut.error instanceof Error ? removeMut.error.message : removeMut.error ? String(removeMut.error) : null;
  const picture = pictureHash(identity.avatar);
  const computer = record?.runtimeName?.trim() || t("peko.remote.yourOtherComputer");

  function copyShareUrl() {
    if (!shareUrl) return;
    void navigator.clipboard?.writeText(shareUrl).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });
  }

  function remove() {
    if (!record) return;
    removeMut.mutate(
      { hubUrl: record.hubUrl, owner: record.owner, principalName: record.principalName },
      {
        onSuccess: () => {
          onClose();
          onRemoved?.();
        },
      },
    );
  }

  return (
    <PekoCard
      name={principalName}
      title={title ?? principalName}
      peko={identity}
      presence={status.data?.status ?? "unknown"}
      bio={description}
      missing={record ? null : t("peko.remote.gone")}
      anchor={anchor}
      onClose={onClose}
      // Its spend, read from the computer it runs on; only to its owner.
      meter={mine && <UsageMeter name={principalName} runtimeId={runtimeId} header setOn={computer} />}
      facts={
        record && (
          <>
            <Fact label={t("peko.profile.hub")}>
              {record.hasInviteToken ? t("peko.remote.accessInvite") : registrationLabel(record.exposure)}
            </Fact>
            <Fact label={t("peko.profile.owner")}>
              {mine ? (you.handle ? `${you.name} (@${you.handle})` : you.name) : `@${record.owner}`}
            </Fact>
            {/* The one line a peko of this computer doesn't have. */}
            {mine ? (
              <Fact label={t("peko.remote.runsOn")}>
                <span data-testid="peko-computer">{computer}</span>
              </Fact>
            ) : (
              <Fact label={t("peko.remote.reachedThrough")}>{hostOf(record.hubUrl)}</Fact>
            )}
            {record.hubId && (
              <IdentityCodeRow
                of={`peko:hub:${record.hubId}`}
                label={t("peko.code.label")}
                hint={
                  mine
                    ? t("peko.code.ownHint", { name: principalName })
                    : t("peko.code.remoteHint", { name: principalName })
                }
                unknown={t("peko.code.unknown")}
                testId="remote-peko-code"
                copyOnly={mine}
              />
            )}
            {shareUrl && (
              <div className="flex items-center gap-2 rounded-lg border border-line bg-surface-sunken px-3 py-2">
                <code className="min-w-0 flex-1 truncate text-xs text-fg-soft">{shareUrl}</code>
                <button
                  type="button"
                  onClick={copyShareUrl}
                  aria-label={t("peko.remote.copyShareLink")}
                  title={t("peko.remote.copyShareLink")}
                  className="btn-icon shrink-0"
                >
                  {copied ? <Check className="h-3.5 w-3.5 text-brand-text" /> : <Copy className="h-3.5 w-3.5" />}
                </button>
              </div>
            )}
            {!mine && picture && <ReportPicture hub={record.hubUrl} hash={picture} />}
          </>
        )
      }
      // One of yours follows your account: nothing to remove by hand.
      foot={
        record &&
        !mine &&
        (confirmingRemove ? (
          <div className="w-full space-y-2">
            <p className="text-xs text-fg-soft">{t("peko.remote.removeConfirm", { name: principalName })}</p>
            {removeError && <p className="text-xs text-danger">{removeError}</p>}
            <div className="flex justify-end gap-2">
              <button type="button" onClick={() => setConfirmingRemove(false)} className="btn-ghost btn-sm">
                {t("common.cancel")}
              </button>
              <button type="button" onClick={remove} disabled={removeMut.isPending} className="btn-danger-solid btn-sm">
                {removeMut.isPending && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
                {t("common.remove")}
              </button>
            </div>
          </div>
        ) : (
          <button type="button" onClick={() => setConfirmingRemove(true)} className="btn-danger btn-sm">
            <Trash2 className="h-3.5 w-3.5" />
            {t("peko.remote.removeFromList")}
          </button>
        ))
      }
    />
  );
}
