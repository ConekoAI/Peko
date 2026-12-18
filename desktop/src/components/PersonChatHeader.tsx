import { useState } from "react";
import { useTranslation } from "react-i18next";

import { PersonFace, PersonProfileModal, accountOf, usePersonFace } from "./PersonFace";
import type { SitInMark } from "../lib/api";
import SitInLine from "./chat/SitInLine";

/**
 * The header of a chat with a person: their face and name, and their
 * handle under it. It reads as a peko's chat header does, and like it
 * opens the profile card. When one of your pekos sits in on the chat
 * (runtime ADR-155), the line under the name says so, and choosing that
 * opens its dialog.
 */
export default function PersonChatHeader({
  address,
  name,
  search,
  sitIn,
  onSitIn,
}: {
  /** The peko of yours sitting in here, if one does. */
  sitIn?: SitInMark | null;
  /** Open the dialog that changes or stops it. */
  onSitIn?: () => void;
  /** Their address (`user:hub:<account>`). */
  address: string;
  name: string;
  /** The field that searches this chat's messages. */
  search?: React.ReactNode;
}) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const face = usePersonFace(accountOf(address));
  return (
    <div className="flex h-16 shrink-0 select-none items-center justify-between gap-3 border-b border-line bg-surface px-5">
      {/* The card's button lies under the whole identity; what is drawn
          on it lets clicks through, but for who sits in. */}
      <div
        className="relative -mx-1.5 flex min-w-0 items-center gap-3 rounded-lg px-1.5 py-1 text-left"
        data-testid="person-chat-header"
      >
        <button
          type="button"
          onClick={() => setOpen(true)}
          aria-label={t("hub.profile.of", { name })}
          title={t("hub.profile.of", { name })}
          data-testid="person-chat-header-card"
          className="absolute inset-0 rounded-lg transition-colors hover:bg-surface-sunken"
        />
        <span className="pointer-events-none relative inline-flex shrink-0">
          <PersonFace address={address} name={name} size="md" />
        </span>
        <div className="pointer-events-none relative min-w-0">
          <h3 className="h-section truncate leading-tight">{name}</h3>
          <div className="mt-0.5 flex min-w-0 items-center gap-1.5 text-xs leading-tight text-fg-muted">
            <p className={sitIn ? "shrink-0" : "truncate"}>{face?.handle ? `@${face.handle}` : t("channel.header.dm")}</p>
            {sitIn && <SitInLine mark={sitIn} onOpen={onSitIn} />}
          </div>
        </div>
      </div>
      {search}
      {open && (
        <PersonProfileModal
          address={address}
          name={name}
          handle={face?.handle}
          inChat
          onClose={() => setOpen(false)}
        />
      )}
    </div>
  );
}
