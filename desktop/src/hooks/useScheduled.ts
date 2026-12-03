import { useEffect, useMemo } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";

import {
  scheduledAdd,
  scheduledCancel,
  scheduledList,
  scheduledSendNow,
  scheduledUpdate,
  type ScheduledAddArgs,
  type ScheduledMessage,
  type ScheduledTarget,
} from "../lib/api";

const KEY = ["scheduled"] as const;
/** The engine sends on time; look just after. */
const AFTER_DUE_MS = 1500;
/** A message still listed past its time: look again this often. */
const OVERDUE_MS = 5000;
/** The longest a timer can wait. */
const MAX_TIMER_MS = 2 ** 31 - 1;

function sameTarget(a: ScheduledTarget, b: ScheduledTarget): boolean {
  if (a.kind === "peko") return b.kind === "peko" && a.name === b.name;
  return b.kind === "channel" && a.channel === b.channel;
}

/**
 * The messages waiting to be sent — to one conversation, or (`"all"`)
 * to any — and the ways to add one, change one, send one now and cancel
 * one. `null` (a conversation that cannot have scheduled messages: one
 * on another computer) asks the engine nothing.
 *
 * The engine sends each message itself; the list is read again just
 * after the soonest one is due, so it leaves the list when it goes out.
 */
export function useScheduled(target: ScheduledTarget | "all" | null) {
  const qc = useQueryClient();
  const query = useQuery<ScheduledMessage[], Error>({
    queryKey: KEY,
    queryFn: scheduledList,
    enabled: !!target,
    staleTime: 10_000,
  });
  const all = query.data;
  const { refetch } = query;

  useEffect(() => {
    if (!target) return;
    const due = (all ?? []).filter((m) => !m.error).map((m) => Date.parse(m.deliver_at));
    if (due.length === 0) return;
    const until = Math.min(...due) - Date.now();
    const wait = until > 0 ? until + AFTER_DUE_MS : OVERDUE_MS;
    const timer = setTimeout(() => void refetch(), Math.min(wait, MAX_TIMER_MS));
    return () => clearTimeout(timer);
  }, [all, target, refetch]);

  const messages = useMemo(() => {
    if (!target) return [];
    return target === "all" ? (all ?? []) : (all ?? []).filter((m) => sameTarget(m.target, target));
  }, [all, target]);
  const refresh = () => qc.invalidateQueries({ queryKey: KEY });
  const add = useMutation<ScheduledMessage, Error, Omit<ScheduledAddArgs, "target">>({
    mutationFn: (args) => {
      if (!target || target === "all") return Promise.reject(new Error("no conversation"));
      return scheduledAdd({ ...args, target });
    },
    onSettled: refresh,
  });
  const update = useMutation<
    ScheduledMessage,
    Error,
    { id: string; text?: string; deliverAt?: Date }
  >({
    mutationFn: ({ id, ...change }) => scheduledUpdate(id, change),
    onSettled: refresh,
  });
  const cancel = useMutation<void, Error, string>({
    mutationFn: scheduledCancel,
    onSettled: refresh,
  });
  const sendNow = useMutation<void, Error, string>({
    mutationFn: scheduledSendNow,
    onSettled: refresh,
  });
  return { messages, add, update, cancel, sendNow };
}
