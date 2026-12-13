import { useQuery, useQueryClient } from "@tanstack/react-query";

import SetupWizard from "./SetupWizard";
import SignInScreen from "./SignInScreen";
import { appSetupStatus } from "../../lib/api";
import { markWhatsNewRead } from "../WhatsNew";

const KEY = ["app-setup"];

/**
 * Shows the first-run setup instead of the app while this computer has no
 * Peko folder, and the sign-in screen while nobody is logged in (runtime
 * ADR-151 §7; src-tauri/src/home.rs holds the engine until then). Once
 * either is done every query starts over, now against the engine it started.
 */
export default function SetupGate({ children }: { children: React.ReactNode }) {
  const qc = useQueryClient();
  const { data: status, isPending } = useQuery({
    queryKey: KEY,
    queryFn: appSetupStatus,
    staleTime: Infinity,
    retry: false,
  });

  // Asked once at start; a blank window for that moment, not a flash of
  // the app that then turns into setup.
  if (isPending) return <div className="h-screen w-screen bg-surface-rail" />;
  if (status?.needed && status.reason === "signIn") {
    // Runtime ADR-151 §7 A3: nobody is logged in.
    return (
      <SignInScreen
        because={status.because ?? null}
        onDone={() => {
          qc.setQueryData(KEY, { ...status, needed: false, reason: null });
          // The engine runs in the place just opened: read it all anew.
          void qc.resetQueries({ predicate: (q) => q.queryKey[0] !== KEY[0] });
        }}
      />
    );
  }
  if (status?.needed) {
    return (
      <SetupWizard
        status={status}
        onDone={() => {
          // A new install has nothing new to tell yet.
          markWhatsNewRead();
          qc.setQueryData(KEY, { ...status, needed: false, reason: null });
          void qc.invalidateQueries({ predicate: (q) => q.queryKey[0] !== KEY[0] });
        }}
      />
    );
  }
  return <>{children}</>;
}
