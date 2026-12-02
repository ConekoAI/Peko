/**
 * The longest bio, in characters: a peko's (`identity.description`,
 * runtime `DESCRIPTION_MAX_CHARS`) and a person's on PekoHub alike.
 */
export const BIO_MAX = 300;

/** `text` cut to `BIO_MAX` characters (not UTF-16 units). */
export function clampBio(text: string): string {
  const chars = [...text];
  return chars.length > BIO_MAX ? chars.slice(0, BIO_MAX).join("") : text;
}

/**
 * A bio box: a few lines, at most `BIO_MAX` characters, with what is
 * used shown once it gets close.
 */
export default function BioField({
  id,
  value,
  onChange,
  placeholder,
}: {
  id?: string;
  value: string;
  onChange: (value: string) => void;
  placeholder?: string;
}) {
  const used = [...value].length;
  return (
    <div className="relative">
      <textarea
        id={id}
        value={value}
        onChange={(e) => onChange(clampBio(e.target.value))}
        placeholder={placeholder}
        rows={3}
        className="input"
      />
      {used > BIO_MAX - 60 && (
        <span
          className={`pointer-events-none absolute bottom-1.5 right-2.5 text-[10px] tabular-nums ${
            used >= BIO_MAX ? "text-warn" : "text-fg-subtle"
          }`}
          data-testid="bio-count"
        >
          {used}/{BIO_MAX}
        </span>
      )}
    </div>
  );
}
