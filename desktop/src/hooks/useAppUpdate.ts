import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { listen } from "@tauri-apps/api/event";
import { updateCheck, updateInstall } from "../lib/api";

const HOUR_MS = 60 * 60 * 1000;

/**
 * Whether a newer Peko Desktop exists: asked when the app starts, every
 * hour while the window is in front, and when the person comes back to
 * the window after an hour or more away. The app stays open for days and
 * the Mac sleeps in between, which stops timers, so coming back is when
 * a release made meanwhile has to show. A check that fails is an error
 * on the query and is asked again the same way; the title bar shows
 * nothing for it, and Settings says so when asked.
 */
export function useAppUpdate() {
  return useQuery({
    queryKey: ["app-update"],
    queryFn: updateCheck,
    staleTime: HOUR_MS,
    refetchInterval: HOUR_MS,
    refetchOnWindowFocus: true,
    retry: false,
  });
}

export type InstallState =
  | { phase: "idle" }
  /** `fraction` is 0–1, or null while the size isn't known. */
  | { phase: "downloading"; fraction: number | null }
  | { phase: "installing" }
  | { phase: "failed" };

/**
 * Installing the update: download with progress, then the app replaces
 * itself and restarts, so a successful install never reports back.
 */
export function useUpdateInstall() {
  const [state, setState] = useState<InstallState>({ phase: "idle" });
  const busy = state.phase === "downloading" || state.phase === "installing";

  useEffect(() => {
    if (!busy) return;
    let gone = false;
    let unlisten: (() => void) | undefined;
    void listen<{ downloaded: number; total: number | null }>("update-progress", (event) => {
      if (gone) return;
      const { downloaded, total } = event.payload;
      setState(
        total && downloaded >= total
          ? { phase: "installing" }
          : { phase: "downloading", fraction: total ? downloaded / total : null },
      );
    }).then((stop) => {
      if (gone) stop();
      else unlisten = stop;
    });
    return () => {
      gone = true;
      unlisten?.();
    };
  }, [busy]);

  async function install() {
    setState({ phase: "downloading", fraction: null });
    try {
      await updateInstall();
      // Nothing newer after all: back to rest.
      setState({ phase: "idle" });
    } catch {
      setState({ phase: "failed" });
    }
  }

  return { state, busy, install };
}
