import { useMemo } from "react";

import { usePrincipals, type PrincipalSummary } from "./usePrincipals";
import { usePekoChoices } from "../lib/pekoBeside";
import { byRecency, useLastActivity, useSitInMark } from "../lib/unread";

/**
 * Your peko (runtime ADR-155 §2b): the one of this computer's pekos you
 * chose in Settings, else the one you talked with last, else the first.
 * `null` with no peko on this computer.
 */
export function useYourPeko(): { yours: PrincipalSummary | null; pekos: PrincipalSummary[]; chosen: string | null } {
  const { data } = usePrincipals();
  const choices = usePekoChoices();
  const lastActivity = useLastActivity();
  return useMemo(() => {
    const pekos = data ?? [];
    const picked = choices.yours ? pekos.find((p) => p.name === choices.yours) : undefined;
    return {
      yours: picked ?? byRecency(pekos, (p) => p.name, lastActivity)[0] ?? null,
      pekos,
      chosen: picked ? picked.name : null,
    };
  }, [data, choices.yours, lastActivity]);
}

/**
 * The peko beside one chat: the one you put there, else the one reading
 * its new messages (sitting in), else your peko. With the pekos to
 * choose another from.
 */
export function usePekoBeside(channelId: string | undefined | null): {
  peko: PrincipalSummary | null;
  pekos: PrincipalSummary[];
} {
  const { yours, pekos } = useYourPeko();
  const choices = usePekoChoices();
  const sitIn = useSitInMark(channelId);
  return useMemo(() => {
    const put = channelId ? choices.chats[channelId] : undefined;
    const here =
      (put && pekos.find((p) => p.name === put)) ||
      (sitIn && pekos.find((p) => p.localId === sitIn.localId || p.name === sitIn.name)) ||
      yours;
    return { peko: here ?? null, pekos };
  }, [channelId, choices.chats, pekos, sitIn, yours]);
}
