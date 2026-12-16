import { useAvatarPicture } from "../../hooks/useAvatarPicture";
import type { AvatarSource } from "../../lib/api";
import { avatarPreset, pictureHash } from "../../lib/avatarPresets";
import { accentStyle, type PekoIdentity } from "../../lib/pekoIdentity";
import { statusBadge, type PrincipalStatusValue } from "../../hooks/usePrincipalStatus";

const SIZES = {
  // Beside a line of small text (who wrote a note, who sits in): one letter at most.
  xs: "h-4 w-4 text-2xs leading-none",
  // Among a header's tools, the size of their icons' buttons.
  ic: "h-5 w-5 text-2xs leading-none",
  sm: "h-6 w-6 text-2xs",
  md: "h-8 w-8 text-xs",
  lg: "h-12 w-12 text-base",
  xl: "h-11 w-11 text-sm",
} as const;

/** The presence dot's width at each face size, in px. */
const DOT = { xs: 6, ic: 6, sm: 8, md: 10, lg: 14, xl: 12 } as const;

/** The dot's fill: lime lives, grey is away (a ring, so it isn't told by colour alone). */
const DOT_TONE: Record<Exclude<PrincipalStatusValue, "unknown">, string> = {
  online: "bg-lime",
  busy: "bg-warn",
  error: "bg-danger",
  offline: "border-[2.5px] border-fg-subtle",
};

/**
 * A peko's face: its own picture (`img:<hash>`, drawn through the
 * engine), a bundled preset's picture, else the emoji or monogram an
 * older client chose, else its initials, on its accent colour.
 * `picture` (a `data:` URL) shows a picture not saved yet. Decorative —
 * the name beside it is the accessible label.
 *
 * `presence` puts the peko's dot on the face's lower right, in a notch
 * cut out of the face (so it sits on any row colour), and greys the face
 * of one that is offline. The same for a peko of this computer and one
 * on another. No dot while nobody has said (`unknown`).
 */
export default function PekoAvatar({
  peko,
  size = "md",
  picture,
  presence,
}: {
  peko: PekoIdentity;
  size?: keyof typeof SIZES;
  picture?: string | null;
  presence?: PrincipalStatusValue;
}) {
  const dot = presence && presence !== "unknown" ? presence : null;
  const hash = pictureHash(peko.avatar);
  const preset = avatarPreset(peko.avatar);
  const emoji = !hash && !preset && peko.avatar && !/^[\p{L}\p{N}]{1,3}$/u.test(peko.avatar);
  // The smallest face has room for one letter.
  const tiny = size === "xs" || size === "ic";
  const letters = tiny ? [...peko.initials][0] : peko.initials;
  const initials = <span>{letters}</span>;
  const face = (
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
        dot ? "face-notch" : "",
        dot === "offline" ? "opacity-60 grayscale" : "",
      ].join(" ")}
    >
      {picture ? (
        <Picture src={picture} />
      ) : hash ? (
        <UploadedPicture avatar={peko.avatar} source={peko.source} fallback={initials} />
      ) : preset ? (
        <Picture src={preset.src} />
      ) : (
        <span className={emoji ? "text-[1.35em] leading-none" : ""}>
          {peko.avatar ? (emoji || !tiny ? peko.avatar : [...peko.avatar][0]) : letters}
        </span>
      )}
    </span>
  );
  if (!dot) return face;
  const label = statusBadge(dot).label;
  return (
    <span
      className="relative inline-flex shrink-0"
      style={{ "--dot": `${DOT[size]}px` } as React.CSSProperties}
      title={label}
    >
      {face}
      <span className={`presence-dot ${DOT_TONE[dot]}`} data-testid="presence-dot" data-presence={dot}>
        <span className="sr-only">{label}</span>
      </span>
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
