import { useEffect, useRef, useState, type ReactNode } from "react";
import { createPortal } from "react-dom";
import { Compass, CornerDownLeft, Hash, Plus, Search, Users, X } from "lucide-react";
import { useNavigate } from "@tanstack/react-router";
import { useTranslation } from "react-i18next";
import { useChatDirectory } from "./PrincipalSidebar";
import { useGroupDirectory } from "./rail/GroupRail";
import { usePeople, usePersonDmNavigate } from "./PeopleSection";
import { useSettingsGroups } from "../pages/Settings";
import { openSettings } from "../lib/settingsModal";
import { byRecency, unreadKey, useLastActivity } from "../lib/unread";
import { pekoIdentity, pekoTitle } from "../lib/pekoIdentity";
import { personLabel } from "../lib/people";
import PekoAvatar from "./peko/PekoAvatar";
import { PersonFace } from "./PersonFace";
import { IS_MAC } from "./TitleBar";

type Actions = { onCreate: () => void; onGroup: () => void };
type Choice = { key: string; label: string; detail: string; icon: ReactNode; run: () => void };

export default function QuickSwitch(actions: Actions) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  useEffect(() => {
    function shortcut(e: KeyboardEvent) {
      if (!(e.metaKey || e.ctrlKey) || e.key.toLowerCase() !== "k" || e.isComposing || e.defaultPrevented)
        return;
      if (document.querySelector(".modal-backdrop, [aria-modal=true], dialog[open]")) return;
      e.preventDefault();
      setOpen(true);
    }
    document.addEventListener("keydown", shortcut);
    return () => document.removeEventListener("keydown", shortcut);
  }, []);

  return (
    <>
      <button
        type="button"
        onClick={() => setOpen(true)}
        aria-haspopup="dialog"
        className="flex h-7 w-full items-center gap-2 rounded-lg border border-line-strong bg-surface-raised px-2.5 text-xs text-fg-muted transition-colors hover:bg-surface-sunken hover:text-fg"
      >
        <Search className="size-3.5 shrink-0" />
        <span className="truncate">{t("sidebar.jump")}</span>
        <kbd className="ml-auto shrink-0 font-mono text-2xs">{IS_MAC ? "⌘ K" : t("sidebar.shortcut")}</kbd>
      </button>
      {open && createPortal(<Picker {...actions} close={() => setOpen(false)} />, document.body)}
    </>
  );
}

