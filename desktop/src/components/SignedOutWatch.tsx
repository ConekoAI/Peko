import { useEffect, useRef } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { useLocalUserAccount } from "../hooks/usePrincipals";
import { personLogOut } from "../lib/api";

/**
 * Runtime ADR-151 §9: a person is signed in, with this computer on their
 * devices, or logged out; nothing in between. When the engine signs the
 * open place's person out (on the command line, or because this computer
 * is not on their devices or PekoHub forgot it), the app logs them out:
 * the sign-in screen shows, and says why. Renders nothing.
 */
export default function SignedOutWatch() {
  const { data } = useLocalUserAccount();
  const qc = useQueryClient();
  const done = useRef(false);
  const signedOut = !!data?.signedOut;
  useEffect(() => {
    if (!signedOut || done.current) return;
    done.current = true;
    void personLogOut()
      .catch(() => undefined)
      .then(() => qc.invalidateQueries({ queryKey: ["app-setup"] }));
  }, [signedOut, qc]);
  return null;
}
