import type { PostNotice } from "../../types";
import { currentLocale } from "../../i18n";
import { noticeText } from "../../lib/notice";

/**
 * A post the runtime wrote in a peko's place, shown as a line from Peko
 * itself: no face, no name, nothing to reply or react to.
 */
export default function NoticeLine({
  notice,
  text,
  at,
}: {
  notice: PostNotice;
  /** The post's own text, shown when the app has no words for the code. */
  text: string;
  /** RFC 3339. */
  at?: string;
}) {
  const time = at ? new Date(at) : null;
  return (
    <div
      className="flex flex-wrap items-baseline justify-center gap-x-2 px-6 py-1 text-center text-xs text-fg-subtle"
      data-testid="notice-line"
      data-notice={notice.code}
    >
      <span className="min-w-0 break-words text-fg-muted">{noticeText(notice, text)}</span>
      {time && !Number.isNaN(time.getTime()) && (
        <span className="shrink-0">· {time.toLocaleString(currentLocale())}</span>
      )}
    </div>
  );
}
