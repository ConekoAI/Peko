import {
  useEffect,
  useState,
  useCallback,
} from "react";
import {
  useQuery,
  useMutation,
  useQueryClient,
} from "@tanstack/react-query";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import {
  engineStatus,
  engineRestart,
} from "../lib/api";
import type {
  EngineState,
  EngineVersionMismatch,
} from "../types";

// ─── Polling hooks ───────────────────────────────────────────────

/**
 * Poll `engine_status` on a tight cadence. The supervisor holds the
 * snapshot in `Arc<Mutex<Inner>>` so the command is cheap (a Mutex
 * snapshot, no IPC round-trip), which is why we can poll this fast.
 *
 * Pair with the `engine-state-changed` listener for sub-cadence
 * updates — the supervisor emits that event every time the state
 * changes (Starting → Running, Restarting → Failed, etc.), so the
 * UI doesn't have to wait for the next poll to reflect a transition.
 */
export function useEngineStatus() {
  return useQuery<EngineState>({
    queryKey: ["engine", "status"],
    queryFn: engineStatus,
    refetchInterval: 5000,
    refetchOnWindowFocus: true,
    retry: 2,
  });
}

/**
 * Manual restart. The supervisor normally auto-restarts once on
 * unexpected exit; this hook is for the diagnostics panel where a
 * developer/support agent wants to recover from `Failed`.
 */
export function useEngineRestart() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: engineRestart,
    onSuccess: () => {
      qc.invalidateQueries({ queryKey: ["engine"] });
    },
  });
}

// ─── Event subscriptions ─────────────────────────────────────────

/**
 * Subscribe to `engine-version-mismatch`. The supervisor emits this
 * when the running runtime doesn't fit the one this app needs: older
 * than `src-tauri/runtime-version`, or from a later minor line
 * (peko-runtime ADR-102). The app and the runtime are released
 * separately, so a later patch release of the runtime is fine.
 *
 * Returns the most recent mismatch payload (or null) and a
 * dismiss callback. The dashboard banner is the only consumer; it
 * clears the dismissal once the engine reports a matching version
 * (or restarts).
 */
export function useEngineVersionMismatch(): {
  mismatch: EngineVersionMismatch | null;
  lastEventAt: number | null;
  dismiss: () => void;
} {
  const [mismatch, setMismatch] = useState<EngineVersionMismatch | null>(null);
  const [lastEventAt, setLastEventAt] = useState<number | null>(null);

  const dismiss = useCallback(() => {
    setMismatch(null);
  }, []);

  useEffect(() => {
    let cancelled = false;
    let unlisten: UnlistenFn | null = null;

    listen<EngineVersionMismatch>(
      "engine-version-mismatch",
      (event) => {
        if (cancelled) return;
        setMismatch(event.payload);
        setLastEventAt(Date.now());
      },
    ).then((u) => {
      if (cancelled) {
        u();
      } else {
        unlisten = u;
      }
    });

    return () => {
      cancelled = true;
      if (unlisten) unlisten();
    };
  }, []);

  return { mismatch, lastEventAt, dismiss };
}
