import { useMemo, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useNavigate } from "@tanstack/react-router";
import { MessageCircle } from "lucide-react";
import { useTranslation } from "react-i18next";
import {
  configuredHubUrl,
  dmRequestAnswer,
  dmRequests,
  hubPerson,
  personDmOpen,
  personDms,
} from "../lib/api";
import { useSettings } from "../hooks/useSettings";
import { usePekohubBundle } from "../hooks/useRuntimes";
import SignInOffer from "./SignInOffer";
import { personLabel } from "../lib/people";
import ChatLabel from "./ChatLabel";
import TypingPreview from "./TypingPreview";
import { PersonFace } from "./PersonFace";

/** Open a DM with a person: it sits with the chats (runtime ADR-095 D6). */
export function usePersonDmNavigate() {
  const navigate = useNavigate();
  return (channelId: string) =>
    navigate({
      to: "/people/$channelId",
      params: { channelId },
      search: { runtimeId: "local" },
    });
}

/** Section heading inside the chat list. */
export function ChatSectionLabel({ children }: { children: React.ReactNode }) {
  return (
    <div className="eyebrow px-2 pb-1.5 pt-3">
      {children}
    </div>
  );
}

/**
 * People asking to message you (runtime ADR-095 D6). A request names only
 * who asks; what they wrote arrives once you accept, which opens the DM.
 */
export function DmRequests() {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const open = usePersonDmNavigate();
  const { data: requests } = useQuery({
    queryKey: ["dm-requests"],
    queryFn: dmRequests,
    refetchInterval: 30_000,
  });
  const answer = useMutation({
    mutationFn: ({
      channelId,
      answer,
    }: {
      channelId: string;
      answer: "accept" | "decline" | "block";
    }) => dmRequestAnswer(channelId, answer),
    onSuccess: (opened) => {
      void qc.invalidateQueries({ queryKey: ["dm-requests"] });
      void qc.invalidateQueries({ queryKey: ["person-dms"] });
      void qc.invalidateQueries({ queryKey: ["blocked-people"] });
      if (opened) open(opened);
    },
  });
  if (!requests || requests.length === 0) return null;
  return (
    <div className="mb-2 space-y-1" data-testid="dm-requests">
      <ChatSectionLabel>{t("people.requests.title")}</ChatSectionLabel>
      {requests.map((r) => (
        <div
          key={r.channelId}
          className="card p-2.5 text-sm"
          data-testid={`dm-request-${r.channelId}`}
        >
          <div className="flex items-center gap-2">
            <MessageCircle className="h-4 w-4 shrink-0 text-fg-subtle" />
            <span className="min-w-0 flex-1 truncate font-medium text-fg">
              {r.name ?? r.account}
            </span>
          </div>
          <div className="mt-0.5 text-xs text-fg-subtle">
            {t("people.requests.body")}
          </div>
          <div className="mt-2 flex gap-2">
            <button
              type="button"
              disabled={answer.isPending}
              onClick={() => answer.mutate({ channelId: r.channelId, answer: "accept" })}
              className="btn-primary btn-sm"
            >
              {t("common.accept")}
            </button>
            <button
              type="button"
              disabled={answer.isPending}
              onClick={() => answer.mutate({ channelId: r.channelId, answer: "decline" })}
              className="btn-ghost btn-xs"
            >
              {t("common.decline")}
            </button>
            <button
              type="button"
              disabled={answer.isPending}
              onClick={() => answer.mutate({ channelId: r.channelId, answer: "block" })}
              className="btn-danger btn-xs ml-auto"
            >
              {t("common.block")}
            </button>
          </div>
        </div>
      ))}
      {answer.error && (
        <div className="px-2 text-xs text-danger">
          {String(answer.error instanceof Error ? answer.error.message : answer.error)}
        </div>
      )}
    </div>
  );
}

/** Your DMs with other people; "invited" until they accept. */
export function usePeople(search: string) {
  const { data: people } = useQuery({
    queryKey: ["person-dms"],
    queryFn: personDms,
    refetchInterval: 15_000,
  });
  return useMemo(() => {
    const rows = people ?? [];
    const q = search.trim().toLowerCase();
    if (!q) return rows;
    return rows.filter((p) => personLabel(p).toLowerCase().includes(q) || p.account.toLowerCase().includes(q));
  }, [people, search]);
}

