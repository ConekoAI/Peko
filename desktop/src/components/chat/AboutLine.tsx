import { useQuery } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";

import { useChannelInfo } from "../../hooks/useChannels";
import { personDms } from "../../lib/api";
import { personLabel } from "../../lib/people";

/** What a chat of yours is called: the person, or the group; `null` until known. */
export function useChatName(channelId: string | undefined): string | null {
  const { data: people } = useQuery({ queryKey: ["person-dms"], queryFn: personDms, staleTime: 15_000 });
  const person = (people ?? []).find((p) => p.channelId === channelId);
  // A chat with a person has no name of its own to ask for.
  const { data: info } = useChannelInfo(person ? undefined : channelId);
  if (person) return personLabel(person);
  return info?.kind === "group" ? info.name || null : null;
}

/**
 * Over a message in a peko's chat that is about another chat of yours
 * (runtime ADR-155 D3): which chat. One small line; a chat this computer
 * cannot name reads as "another chat".
 */
export default function AboutLine({ channelId }: { channelId: string }) {
  const { t } = useTranslation();
  const name = useChatName(channelId);
  return (
    <p className="truncate text-2xs text-fg-subtle" data-testid="message-about">
      {name ? t("chat.panel.about", { chat: name }) : t("chat.panel.aboutOther")}
    </p>
  );
}
