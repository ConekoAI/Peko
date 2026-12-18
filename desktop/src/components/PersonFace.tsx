import { useState } from "react";
import { MessageCircle, Pencil, X } from "lucide-react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";

import PekoAvatar from "./peko/PekoAvatar";
import AnchoredCard from "./AnchoredCard";
import { YourFace, YourProfileCard, YourProfileModal } from "./YourProfile";
import { useYourProfile } from "../hooks/useYourProfile";
import { useSettings } from "../hooks/useSettings";
import { usePekohubBundle } from "../hooks/useRuntimes";
import { configuredHubUrl, hubPeople, hubPerson, personDmOpen, type HubPersonFace } from "../lib/api";
import { pekoIdentity } from "../lib/pekoIdentity";

type FaceSize = "xs" | "sm" | "md" | "lg";

/** A person's PekoHub account ID from their address (`user:hub:<account>`), or the ID itself. */
export function accountOf(address: string | null | undefined): string | null {
  if (!address) return null;
  const hub = /^user:hub:(.+)$/.exec(address);
  if (hub) return hub[1];
  return /^[0-9a-f-]{36}$/i.test(address) ? address : null;
}

/**
 * Someone's face as PekoHub has it, while the app is signed in (PekoHub
 * names people only to someone signed in). Kept a while: faces change
 * rarely.
 */
export function usePersonFace(account: string | null) {
  const { data: settings } = useSettings();
  const hub = configuredHubUrl(settings);
  const { data: bundle } = usePekohubBundle();
  const { data } = useQuery({
    queryKey: ["hub-person-face", hub, account],
    queryFn: async () => (await hubPeople(hub, [account as string]))[0] ?? null,
    enabled: !!account && !!bundle,
    staleTime: 10 * 60_000,
    retry: false,
  });
  return data ?? null;
}

/** Someone's whole PekoHub profile, bio included, by handle. */
function usePersonProfile(handle: string | null | undefined) {
  const { data: settings } = useSettings();
  const hub = configuredHubUrl(settings);
  const { data } = useQuery({
    queryKey: ["hub-person", hub, handle],
    queryFn: () => hubPerson(hub, handle as string),
    enabled: !!handle,
    staleTime: 5 * 60_000,
    retry: false,
  });
  return data ?? null;
}

/** A face from what PekoHub has: the preset, else the picture, else initials. */
function HubFace({ name, face, size }: { name: string; face: HubPersonFace | null; size: FaceSize }) {
  return (
    <PekoAvatar
      peko={pekoIdentity({ name: name || "?", avatar: face?.preset ?? null, source: {} })}
      picture={face?.preset ? null : (face?.picture ?? null)}
      size={size}
    />
  );
}

/**
 * A person's face: yours as your profile has it; anyone else's as
 * PekoHub has it, else their initials.
 */
export function PersonFace({
  address,
  name,
  isYou,
  size = "md",
}: {
  /** Their address (`user:hub:<account>`) or PekoHub account ID. */
  address?: string | null;
  name: string;
  isYou?: boolean;
  size?: FaceSize;
}) {
  if (isYou) return <OwnFace name={name} size={size} />;
  return <OtherFace address={address} name={name} size={size} />;
}

function OwnFace({ name, size }: { name: string; size: FaceSize }) {
  const { profile } = useYourProfile();
  if (profile) return <YourFace profile={profile} size={size} />;
  return <HubFace name={name} face={null} size={size} />;
}

function OtherFace({ address, name, size }: { address?: string | null; name: string; size: FaceSize }) {
  const face = usePersonFace(accountOf(address));
  return <HubFace name={name} face={face} size={size} />;
}

/**
 * A person's face by their PekoHub handle, for where that is all there
 * is to go on (the author of a post): as PekoHub has it, else initials.
 */
export function HandleFace({ handle, name, size = "md" }: { handle: string; name: string; size?: FaceSize }) {
  const face = usePersonProfile(handle);
  return <HubFace name={name} face={face} size={size} />;
}

/** A person's face that opens their profile card beside it. */
export function PersonFaceButton({
  address,
  name,
  handle,
  isYou,
  size = "md",
}: {
  address?: string | null;
  name: string;
  handle?: string | null;
  isYou?: boolean;
  size?: FaceSize;
}) {
  const { t } = useTranslation();
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);
  return (
    <>
      <button
        type="button"
        onClick={(e) => {
          const at = e.currentTarget;
          setAnchor((was) => (was ? null : at));
        }}
        aria-expanded={!!anchor}
        className="shrink-0 rounded-full transition-opacity hover:opacity-80"
        aria-label={t("hub.profile.of", { name })}
        data-testid="person-face"
      >
        <PersonFace address={address} name={name} isYou={isYou} size={size} />
      </button>
      {anchor && (
        <PersonProfileModal
          address={address}
          name={name}
          handle={handle}
          isYou={isYou}
          anchor={anchor}
          onClose={() => setAnchor(null)}
        />
      )}
    </>
  );
}