/** One person you DM with. */
export function PersonRow({
  person,
  active,
  rowClass,
  at,
  unread = 0,
  onContextMenu,
}: {
  /** Right-click: the row's menu, as on a peko's row. */
  onContextMenu?: (e: React.MouseEvent) => void;
  person: ReturnType<typeof usePeople>[number];
  active: boolean;
  rowClass: string;
  at?: string;
  /** Posts from them you have not read. */
  unread?: number;
}) {
  const { t } = useTranslation();
  const open = usePersonDmNavigate();
  return (
    <button
      onClick={() => open(person.channelId)}
      onContextMenu={onContextMenu}
      data-testid={`person-dm-row-${person.channelId}`}
      className={rowClass}
      aria-current={active ? "page" : undefined}
    >
      <PersonFace address={person.peer} name={personLabel(person)} size="md" />
      <ChatLabel name={personLabel(person)} at={at} unread={unread}
        detail={
          <TypingPreview channel={person.channelId}>
            {person.waiting ? t("people.invited") : t("sidebar.direct")}
          </TypingPreview>
        } />
      {unread > 0 && (
        <span
          className="count-badge shrink-0"
          data-testid={`unread-${person.channelId}`}
          aria-label={t("sidebar.unread", { n: unread })}
        >
          {unread > 99 ? "99+" : unread}
        </span>
      )}
    </button>
  );
}

/**
 * Message a person by their PekoHub handle (`@maya`) or account ID
 * (runtime ADR-095 D6). They get a message request; the DM opens here at once, and what you write
 * reaches them when they accept.
 */
export function MessagePersonForm({ onClose }: { onClose: () => void }) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const open = usePersonDmNavigate();
  const [account, setAccount] = useState("");
  const [name, setName] = useState("");
  const { data: settings } = useSettings();
  const start = useMutation({
    mutationFn: async () => {
      const who = personTarget(account);
      if ("account" in who) return personDmOpen(who.account, name.trim() || undefined);
      const found = await hubPerson(configuredHubUrl(settings), who.handle);
      if (!found) throw new Error(t("people.noSuchHandle", { handle: who.handle }));
      return personDmOpen(found.id, name.trim() || found.displayName || undefined);
    },
    onSuccess: (channelId) => {
      void qc.invalidateQueries({ queryKey: ["person-dms"] });
      onClose();
      open(channelId);
    },
  });
  // People are reached through PekoHub: signed out, offer to sign in.
  const { data: bundle, isPending: bundlePending } = usePekohubBundle();
  if (!bundlePending && !bundle) {
    return (
      <div className="space-y-2 border-t border-line p-2" data-testid="person-dm-sign-in">
        <SignInOffer why={t("people.signInFirst")} onAsked={onClose} />
        <button type="button" onClick={onClose} className="btn-ghost btn-xs">
          {t("common.cancel")}
        </button>
      </div>
    );
  }
  return (
    <form
      className="space-y-2 border-t border-line p-2"
      data-testid="person-dm-form"
      onSubmit={(e) => {
        e.preventDefault();
        if (account.trim()) start.mutate();
      }}
    >
      <input
        type="text"
        value={account}
        autoFocus
        onChange={(e) => setAccount(e.target.value)}
        placeholder={t("people.accountPlaceholder")}
        className="input input-sm"
        data-testid="person-dm-account"
      />
      <input
        type="text"
        value={name}
        onChange={(e) => setName(e.target.value)}
        placeholder={t("people.namePlaceholder")}
        className="input input-sm"
        data-testid="person-dm-name"
      />
      <div className="flex gap-2">
        <button
          type="submit"
          disabled={!account.trim() || start.isPending}
          className="btn-primary btn-sm"
        >
          {start.isPending ? t("people.opening") : t("people.message")}
        </button>
        <button
          type="button"
          onClick={onClose}
          className="btn-ghost btn-xs"
        >
          {t("common.cancel")}
        </button>
      </div>
      <div className="text-xs text-fg-subtle">
        {t("people.requestHint")}
      </div>
      {start.error && (
        <div className="text-xs text-danger" data-testid="person-dm-error">
          {String(start.error instanceof Error ? start.error.message : start.error)}
        </div>
      )}
    </form>
  );
}

/**
 * Who a typed line names: a PekoHub account ID (with or without
 * `user:hub:`), or else a handle (with or without `@`).
 */
export function personTarget(typed: string): { account: string } | { handle: string } {
  const whole = typed.trim();
  const text = whole.replace(/^user:hub:/, "");
  // An address names the account outright.
  if (text !== whole) return { account: text };
  if (/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i.test(text)) return { account: text };
  return { handle: text.replace(/^@/, "") };
}
