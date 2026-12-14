/**
 * Messages one author sends in a row read as one run, as in Discord: the
 * first shows the face, name and time, and the rest only their text,
 * their time showing on hover. A run ends when someone else writes, after
 * a pause, at a new day, or at a reply (its quote names what it answers).
 */
export const RUN_GAP_MS = 7 * 60_000;

/** A message's time, from an ISO date or epoch milliseconds. */
export function messageDate(at?: string): Date | undefined {
  if (!at) return undefined;
  const date = new Date(Number(at) > 1e12 ? Number(at) : at);
  return Number.isFinite(date.getTime()) ? date : undefined;
}

export interface RunPost {
  /** Who wrote it; posts of different authors never join. */
  author: string;
  at?: string;
  /** It replies to another message: its quote starts a new run. */
  replies?: boolean;
}

/** Whether `post` continues the run `previous` belongs to. */
export function continuesRun(previous: RunPost | undefined, post: RunPost): boolean {
  if (!previous || post.replies || previous.author !== post.author) return false;
  const before = messageDate(previous.at);
  const now = messageDate(post.at);
  if (!before || !now) return false;
  if (before.toDateString() !== now.toDateString()) return false;
  const gap = now.getTime() - before.getTime();
  return gap >= 0 && gap <= RUN_GAP_MS;
}
