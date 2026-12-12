import { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";

import { configuredHubUrl, pekohubLogout, remotePrincipalRemove } from "../lib/api";
import { useLocalUserAccount } from "./usePrincipals";
import { useRemotePrincipals } from "./useRemotePrincipals";
import { usePekohubBundle } from "./useRuntimes";
import { useSettings } from "./useSettings";
import { useHubAccount } from "./useYourProfile";

/**
 * Runtime ADR-151 D9: a sign-in the app kept from before, for an account
 * this folder is not (another account's folder, or a local one), is
 * dropped, and the pekos it saved as yours leave the list with it. The
 * engine keeps a folder's sign-in only once it is that account's, so
 * this meets only sign-ins left by older versions.
 */
export function useDropForeignSignIn() {
  const qc = useQueryClient();
  const { data: settings } = useSettings();
  const hub = configuredHubUrl(settings);
  const { data: bundle } = usePekohubBundle();
  const account = useHubAccount(hub, !!bundle);
  const linked = useLocalUserAccount();
  const { data: saved } = useRemotePrincipals();
  const dropping = useRef(false);

  const foreign =
    !!bundle &&
    !!account.data?.id &&
    !account.isFetching &&
    !linked.isFetching &&
    linked.isSuccess &&
    (linked.data === null || linked.data.id !== account.data.id);

  useEffect(() => {
    if (!foreign || dropping.current || !account.data) return;
    dropping.current = true;
    const handle = account.data.handle;
    void (async () => {
      try {
        for (const r of saved ?? []) {
          if (r.fromAccount && r.owner === handle) {
            await remotePrincipalRemove({
              hubUrl: r.hubUrl,
              owner: r.owner,
              principalName: r.principalName,
            }).catch(() => undefined);
          }
        }
        await pekohubLogout().catch(() => undefined);
      } finally {
        dropping.current = false;
        void qc.invalidateQueries({ queryKey: ["pekohub-bundle"] });
        void qc.invalidateQueries({ queryKey: ["remote-principals"] });
        void qc.invalidateQueries({ queryKey: ["hub-account"] });
      }
    })();
  }, [foreign, account.data, saved, qc]);
}
