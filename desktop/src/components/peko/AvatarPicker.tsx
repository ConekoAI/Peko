import { useRef, useState } from "react";
import { Upload } from "lucide-react";
import { useTranslation } from "react-i18next";

import { AVATAR_PRESETS } from "../../lib/avatarPresets";
import AvatarCropper, { type CroppedPicture } from "./AvatarCropper";

/**
 * The bundled avatar presets as a row of toggle buttons, and, with
 * `onUpload`, a button to pick a picture of one's own and crop it
 * (runtime ADR-137).
 */
export default function AvatarPicker({
  value,
  onPick,
  label,
  disabled,
  uploaded,
  onUpload,
}: {
  /** The current `identity.avatar`; a preset's button shows pressed. */
  value: string;
  onPick: (value: string) => void;
  /** The group's accessible name. */
  label: string;
  disabled?: boolean;
  /** A picture picked here and not saved yet (a `data:` URL). */
  uploaded?: string | null;
  onUpload?: (picture: CroppedPicture) => void;
}) {
  const { t } = useTranslation();
  const [file, setFile] = useState<File | null>(null);
  const input = useRef<HTMLInputElement>(null);
  return (
    <div className="flex flex-wrap gap-1" role="group" aria-label={label} data-testid="avatar-picker">
      {onUpload && (
        <>
          <button
            type="button"
            disabled={disabled}
            onClick={() => input.current?.click()}
            title={t("peko.avatar.upload")}
            aria-label={t("peko.avatar.upload")}
            aria-pressed={!!uploaded}
            data-testid="avatar-upload"
            className={[
              "flex h-9 w-9 items-center justify-center overflow-hidden rounded-full border border-dashed border-line p-0.5 text-fg-muted transition-colors hover:border-brand hover:text-fg-soft",
              uploaded ? "bg-brand-soft ring-2 ring-brand" : "",
            ].join(" ")}
          >
            {uploaded ? (
              <img src={uploaded} alt="" draggable={false} className="h-full w-full rounded-full object-cover" />
            ) : (
              <Upload className="h-4 w-4" />
            )}
          </button>
          <input
            ref={input}
            type="file"
            accept="image/png,image/jpeg,image/webp"
            className="sr-only"
            tabIndex={-1}
            aria-hidden="true"
            data-testid="avatar-upload-file"
            onChange={(e) => {
              const picked = e.target.files?.[0];
              e.target.value = "";
              if (picked) setFile(picked);
            }}
          />
          {file && (
            <AvatarCropper
              file={file}
              onCancel={() => setFile(null)}
              onDone={(picture) => {
                setFile(null);
                onUpload(picture);
              }}
            />
          )}
        </>
      )}
      {AVATAR_PRESETS.map((preset) => (
        <button
          key={preset.value}
          type="button"
          disabled={disabled}
          onClick={() => onPick(preset.value)}
          title={preset.name}
          aria-label={t("peko.new.useAvatar", { emoji: preset.name })}
          aria-pressed={!uploaded && value === preset.value}
          className={[
            "flex h-9 w-9 items-center justify-center rounded-full p-0.5 transition-colors",
            !uploaded && value === preset.value ? "bg-brand-soft ring-2 ring-brand" : "hover:bg-surface-sunken",
          ].join(" ")}
        >
          <img src={preset.src} alt="" draggable={false} className="h-full w-full rounded-full" />
        </button>
      ))}
    </div>
  );
}
