import { useAvatarPicture } from "../../hooks/useAvatarPicture";
import type { AvatarSource } from "../../lib/api";
import { avatarPreset, pictureHash } from "../../lib/avatarPresets";
import { accentStyle, type PekoIdentity } from "../../lib/pekoIdentity";

const SIZES = {
  sm: "h-6 w-6 text-[10px]",
  md: "h-8 w-8 text-xs",
  lg: "h-12 w-12 text-base",
  xl: "h-11 w-11 text-sm",
} as const;

/**
 * A peko's face: its own picture (`img:<hash>`, drawn through the
 * engine), a bundled preset's picture, else the emoji or monogram an
 * older client chose, else its initials, on its accent colour.
 * `picture` (a `data:` URL) shows a picture not saved yet. Decorative —
 * the name beside it is the accessible label.
 */
export default function PekoAvatar({
  peko,
  size = "md",
  picture,
}: {
  peko: PekoIdentity;
  size?: keyof typeof SIZES;
  picture?: string | null;
}) {
  const hash = pictureHash(peko.avatar);
  const preset = avatarPreset(peko.avatar);
  const emoji = !hash && !preset && peko.avatar && !/^[\p{L}\p{N}]{1,3}$/u.test(peko.avatar);
  const initials = <span>{peko.initials}</span>;
  return (
    <span
      aria-hidden="true"
      data-testid="peko-avatar"
      data-accent={peko.accent}
      data-preset={preset?.value}
      data-picture={hash ?? undefined}
      style={accentStyle(peko.accent)}
      className={[
        "inline-flex shrink-0 select-none items-center justify-center overflow-hidden rounded-full font-semibold",
        SIZES[size],
      ].join(" ")}
    >
      {picture ? (
        <Picture src={picture} />
      ) : hash ? (
        <UploadedPicture avatar={peko.avatar} source={peko.source} fallback={initials} />
      ) : preset ? (
        <Picture src={preset.src} />
      ) : (
        <span className={emoji ? "text-[1.35em] leading-none" : ""}>{peko.avatar ?? peko.initials}</span>
      )}
    </span>
  );
}

function Picture({ src, className }: { src: string; className?: string }) {
  return (
    <img
      src={src}
      alt=""
      draggable={false}
      className={className ?? "h-full w-full object-cover"}
    />
  );
}

/** An uploaded picture, or `fallback` until (or unless) the engine has it. */
function UploadedPicture({
  avatar,
  source,
  fallback,
  className,
}: {
  avatar: string | null;
  source?: AvatarSource;
  fallback: React.ReactNode;
  className?: string;
}) {
  const src = useAvatarPicture(avatar, source);
  return src ? <Picture src={src} className={className} /> : <>{fallback}</>;
}

const GLYPH = "inline-block h-[1.25em] w-[1.25em] rounded-full align-[-0.25em] object-cover";

/**
 * An avatar inline with text (a starter chip, a search hit): a picture
 * at the text's height, else the emoji or monogram itself. An uploaded
 * picture that can't be had shows nothing.
 */
export function AvatarGlyph({
  avatar,
  source,
  className,
}: {
  avatar: string;
  source?: AvatarSource;
  className?: string;
}) {
  const preset = avatarPreset(avatar);
  if (pictureHash(avatar)) {
    return (
      <span aria-hidden="true" className={className}>
        <UploadedPicture avatar={avatar} source={source} fallback={null} className={GLYPH} />
      </span>
    );
  }
  if (preset) {
    return (
      <img
        src={preset.src}
        alt=""
        aria-hidden="true"
        draggable={false}
        className={[GLYPH, className ?? ""].join(" ")}
      />
    );
  }
  return (
    <span aria-hidden="true" className={className}>
      {avatar}
    </span>
  );
}
