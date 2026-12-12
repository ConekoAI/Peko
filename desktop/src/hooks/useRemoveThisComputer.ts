import { useMutation, useQueryClient } from "@tanstack/react-query";

import { computerRemove, configuredHubUrl, personLogOut } from "../lib/api";
import { useSettings } from "./useSettings";

/**
 * Runtime ADR-152 D3, D8: remove this computer from your account, in one
 * action, and end signed out: the app shows the sign-in screen. With
 * messages still undelivered nothing changes and the answer says how many.
 */
export function useRemoveThisComputer() {
  const qc = useQueryClient();
  const { data: settings } = useSettings();
  return useMutation({
    mutationFn: async (discardUnsent: boolean) => {
      const result = await computerRemove(configuredHubUrl(settings), discardUnsent);
      if (result.done) {
        // PEKO_HOME names the folder outright: there is no sign-in screen.
        await personLogOut().catch(() => undefined);
      }
      return result;
    },
    onSuccess: (result) => {
      if (result.done) void qc.invalidateQueries({ queryKey: ["app-setup"] });
    },
  });
}
