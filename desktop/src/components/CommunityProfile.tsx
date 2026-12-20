import { useEffect, useRef, useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";

import AvatarCropper, { HUB_IMAGE_BASE64, type CroppedPicture } from "./peko/AvatarCropper";
import { hubCommunity } from "../lib/api";
import type { Community } from "../lib/communities";
import { groupMonogram } from "../lib/format";

/** The longest description PekoHub keeps. */
const DESCRIPTION_MAX = 300;

/**
 * A community's picture, or its initials on a tile until it has one. A
 * community is not a face, so it is a rounded square, never a circle.
 */
export function CommunityPicture({
  community,
  size = "sm",
  src,
}: {
  community: Pick<Community, "name" | "picture">;
  size?: "sm" | "lg";
  /** Shown instead of the saved picture (one picked and not saved yet). */
  src?: string | null;
}) {
  const box = size === "lg" ? "size-20 rounded-2xl text-2xl" : "size-10 rounded-lg text-sm";
  const shown = src === undefined ? community.picture : src;
  if (shown) return <img src={shown} alt="" className={`${box} shrink-0 object-cover`} />;
  return (
    <span
      aria-hidden
      className={`${box} grid shrink-0 place-items-center bg-brand-soft font-semibold text-brand-text`}
    >
      {groupMonogram(community.name)}
    </span>
  );
}

/** What the picture becomes on Save. */
type PictureChoice = { kind: "keep" } | { kind: "clear" } | { kind: "upload"; picture: CroppedPicture };

/**
 * Runtime ADR-159 D1b: the owner's picture and description for their
 * community, the same ones PekoHub's site shows. Saved together.
 */
export function CommunityProfileModal({
  open,
  hub,
  community,
  onClose,
}: {
  open: boolean;
  hub: string;
  community: Community;
  onClose: () => void;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const input = useRef<HTMLInputElement>(null);
  const [file, setFile] = useState<File | null>(null);
  const [choice, setChoice] = useState<PictureChoice>({ kind: "keep" });
  const [description, setDescription] = useState(community.description ?? "");

  // Start from the community as it is each time it opens.
  useEffect(() => {
    if (!open) return;
    setChoice({ kind: "keep" });
    setDescription(community.description ?? "");
    save.reset();
    // Only on open: `save` changes with every mutation status.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const save = useMutation({
    mutationFn: async () => {
      const id = community.id;
      if (description.trim() !== (community.description ?? "")) {
        await hubCommunity(hub, { kind: "describe", community: id, description: description.trim() });
      }
      if (choice.kind === "upload") {
        const contentType = choice.picture.dataUrl.startsWith("data:image/png") ? "image/png" : "image/jpeg";
        await hubCommunity(hub, { kind: "setPicture", community: id, image: choice.picture.image, contentType });
      } else if (choice.kind === "clear") {
        await hubCommunity(hub, { kind: "clearPicture", community: id });
      }
    },
    onSuccess: async () => {
      await Promise.all([
        qc.invalidateQueries({ queryKey: ["community"] }),
        qc.invalidateQueries({ queryKey: ["community-directory"] }),
        qc.invalidateQueries({ queryKey: ["joined-communities"] }),
      ]);
      onClose();
    },
  });

  if (!open) return null;
  const shown =
    choice.kind === "upload" ? choice.picture.dataUrl : choice.kind === "clear" ? null : community.picture;
  const changed = choice.kind !== "keep" || description.trim() !== (community.description ?? "");

  return (
    <div className="modal-backdrop">
      <div role="dialog" aria-labelledby="community-profile-title" className="modal-panel w-full max-w-md p-6">
        <div className="flex items-start justify-between gap-4">
          <h2 id="community-profile-title" className="modal-title">
            {t("community.profileTitle")}
          </h2>
          <button onClick={onClose} aria-label={t("common.close")} className="btn-icon -mr-2 -mt-2" title={t("common.close")}>
            <X className="h-4 w-4" />
          </button>
        </div>

        <form
          className="mt-5 space-y-5"
          onSubmit={(e) => {
            e.preventDefault();
            save.mutate();
          }}
        >
          <div>
            <p className="field-label mb-2">{t("community.picture")}</p>
            <div className="flex flex-wrap items-center gap-3">
              <CommunityPicture community={community} size="lg" src={shown} />
              <input
                ref={input}
                type="file"
                accept="image/png,image/jpeg,image/webp,image/gif"
                className="sr-only"
                aria-label={t("community.addPicture")}
                onChange={(e) => {
                  const picked = e.currentTarget.files?.[0];
                  e.currentTarget.value = "";
                  if (picked) setFile(picked);
                }}
              />
              <button type="button" className="btn-secondary btn-sm" disabled={save.isPending} onClick={() => input.current?.click()}>
                {shown ? t("community.changePicture") : t("community.addPicture")}
              </button>
              {shown && (
                <button
                  type="button"
                  className="btn-ghost btn-sm"
                  disabled={save.isPending}
                  onClick={() => setChoice({ kind: "clear" })}
                >
                  {t("community.removePicture")}
                </button>
              )}
            </div>
          </div>

          <div>
            <label className="field-label mb-2 block" htmlFor="community-description">
              {t("community.description")}
            </label>
            <textarea
              id="community-description"
              className="textarea w-full"
              rows={3}
              maxLength={DESCRIPTION_MAX}
              value={description}
              placeholder={t("community.descriptionPlaceholder")}
              onChange={(e) => setDescription(e.target.value)}
            />
            <p className="mt-1 flex justify-between gap-3 text-xs text-fg-subtle">
              <span>{t("community.profileHint")}</span>
              <span className="shrink-0 tabular-nums">
                {description.length}/{DESCRIPTION_MAX}
              </span>
            </p>
          </div>

          {save.error && (
            <p role="alert" className="note-danger">
              {save.error.message}
            </p>
          )}
          <div className="flex justify-end gap-2">
            <button type="button" className="btn-secondary" onClick={onClose}>
              {t("common.cancel")}
            </button>
            <button className="btn-primary" disabled={!changed || save.isPending}>
              {save.isPending ? t("common.saving") : t("common.save")}
            </button>
          </div>
        </form>
      </div>
      {file && (
        <AvatarCropper
          file={file}
          maxBase64={HUB_IMAGE_BASE64}
          onCancel={() => setFile(null)}
          onDone={(picture) => {
            setFile(null);
            setChoice({ kind: "upload", picture });
          }}
        />
      )}
    </div>
  );
}
