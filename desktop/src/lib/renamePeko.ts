/**
 * What the app keeps under a local peko's name follows it to its new name
 * (runtime ADR-142 D6): the chat's unsent draft and the model picked for
 * its messages. Read marks and conversations are the engine's and are
 * kept by id.
 */
import { loadDraft, saveDraft } from "../hooks/useDraft";
import { saveModelChoice, savedModelChoice } from "./modelChoice";

export function carryRenamedPeko(oldName: string, newName: string, runtimeId = "local"): void {
  const draft = loadDraft(`chat:${runtimeId}:${oldName}`);
  if (draft) {
    saveDraft(`chat:${runtimeId}:${newName}`, draft);
    saveDraft(`chat:${runtimeId}:${oldName}`, "");
  }
  const model = savedModelChoice(oldName, runtimeId);
  if (model) {
    saveModelChoice(newName, runtimeId, model);
    saveModelChoice(oldName, runtimeId, null);
  }
}

/** A peko name the engine takes: letters, digits, `-` and `_`, 1–64. */
export function validPekoName(name: string): boolean {
  return /^[A-Za-z0-9_-]{1,64}$/.test(name);
}
