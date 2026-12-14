import { useState } from "react";
import { useTranslation } from "react-i18next";

import { PersonFace, PersonProfileModal, accountOf, usePersonFace } from "./PersonFace";

/**
 * The header of a chat with a person: their face and name, and their
 * handle under it. It reads as a peko's chat header does, and like it
 * opens the profile card.
 */
export default function PersonChatHeader({
  address,
  name,
  search,
}: {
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
    <div className="flex h-16 shrink-0 select-none items-center justify-between border-b border-line bg-surface px-5">
      <button
        type="button"
        onClick={() => setOpen(true)}
        title={t("hub.profile.of", { name })}
        data-testid="person-chat-header"
        className="-mx-1.5 flex min-w-0 items-center gap-3 rounded-lg px-1.5 py-1 text-left transition-colors hover:bg-surface-sunken"
      >
        <PersonFace address={address} name={name} size="md" />
        <div className="min-w-0">
          <h3 className="h-section truncate leading-tight">{name}</h3>
          <p className="mt-0.5 truncate text-xs leading-tight text-fg-muted">
            {face?.handle ? `@${face.handle}` : t("channel.header.dm")}
          </p>
        </div>
      </button>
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