function Picker({ close, onCreate, onGroup }: Actions & { close: () => void }) {
  const { t } = useTranslation();
  const dialog = useRef<HTMLDialogElement>(null);
  const [query, setQuery] = useState("");
  const [cursor, setCursor] = useState(0);
  const navigate = useNavigate();
  const { filtered, filteredRemote } = useChatDirectory(query);
  const people = usePeople(query);
  const person = usePersonDmNavigate();
  const groups = useGroupDirectory();
  const pages = useSettingsGroups();
  const last = useLastActivity();
  const matches = (label: string) => label.toLowerCase().includes(query.trim().toLowerCase());
  const chat = (pekoName: string, runtimeId: string) =>
    navigate({ to: "/chat/$pekoName", params: { pekoName }, search: { runtimeId } });

  const chats: Choice[] = [
    ...filtered.map((p) => ({
      key: p.name,
      label: pekoTitle(p),
      detail: t("chat.yourPeko"),
      icon: <PekoAvatar size="sm" peko={pekoIdentity(p)} />,
      run: () => chat(p.name, "local"),
    })),
    ...filteredRemote.map((p) => ({
      key: unreadKey(p.principalName, p.runtimeId),
      label: p.displayName?.trim() || p.principalName,
      detail: p.fromAccount ? t("chat.yourPeko") : `@${p.owner}`,
      icon: (
        <PekoAvatar
          size="sm"
          peko={pekoIdentity({
            name: p.principalName,
            avatar: p.avatar,
            localId: p.localId ?? undefined,
            source: { hubId: p.hubId, public: p.exposure === "public" },
          })}
        />
      ),
      run: () => chat(p.principalName, p.runtimeId),
    })),
    ...people.map((p) => ({
      key: p.channelId,
      label: personLabel(p),
      detail: t("sidebar.direct"),
      icon: <PersonFace size="sm" address={p.peer} name={personLabel(p)} />,
      run: () => person(p.channelId),
    })),
  ];
  const choices: Choice[] = [
    ...byRecency(chats, (c) => c.key, last),
    ...groups.visible.flatMap((g) =>
      g.name && matches(g.name)
        ? [
            {
              key: g.channelId,
              label: g.name,
              detail: t("layout.rail.groups"),
              icon: <Hash />,
              run: () => groups.open(g.channelId, g.runtimeId || "local", g.memberPrincipals),
            },
          ]
        : [],
    ),
    ...[
      { key: "create", label: t("sidebar.menu.create"), icon: <Plus />, run: onCreate },
      { key: "group", label: t("layout.rail.newGroup"), icon: <Users />, run: onGroup },
      {
        key: "discover",
        label: t("sidebar.menu.discover"),
        icon: <Compass />,
        run: () => navigate({ to: "/discover" }),
      },
    ]
      .filter((c) => matches(c.label))
      .map((c) => ({ ...c, detail: t("sidebar.newChat") })),
    ...pages.flatMap((group) =>
      group.items
        .filter((i) => matches(i.label) || matches(t("settings.title")))
        .map(({ id, icon: Icon, label }) => ({
          key: `settings-${id}`,
          label,
          detail: t("settings.title"),
          icon: <Icon />,
          run: () => openSettings(id),
        })),
    ),
  ];
  const active = Math.min(cursor, choices.length - 1);
  useEffect(() => {
    const el = dialog.current!;
    el.showModal();
    return () => el.close();
  }, []);
  useEffect(() => {
    dialog.current?.querySelector("[aria-selected=true]")?.scrollIntoView?.({ block: "nearest" });
  }, [active, query]);

  function choose(item: Choice) {
    dialog.current?.close();
    close();
    item.run();
  }

  return (
    <dialog
      ref={dialog}
      aria-modal="true"
      aria-label={t("sidebar.jump")}
      onCancel={close}
      onClick={(e) => {
        if (e.target === e.currentTarget) close();
      }}
      className="modal-panel mx-auto mt-[14vh] max-w-lg overflow-hidden p-0 text-fg backdrop:bg-black/60 backdrop:backdrop-blur-[2px]"
    >
      <div className="flex items-center gap-3 border-b border-line px-4">
        <Search className="size-5 text-fg-muted" />
        <input
          autoFocus
          role="combobox"
          aria-label={t("sidebar.jump")}
          placeholder={t("sidebar.jump")}
          aria-expanded="true"
          aria-controls="jump-options"
          aria-activedescendant={active >= 0 ? "jump-" + active : undefined}
          className="h-14 min-w-0 flex-1 bg-transparent text-sm outline-none"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setCursor(0);
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || !choices.length) return;
            if (e.key === "Enter") choose(choices[active]);
            if (e.key === "ArrowDown" || e.key === "ArrowUp") {
              e.preventDefault();
              setCursor((active + (e.key === "ArrowDown" ? 1 : -1) + choices.length) % choices.length);
            }
          }}
        />
        <button
          type="button"
          className="btn-icon"
          onClick={close}
          aria-label={t("common.close")}
          title={t("common.close")}
        >
          <X className="size-4" />
        </button>
      </div>
      <div
        id="jump-options"
        role="listbox"
        aria-label={t("sidebar.jump")}
        className="max-h-[54vh] overflow-y-auto p-2"
      >
        {choices.map((c, i) => (
          <button
            type="button"
            role="option"
            id={"jump-" + i}
            key={c.detail + ":" + c.key}
            tabIndex={-1}
            aria-selected={active === i}
            onPointerMove={() => setCursor(i)}
            onClick={() => choose(c)}
            className="flex w-full items-center gap-3 rounded-lg px-3 py-2 text-left text-sm aria-selected:bg-brand-soft"
          >
            <span className="flex size-6 shrink-0 items-center justify-center text-fg-muted [&>svg]:size-4">
              {c.icon}
            </span>
            <span className="min-w-0 truncate font-medium">{c.label}</span>
            <span className="ml-auto truncate text-xs text-fg-muted">{c.detail}</span>
            {active === i && <CornerDownLeft className="size-3.5 shrink-0 text-brand-text" />}
          </button>
        ))}
        {!choices.length && <p className="py-8 text-center text-sm text-fg-muted">{t("sidebar.noMatch")}</p>}
      </div>
    </dialog>
  );
}
