import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useTranslation } from "react-i18next";
import { Loader2, UserPlus, Users } from "lucide-react";

import { peopleList, personAdd, personSwitch } from "../lib/api";

/**
 * The people with a Peko folder on this computer, in the profile menu
 * (runtime ADR-151 D6): switch to another's folder, or add a person.
 * Switching starts the engine in that folder; the pekos of the folder
 * left pause (D7).
 */
export default function PeopleOnThisComputer({
  onSwitched,
  onAdded,
}: {
  /** The app now shows another person's folder. */
  onSwitched: () => void;
  /** A new person's folder is open, empty: sign them in. */
  onAdded: () => void;
}) {
  const { t } = useTranslation();
  const qc = useQueryClient();
  const { data: people } = useQuery({ queryKey: ["people-list"], queryFn: peopleList });
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const others = (people ?? []).filter((p) => !p.open);

  async function go(key: string, step: () => Promise<unknown>, done: () => void) {
    setBusy(key);
    setError(null);
    try {
      await step();
      // Everything read so far was the other folder's.
      await qc.resetQueries();
      done();
    } catch (err) {
      setError(t("hub.menu.switchFailed", { error: err instanceof Error ? err.message : String(err) }));
    } finally {
      setBusy(null);
    }
  }

  return (
    <>
      {others.length > 0 && (
        <div className="px-2.5 pb-1 pt-1 text-xs font-medium text-fg-muted">
          {t("hub.menu.people")}
        </div>
      )}
      {others.map((p) => (
        <button
          key={p.home}
          role="menuitem"
          data-testid="person-switch"
          disabled={busy !== null}
          onClick={() => void go(p.home, () => personSwitch(p.home), onSwitched)}
          className="menu-item"
          title={p.home}
        >
          {busy === p.home ? (
            <Loader2 className="h-4 w-4 animate-spin" />
          ) : (
            <Users className="h-4 w-4" />
          )}
          <span className="min-w-0 flex-1 truncate">
            {p.name ?? (p.handle ? `@${p.handle}` : t("hub.menu.personUnnamed"))}
            <span className="ml-1.5 text-xs text-fg-muted">
              {p.handle
                ? p.signedOut
                  ? `@${p.handle} · ${t("hub.menu.personSignedOut")}`
                  : `@${p.handle}`
                : t("hub.menu.personLocal")}
            </span>
          </span>
        </button>
      ))}
      <button
        role="menuitem"
        data-testid="person-add"
        disabled={busy !== null}
        onClick={() => void go("add", () => personAdd("person"), onAdded)}
        className="menu-item"
      >
        {busy === "add" ? <Loader2 className="h-4 w-4 animate-spin" /> : <UserPlus className="h-4 w-4" />}
        {t("hub.menu.addPerson")}
      </button>
      {error && (
        <p className="mx-2.5 mb-1 text-xs text-danger" role="alert">
          {error}
        </p>
      )}
      <div className="my-1 h-px bg-line" />
    </>
  );
}
