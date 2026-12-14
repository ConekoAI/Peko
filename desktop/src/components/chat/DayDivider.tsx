import { useTranslation } from "react-i18next";
import { currentLocale } from "../../i18n";

function localDay(value?: string) {
  if (!value) return;
  const date = new Date(Number(value) > 1e12 ? Number(value) : value);
  if (Number.isFinite(date.getTime())) return date;
}

export function DayDivider({ at, previous }: { at?: string; previous?: string }) {
  const date = localDay(at);
  if (!date || date.toDateString() === localDay(previous)?.toDateString()) return null;
  return (
    <div className="flex items-center gap-4 px-3 py-3 text-2xs font-medium text-fg-muted">
      <span className="h-px flex-1 bg-line" />
      <time dateTime={date.toISOString()}>
        {date.toLocaleDateString(currentLocale(), { dateStyle: "full" })}
      </time>
      <span className="h-px flex-1 bg-line" />
    </div>
  );
}

export function ThreadSkeleton() {
  const { t } = useTranslation();
  return (
    <div role="status" className="w-full space-y-6 px-6">
      <span className="sr-only">{t("common.loading")}</span>
      {[0, 1, 2].map((i) => (
        <div key={i} className="flex gap-3">
          <div className="skeleton size-8 rounded-full" />
          <div className={`skeleton h-16 rounded-xl ${i === 1 ? "w-1/3" : "w-1/2"}`} />
        </div>
      ))}
    </div>
  );
}
