import { useState } from "react";
import { Loader2, Undo2, X } from "lucide-react";
import { useTranslation } from "react-i18next";

import AvatarPicker from "./peko/AvatarPicker";
import type { CroppedPicture } from "./peko/AvatarCropper";
import BioField from "./peko/BioField";
import PekoAvatar from "./peko/PekoAvatar";
import { useAvatarPicture } from "../hooks/useAvatarPicture";
import { useSaveYourProfile, type ProfileChange, type YourProfile } from "../hooks/useYourProfile";
import { pekoIdentity } from "../lib/pekoIdentity";

/** The longest name, in characters (runtime and PekoHub limit). */
const NAME_MAX = 64;

/** Your face: your picture or preset, else your initials. */
export function YourFace({
  profile,
  size = "md",
}: {
  profile: YourProfile;
  size?: "xs" | "sm" | "md" | "lg" | "xl";
}) {
  return (
    <PekoAvatar
      peko={pekoIdentity({ name: profile.name || "?", avatar: profile.avatar, source: {} })}
      picture={profile.picture}
      size={size}
    />
  );
}

/**
 * Your profile card, as a peko has one: your face, name, handle and bio.
 * Signed in it is your PekoHub profile.
 */
export function YourProfileCard({ profile }: { profile: YourProfile }) {
  return (
    <div className="flex items-start gap-3 px-2.5 py-2" data-testid="your-profile-card">
      <YourFace profile={profile} size="lg" />
      <div className="min-w-0 flex-1">
        <p className="truncate text-sm font-semibold text-fg">{profile.name}</p>
        {profile.handle && <p className="truncate text-xs text-fg-muted">@{profile.handle}</p>}
        {profile.bio && (
          <p className="mt-1 line-clamp-4 whitespace-pre-line break-words text-xs text-fg-soft">
            {profile.bio}
          </p>
        )}
      </div>
    </div>
  );
}

/** What the picture becomes on Save. */
type PictureChoice =
  | { kind: "keep" }
  | { kind: "preset"; value: string }
  | { kind: "signIn" }
  | { kind: "upload"; picture: CroppedPicture };

/**
 * Edit your profile: picture (a garden preset or your own), name and bio.
 * Signed in, it saves to PekoHub; signed out, on this computer.
 */
export function YourProfileModal({ profile, onClose }: { profile: YourProfile; onClose: () => void }) {
  const { t } = useTranslation();
  const save = useSaveYourProfile();
  const [name, setName] = useState(profile.name);
  const [bio, setBio] = useState(profile.bio ?? "");
  const [choice, setChoice] = useState<PictureChoice>({ kind: "keep" });
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Your own picture kept on this computer, for the upload slot.
  const ownPicture = useAvatarPicture(profile.avatar?.startsWith("img:") ? profile.avatar : null, {});

  const trimmedName = name.trim().replace(/\s+/g, " ");
  const change: ProfileChange = {};
  if (trimmedName && trimmedName !== profile.name) change.name = trimmedName;
  if (bio.trim() !== (profile.bio ?? "").trim()) change.bio = bio.trim();
  if (choice.kind === "upload") change.image = choice.picture.image;
  else if (choice.kind === "signIn") change.avatar = "";
  else if (choice.kind === "preset" && choice.value !== profile.avatar) change.avatar = choice.value;
  const changed = Object.keys(change).length > 0;

  async function handleSave() {
    setSaving(true);
    setError(null);
    try {
      await save(profile, change);
      onClose();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setSaving(false);
    }
  }

  // The preset button pressed, and the picture in the upload slot.
  const pressed =
    choice.kind === "preset" ? choice.value : choice.kind === "keep" ? (profile.avatar ?? "") : "";
  const uploaded =
    choice.kind === "upload"
      ? choice.picture.dataUrl
      : choice.kind === "keep"
        ? (ownPicture ?? (profile.onHub && !profile.avatar && !profile.signInPicture ? profile.picture : null))
        : null;
  const onSignInPicture = choice.kind === "signIn" || (choice.kind === "keep" && profile.signInPicture);
  const preview: YourProfile = {
    ...profile,
    name: trimmedName || profile.name,
    avatar: choice.kind === "preset" ? choice.value : choice.kind === "keep" ? profile.avatar : null,
    picture:
      choice.kind === "upload"
        ? choice.picture.dataUrl
        : choice.kind === "keep" || (choice.kind === "signIn" && profile.signInPicture)
          ? profile.picture
          : null,
  };

  return (
    <div className="modal-backdrop" data-testid="your-profile-modal">
      <div className="modal-panel flex max-h-[80vh] w-full max-w-lg flex-col">
        <div className="modal-header shrink-0 justify-between">
          <div className="flex min-w-0 items-center gap-3">
            <YourFace profile={preview} size="lg" />
            <div className="min-w-0">
              <h2 className="truncate text-lg font-semibold text-fg">{t("hub.profile.title")}</h2>
              <p className="text-xs text-fg-muted">
                {profile.onHub
                  ? t("hub.profile.onHub", { handle: profile.handle ?? "" })
                  : t("hub.profile.local")}
              </p>
            </div>
          </div>
          <button onClick={onClose} className="btn-icon -mr-1.5" aria-label={t("common.close")} title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="flex-1 space-y-4 overflow-y-auto p-5 text-sm">
          <div>
            <div className="mb-1.5 flex items-center justify-between">
              <span className="field-label block">{t("peko.new.avatar")}</span>
              {profile.onHub && !onSignInPicture && (
                <button
                  type="button"
                  onClick={() => setChoice({ kind: "signIn" })}
                  className="inline-flex items-center gap-1 text-xs text-fg-muted hover:text-fg-soft"
                  data-testid="use-sign-in-picture"
                >
                  <Undo2 className="h-3 w-3" />
                  {t("hub.menu.useSignInPicture")}
                </button>
              )}
            </div>
            <AvatarPicker
              value={pressed}
              label={t("peko.profile.avatarSuggestions")}
              onPick={(value) => setChoice({ kind: "preset", value })}
              uploaded={uploaded}
              onUpload={(picture) => setChoice({ kind: "upload", picture })}
              disabled={saving}
            />
          </div>

          <div>
            <label htmlFor="your-profile-name" className="field-label mb-1.5 block">
              {t("hub.profile.name")}
            </label>
            <input
              id="your-profile-name"
              type="text"
              value={name}
              maxLength={NAME_MAX}
              onChange={(e) => setName(e.target.value)}
              autoComplete="name"
              className="input"
            />
          </div>

          <div>
            <label htmlFor="your-profile-bio" className="field-label mb-1.5 block">
              {t("peko.new.bio")}
            </label>
            <BioField
              id="your-profile-bio"
              value={bio}
              onChange={setBio}
              placeholder={t("hub.profile.bioPlaceholder")}
            />
          </div>

          {error && (
            <div className="note-danger px-3 py-2 text-xs" data-testid="your-profile-error">
              {t("hub.profile.saveFailed", { error })}
            </div>
          )}
        </div>

        <div className="modal-footer shrink-0">
          <button onClick={onClose} disabled={saving} className="btn-secondary">
            {t("common.cancel")}
          </button>
          <button
            onClick={() => void handleSave()}
            disabled={!changed || !trimmedName || saving}
            className="btn-primary"
          >
            {saving && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            {t("common.save")}
          </button>
        </div>
      </div>
    </div>
  );
}