/**
 * A person's profile card: their face, name, handle and bio. Yours shows
 * your profile with Edit; anyone else's comes from PekoHub. Given an
 * `anchor`, it opens beside it; else in the middle of the window.
 */
export function PersonProfileModal({
  address,
  name,
  handle,
  isYou,
  inChat,
  anchor,
  onClose,
}: {
  address?: string | null;
  name: string;
  handle?: string | null;
  isYou?: boolean;
  /** Opened from your chat with them: there is nowhere to go from here. */
  inChat?: boolean;
  /** What it was opened from (a face, a member's row): it opens beside it. */
  anchor?: HTMLElement | null;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const { profile } = useYourProfile();
  const account = accountOf(address);
  const [editing, setEditing] = useState(false);
  const face = usePersonFace(isYou ? null : accountOf(address));
  const shownHandle = isYou ? (profile?.handle ?? handle) : (face?.handle ?? handle);
  const full = usePersonProfile(isYou ? null : shownHandle);
  const shown = full ?? face;
  const shownName = shown?.displayName ?? name;

  if (isYou && profile && editing) {
    return <YourProfileModal profile={profile} onClose={onClose} />;
  }

  const body =
        isYou && profile ? (
          <div className={anchor ? "px-3 py-4" : "px-3 pb-4"}>
            <YourProfileCard profile={profile} />
            <div className="mt-2 flex justify-end px-2.5">
              <button onClick={() => setEditing(true)} className="btn-secondary btn-sm">
                <Pencil className="h-3.5 w-3.5" />
                {t("hub.menu.editProfile")}
              </button>
            </div>
          </div>
        ) : (
          <div
            className={["flex items-start gap-3 px-5 pb-5", anchor ? "pt-5" : ""].join(" ")}
            data-testid="person-profile-card"
          >
            <HubFace name={shownName} face={shown} size="lg" />
            <div className="min-w-0 flex-1">
              <p className="truncate text-sm font-semibold text-fg">{shownName}</p>
              {shownHandle && <p className="truncate text-xs text-fg-muted">@{shownHandle}</p>}
              {shown?.bio ? (
                <p className="mt-1.5 whitespace-pre-line break-words text-xs text-fg-soft">{shown.bio}</p>
              ) : !shownHandle ? (
                <p className="mt-1.5 text-xs text-fg-subtle">{t("hub.profile.notOnHub")}</p>
              ) : null}
              {account && !inChat && (
                <MessageButton account={account} name={shownName} onOpened={onClose} />
              )}
            </div>
          </div>
        );

  if (anchor) {
    return (
      <AnchoredCard
        anchor={anchor}
        onClose={onClose}
        label={t("hub.profile.of", { name: shownName })}
        testId="person-profile-modal"
      >
        {body}
      </AnchoredCard>
    );
  }
  return (
    <div className="modal-backdrop" onClick={onClose} data-testid="person-profile-modal">
      <div className="modal-panel w-full max-w-sm" onClick={(e) => e.stopPropagation()}>
        <div className="flex justify-end p-2 pb-0">
          <button onClick={onClose} className="btn-icon" aria-label={t("common.close")} title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        </div>
        {body}
      </div>
    </div>
  );
}

/**
 * On someone's profile card: open your chat with them, as "Open Chat"
 * does for a peko. A first message to them is a message request
 * (runtime ADR-095 D6).
 */
function MessageButton({
  account,
  name,
  onOpened,
}: {
  account: string;
  name: string;
  onOpened: () => void;
}) {
  const { t } = useTranslation();
  const navigate = useNavigate();
  const qc = useQueryClient();
  const open = useMutation({
    mutationFn: () => personDmOpen(account, name || undefined),
    onSuccess: (channelId) => {
      void qc.invalidateQueries({ queryKey: ["person-dms"] });
      onOpened();
      void navigate({
        to: "/people/$channelId",
        params: { channelId },
        search: { runtimeId: "local" },
      });
    },
  });
  return (
    <div className="mt-3">
      <button
        type="button"
        onClick={() => open.mutate()}
        disabled={open.isPending}
        className="btn-secondary btn-sm"
        data-testid="person-profile-message"
      >
        <MessageCircle className="h-3.5 w-3.5" />
        {open.isPending ? t("people.opening") : t("people.message")}
      </button>
      {open.error && (
        <p role="alert" className="mt-1 text-xs text-danger">
          {open.error instanceof Error ? open.error.message : String(open.error)}
        </p>
      )}
    </div>
  );
}
