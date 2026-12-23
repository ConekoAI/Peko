import type { EngineState } from "../types";
import { t } from "../i18n";

/** Short label used in the header badge and status-bar footer. */
export function engineStateLabel(state: EngineState | undefined): string {
  if (!state) return t("engine.state.connecting");
  switch (state.kind) {
    case "running":
      return t("engine.state.running");
    case "starting":
      return t("engine.state.starting");
    case "restarting":
      // The supervisor caps at attempt 1, but future-proof the copy
      // against a higher cap. "Restarting…" alone is fine when the
      // count is 1.
      return state.attempt > 1
        ? t("engine.state.restartingAttempt", { attempt: state.attempt })
        : t("engine.state.restarting");
    case "stopped":
      return t("engine.state.stopped");
    case "failed":
      return t("engine.state.failed");
  }
}

/**
 * The failure's own message, shown beside the badge. Every other state
 * has nothing a person needs to read, so callers hide the subtitle.
 */
export function engineStateSubtitle(state: EngineState | undefined): string | null {
  return state?.kind === "failed" ? state.message : null;
}
