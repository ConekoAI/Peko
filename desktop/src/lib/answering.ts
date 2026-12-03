/**
 * What a peko is doing while it answers, as far as anyone is told
 * (runtime ADR-140 D2): no tool name, thought or text.
 */
import { t as translate } from "../i18n";

export type WorkPhase = "thinking" | "working" | "writing";

export function isWorkPhase(phase: string): phase is WorkPhase {
  return phase === "thinking" || phase === "working" || phase === "writing";
}

/**
 * The word beside a peko's picture while it answers. How long it has
 * been at it shows once that is worth knowing, and not while the reply
 * is arriving (the text itself shows that).
 */
export function workStatusLine(phase: WorkPhase, seconds: number): string {
  const status = translate(`chat.status.${phase}`);
  return phase !== "writing" && seconds >= 3
    ? translate("chat.status.elapsed", { status, seconds })
    : status;
}
