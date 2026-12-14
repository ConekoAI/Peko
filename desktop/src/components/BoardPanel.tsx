import { useState } from "react";
import { useTranslation } from "react-i18next";
import { currentLocale } from "../i18n";
import { ChevronDown, ChevronRight, ClipboardList, Loader2, Plus } from "lucide-react";
import { useChangeBoard, useChannelBoard, useChannelInfo } from "../hooks/useChannels";
import { useChannelDirectory } from "../hooks/useChannelDirectory";
import type { BoardItem, BoardOp } from "../types";

/**
 * A group's board (runtime ADR-101): who is doing what. Members and
 * their pekos add items, claim them, mark them blocked or done. The
 * runtime decides who may change what and says why when it refuses.
 *
 * Collapsed to a one-line summary by default so the conversation stays
 * in front; a check-in that came due shows in the summary.
 */
export default function BoardPanel({ channelId }: { channelId: string }) {
  const { t } = useTranslation();
  const { data: info } = useChannelInfo(channelId);
  const isGroup = info?.kind === "group";
  const { data: items } = useChannelBoard(channelId, isGroup);
  const change = useChangeBoard(channelId);
  const directory = useChannelDirectory(channelId);
  const [open, setOpen] = useState(false);
  const [title, setTitle] = useState("");
  const [blocking, setBlocking] = useState<string | null>(null);
  const [note, setNote] = useState("");
  const now = Date.now();

  const all = items ?? [];
  const active = all.filter((i) => i.state !== "done");
  const due = active.filter((i) => i.claimant && i.check_at && Date.parse(i.check_at) <= now);
  const blocked = active.filter((i) => i.state === "blocked");

  function run(op: BoardOp, after?: () => void) {
    change.mutate(op, { onSuccess: () => after?.() });
  }

  const summary =
    all.length === 0
      ? t("board.empty")
      : [
          t("board.open", { count: active.length }),
          blocked.length > 0 ? t("board.blocked", { count: blocked.length }) : null,
          due.length > 0 ? t("board.pastCheckIn", { count: due.length }) : null,
        ]
          .filter(Boolean)
          .join(" · ");

  if (!isGroup) return null;
  return (
    <section
      className="flex max-h-[42vh] shrink-0 flex-col border-b border-line bg-surface-raised text-xs"
      data-testid="board-panel"
    >
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        className="flex w-full shrink-0 items-center gap-2 bg-surface-raised px-5 py-3 text-left text-fg-muted transition-colors hover:bg-surface-sunken"
        aria-expanded={open}
      >
        {open ? <ChevronDown className="h-3.5 w-3.5" /> : <ChevronRight className="h-3.5 w-3.5" />}
        <ClipboardList className="h-3.5 w-3.5 text-brand-text" />
        <span className="font-semibold text-fg">{t("board.title")}</span>
        <span className="min-w-0 truncate" data-testid="board-summary">
          {summary}
        </span>
        {all.length > 0 && (
          <span className="ml-auto flex shrink-0 items-center gap-2 text-2xs tabular-nums text-fg-muted">
            <span className="h-1 w-16 overflow-hidden rounded-full bg-surface-sunken">
              <span
                className="block h-full rounded-full bg-brand"
                style={{ width: ((all.length - active.length) / all.length) * 100 + "%" }}
              />
            </span>
            {all.length - active.length}/{all.length}
          </span>
        )}
      </button>
      {open && (
        <div className="flex min-h-0 flex-col gap-2 px-5 pb-3">
          <div className="grid min-h-0 grid-cols-[repeat(auto-fit,minmax(min(100%,18rem),1fr))] gap-2 overflow-y-auto overscroll-contain py-1 empty:hidden">
            {all.map((item) => {
              const holder = item.claimant ? directory.resolve(item.claimant) : null;
              const mine = !!holder?.isYou;
              const addedByMe = directory.resolve(item.added_by).isYou;
              const pastCheckIn =
                !!item.check_at && item.state !== "done" && Date.parse(item.check_at) <= now;
              return (
                <div key={item.id} className="card flex min-w-0 flex-col p-3" data-testid="board-item">
                  <div className="flex items-center gap-2">
                    <StateChip state={item.state} />
                    <span className="ml-auto min-w-0 truncate text-fg-muted">
                      {holder
                        ? holder.label
                        : item.for
                          ? t("board.for", { name: directory.resolve(item.for).label })
                          : t("board.unclaimed")}
                    </span>
                  </div>
                  <h3 className="mt-2 break-words text-sm font-semibold text-fg">{item.title}</h3>
                  {(item.note || (item.check_at && item.state !== "done")) && (
                    <div className="mt-1 break-words text-fg-muted">
                      {item.note}
                      {item.check_at && item.state !== "done" && (
                        <span className={pastCheckIn ? "ml-1 text-warn" : "ml-1"}>
                          {t(pastCheckIn ? "board.checkInPast" : "board.checkIn", {
                            date: new Date(item.check_at).toLocaleString(currentLocale(), {
                              dateStyle: "medium",
                              timeStyle: "short",
                            }),
                          })}
                        </span>
                      )}
                    </div>
                  )}
                  {blocking === item.id ? (
                    <form
                      className="mt-auto flex flex-wrap gap-1.5 pt-3"
                      onSubmit={(e) => {
                        e.preventDefault();
                        run(
                          { op: "update", item: item.id, state: "blocked", note: note.trim() || undefined },
                          () => {
                            setBlocking(null);
                            setNote("");
                          },
                        );
                      }}
                    >
                      <input
                        autoFocus
                        value={note}
                        onChange={(e) => setNote(e.target.value)}
                        placeholder={t("board.blockPlaceholder")}
                        maxLength={500}
                        className="input input-sm min-w-0 flex-1"
                      />
                      <button type="submit" className="btn-secondary btn-xs">
                        {t("board.block")}
                      </button>
                      <button type="button" onClick={() => setBlocking(null)} className="btn-ghost btn-xs">
                        {t("common.cancel")}
                      </button>
                    </form>
                  ) : (
                    <div className="mt-auto flex flex-wrap gap-1.5 pt-3 empty:hidden">
                      {!item.claimant && item.state !== "done" && (
                        <Action label={t("board.take")} onClick={() => run({ op: "claim", item: item.id })} />
                      )}
                      {mine && item.state !== "done" && (
                        <>
                          {item.state === "blocked" && (
                            <Action
                              label={t("board.unblock")}
                              onClick={() => run({ op: "update", item: item.id, state: "doing" })}
                            />
                          )}
                          {item.state !== "blocked" && (
                            <Action
                              label={t("board.blockedAction")}
                              onClick={() => {
                                setNote("");
                                setBlocking(item.id);
                              }}
                            />
                          )}
                          <Action
                            label={t("board.done")}
                            onClick={() => run({ op: "update", item: item.id, state: "done" })}
                          />
                          <Action
                            label={t("board.letGo")}
                            onClick={() => run({ op: "release", item: item.id })}
                          />
                        </>
                      )}
                      {!mine && addedByMe && item.state !== "done" && (
                        <Action
                          label={t("board.markDone")}
                          onClick={() => run({ op: "update", item: item.id, state: "done" })}
                        />
                      )}
                      {addedByMe && (
                        <Action
                          label={t("common.remove")}
                          onClick={() => run({ op: "drop", item: item.id })}
                        />
                      )}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
          <form
            className="flex shrink-0 gap-1.5"
            onSubmit={(e) => {
              e.preventDefault();
              const text = title.trim();
              if (!text) return;
              run({ op: "add", title: text }, () => setTitle(""));
            }}
          >
            <input
              value={title}
              onChange={(e) => setTitle(e.target.value)}
              placeholder={t("board.addPlaceholder")}
              maxLength={120}
              className="input input-sm min-w-0 flex-1"
              aria-label={t("board.newItem")}
            />
            <button type="submit" disabled={!title.trim() || change.isPending} className="btn-primary btn-sm">
              {change.isPending ? <Loader2 className="h-3 w-3 animate-spin" /> : <Plus className="h-3 w-3" />}
              {t("common.add")}
            </button>
          </form>
          {change.error && (
            <p className="text-danger" role="alert">
              {change.error instanceof Error ? change.error.message : String(change.error)}
            </p>
          )}
        </div>
      )}
    </section>
  );
}

function Action({ label, onClick }: { label: string; onClick: () => void }) {
  return (
    <button type="button" onClick={onClick} className="btn-secondary btn-xs min-h-6 px-2 py-1">
      {label}
    </button>
  );
}

const STATE_STYLE: Record<BoardItem["state"], string> = {
  open: "bg-surface-sunken text-fg-muted",
  doing: "bg-brand-soft text-brand-text",
  blocked: "bg-warn-soft text-warn",
  done: "bg-surface-sunken text-fg-subtle line-through",
};

function StateChip({ state }: { state: BoardItem["state"] }) {
  const { t } = useTranslation();
  return <span className={`badge shrink-0 ${STATE_STYLE[state]}`}>{t(`board.state.${state}`)}</span>;
}
