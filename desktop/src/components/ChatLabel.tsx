import { currentLocale } from "../i18n";

export default function ChatLabel({
  name,
  detail,
  at,
  unread,
  dim,
}: {
  name: string;
  detail: React.ReactNode;
  at?: string;
  unread: number;
  /** Away (a peko whose computer is offline): its name is greyed. */
  dim?: boolean;
}) {
  const date = at && new Date(Number(at) > 1e12 ? Number(at) : at);
  return (
    <span className="min-w-0 flex-1">
      <span className="flex items-baseline gap-1.5">
        <span className={`truncate ${dim ? "text-fg-subtle" : "text-fg"} ${unread ? "font-semibold" : "font-medium"}`}>{name}</span>
        {date && Number.isFinite(date.getTime()) && (
          <time dateTime={at} className="ml-auto shrink-0 text-2xs tabular-nums text-fg-muted">
            {date.toDateString() === new Date().toDateString()
              ? date.toLocaleTimeString(currentLocale(), { hour: "numeric", minute: "2-digit" })
              : date.toLocaleDateString(currentLocale(), { month: "short", day: "numeric" })}
          </time>
        )}
      </span>
      <span className="mt-0.5 block truncate text-xs text-fg-muted">{detail}</span>
    </span>
  );
}
