import { useMemo } from "react";
import { useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";

import { channelPost, personDms, personGroups, principalSendStream, type MessageRef } from "../lib/api";
import { rethrowAsChannelError } from "../lib/channelErrors";
import { personLabel } from "../lib/people";
import { pekoIdentity, pekoTitle, type PekoIdentity } from "../lib/pekoIdentity";
import {
  conversationKey,
  handForward,
  type ForwardDestination,
  type ForwardPart,
} from "../lib/pickedMessages";
import { channelInfoQuery, hasLeftGroup, useChannels } from "./useChannels";
import { nextRequestId, usePrincipals } from "./usePrincipals";
import { useRemotePrincipals } from "./useRemotePrincipals";

/** One conversation in the forward dialog's list. */
export type ForwardRow = ForwardDestination & {
  key: string;
  /** A line under the name: what the peko does, where it runs. */
  detail: string;
  /** Whose face the row shows: a peko's, a person's, or a group's monogram. */
  face:
    | { kind: "peko"; identity: PekoIdentity }
    | { kind: "person"; address: string }
    | { kind: "group" };
};

/** The conversations of one kind, under their heading. */
export interface ForwardSection {
  id: "pekos" | "groups" | "people";
  title: string;
  rows: ForwardRow[];
}

/**
 * Every conversation picked messages can be forwarded to (issue #817),
 * as the sidebar and the group rail list them: your pekos and those of
 * others you talk with, the groups you are in, and the people you have a
 * DM with. `except` is the conversation the messages come from.
 */
export function useForwardDestinations(except: string): ForwardSection[] {
  const { t } = useTranslation();
  const { data: principals } = usePrincipals();
  const { data: remotes } = useRemotePrincipals();
  const pekoNames = useMemo(() => (principals ?? []).map((p) => p.name), [principals]);
  const { data: pekoGroups } = useChannels(pekoNames);
  // Both are empty when this computer isn't signed in to PekoHub.
  const { data: joined } = useQuery({ queryKey: ["person-groups"], queryFn: personGroups });
  const { data: people } = useQuery({ queryKey: ["person-dms"], queryFn: personDms });

  const groups = useMemo(() => {
    const rows = (pekoGroups ?? []).map((g) => ({ channelId: g.channelId, runtimeId: g.runtimeId || "local" }));
    for (const g of joined ?? []) {
      if (!rows.some((r) => r.channelId === g.channelId)) rows.push({ channelId: g.channelId, runtimeId: "local" });
    }
    return rows;
  }, [pekoGroups, joined]);
  const infos = useQueries({ queries: groups.map((g) => channelInfoQuery(g.channelId)) });
  // A group's name, once known; groups you left are not offered.
  const groupNames = groups.map((g, i) =>
    hasLeftGroup(infos[i]?.data, infos[i]?.error) ? null : (infos[i]?.data?.name ?? g.channelId),
  );
  const groupNamesKey = groupNames.join("\n");

  return useMemo(() => {
    const pekos: ForwardRow[] = [];
    for (const p of principals ?? []) {
      const to = { kind: "peko", peko: p.name, runtimeId: "local" } as const;
      pekos.push({
        ...to,
        key: conversationKey(to),
        label: pekoTitle(p),
        detail: p.description ?? "",
        face: { kind: "peko", identity: pekoIdentity(p) },
      });
    }
    for (const r of remotes ?? []) {
      const to = { kind: "peko", peko: r.principalName, runtimeId: r.runtimeId } as const;
      pekos.push({
        ...to,
        key: conversationKey(to),
        label: r.displayName || r.principalName,
        detail: r.runtimeName ? t("chat.onComputer", { computer: r.runtimeName }) : (r.description ?? ""),
        face: {
          kind: "peko",
          identity: pekoIdentity({
            name: r.principalName,
            localId: r.localId ?? undefined,
            avatar: r.avatar,
            source: { hubId: r.hubId ?? null, public: r.exposure === "public" },
          }),
        },
      });
    }
    const groupRows: ForwardRow[] = [];
    groups.forEach((g, i) => {
      const label = groupNames[i];
      if (label === null) return;
      const to = { kind: "channel", channelId: g.channelId, runtimeId: g.runtimeId } as const;
      groupRows.push({ ...to, key: conversationKey(to), label, detail: "", face: { kind: "group" } });
    });
    const peopleRows: ForwardRow[] = (people ?? []).map((p) => {
      const to = { kind: "channel", channelId: p.channelId, runtimeId: "local", person: true } as const;
      return {
        ...to,
        key: conversationKey(to),
        label: personLabel(p),
        detail: "",
        face: { kind: "person", address: p.peer },
      };
    });
    const sections: ForwardSection[] = [
      { id: "pekos", title: t("sidebar.pekos"), rows: pekos },
      { id: "groups", title: t("layout.rail.groups"), rows: groupRows },
      { id: "people", title: t("sidebar.people"), rows: peopleRows },
    ];
    // "Another chat": not the one the messages are in.
    return sections
      .map((s) => ({ ...s, rows: s.rows.filter((r) => r.key !== except) }))
      .filter((s) => s.rows.length > 0);
    // `groupNames` is rebuilt each render; `groupNamesKey` says when it changed.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [principals, remotes, groups, groupNamesKey, people, except, t]);
}

/**
 * Send forwarded messages to `to`. Rejects with the reason when a
 * message does not go out: the parts before it have been sent.
 *
 * With `open` (one destination), the chat opens: a peko's chat sends
 * them itself as it opens, so its answer streams there like any other; a
 * group or a DM with a person gets them posted as you, one post a part,
 * in order, and then opens.
 *
 * Without it (one of several destinations), nothing opens and you stay
 * where you are: a group or DM gets its posts the same way, and a peko
 * is sent each part from here. That waits only until the peko has the
 * message, not for its answer, which is in its chat when you open it.
 */
export function useForwardTo(): (
  to: ForwardDestination,
  parts: ForwardPart[],
  open: boolean,
) => Promise<void> {
  const navigate = useNavigate();
  const qc = useQueryClient();
  return async (to, parts, open) => {
    if (to.kind === "peko") {
      if (!open) {
        for (const part of parts) await sendToPeko(to.peko, to.runtimeId, part);
        return;
      }
      handForward({ peko: to.peko, runtimeId: to.runtimeId, parts });
      navigate({
        to: "/chat/$pekoName",
        params: { pekoName: to.peko },
        search: { runtimeId: to.runtimeId },
      });
      return;
    }
    try {
      for (const part of parts) {
        await channelPost(
          to.channelId,
          null,
          part.text,
          null,
          to.runtimeId,
          part.attachments.length > 0 ? part.attachments : undefined,
        ).catch(rethrowAsChannelError);
      }
    } finally {
      void qc.invalidateQueries({ queryKey: ["channel-events", to.runtimeId, to.channelId] });
    }
    if (!open) return;
    // A person's chat sits with the chats; a group has its own place.
    navigate({
      to: to.person ? "/people/$channelId" : "/channels/$channelId",
      params: { channelId: to.channelId },
      search: { runtimeId: to.runtimeId },
    });
  };
}

/**
 * Send one message to a peko whose chat is not open. Settles when the
 * peko has it (the first thing its turn reports) or when the send ends,
 * whichever is first; rejects if the send fails before either.
 *
 * `about` names a message in another conversation of yours that this one
 * is about (runtime ADR-155 D3). The engine refuses a message it does
 * not hold before anything is posted, so that rejects here.
 */
export async function sendToPeko(
  peko: string,
  runtimeId: string,
  part: ForwardPart,
  about?: MessageRef,
): Promise<void> {
  let taken: () => void = () => {};
  const first = new Promise<void>((resolve) => {
    taken = resolve;
  });
  const done = principalSendStream(
    peko,
    part.text,
    nextRequestId(),
    () => taken(),
    runtimeId,
    undefined,
    part.attachments,
    undefined,
    undefined,
    about,
  );
  await Promise.race([first, done]);
  // A turn that fails later says so in the peko's own chat.
  done.catch(() => {});
}
