import { useEffect, useRef, type ElementType, type ReactNode } from "react";
import { X } from "lucide-react";
import { useTranslation } from "react-i18next";

export interface ShellItem<T extends string> {
  id: T;
  label: string;
  icon: ElementType;
  /** A count beside the label: something there waits for you. */
  badge?: number;
  /** A destructive page (a danger zone). */
  danger?: boolean;
}

export interface ShellGroup<T extends string> {
  /** The eyebrow over the group; none for a group that needs no name. */
  label?: string;
  items: ShellItem<T>[];
}

/**
 * The large two-pane window Settings and a peko's settings share: pages
 * listed down the left, grouped, and the chosen page on the right. Escape
 * or a click outside closes it, unless another window is open over it.
 */
export default function SettingsShell<T extends string>({
  label,
  head,
  groups,
  active,
  onSelect,
  onClose,
  children,
  footer,
  testId,
}: {
  /** The window's accessible name, and the name of the list of pages. */
  label: string;
  /** What sits over the pages: whose settings these are. */
  head?: ReactNode;
  groups: ShellGroup<T>[];
  active: T;
  onSelect: (id: T) => void;
  onClose: () => void;
  children: ReactNode;
  /** A bar under the page: its Save and Discard. */
  footer?: ReactNode;
  testId?: string;
}) {
  const { t } = useTranslation();
  const backdrop = useRef<HTMLDivElement>(null);
  const page = useRef<HTMLDivElement>(null);
  const title = groups.flatMap((g) => g.items).find((item) => item.id === active)?.label ?? label;

  useEffect(() => {
    function onKey(e: KeyboardEvent) {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      // A window opened from a page here (Add model, a confirmation) closes first.
      const windows = document.querySelectorAll(".modal-backdrop");
      if (windows[windows.length - 1] !== backdrop.current) return;
      onClose();
    }
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [onClose]);

  // A page opens at its top.
  useEffect(() => {
    if (page.current) page.current.scrollTop = 0;
  }, [active]);

  return (
    <div
      ref={backdrop}
      className="modal-backdrop"
      data-testid={testId}
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={label}
        className="modal-panel flex h-[min(720px,calc(100vh-3rem))] max-w-[1040px] overflow-hidden"
      >
        <nav
          aria-label={label}
          className="flex w-60 shrink-0 select-none flex-col border-r border-line bg-surface-raised"
        >
          {head && <div className="shrink-0 border-b border-line p-3">{head}</div>}
          <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-3">
            {groups.map((group, i) => (
              <div key={group.label ?? i} className="space-y-0.5">
                {group.label && <div className="eyebrow px-2.5 pb-1 pt-2">{group.label}</div>}
                {group.items.map(({ id, label: itemLabel, icon: Icon, badge, danger }) => {
                  const on = id === active;
                  return (
                    <button
                      key={id}
                      type="button"
                      onClick={() => onSelect(id)}
                      aria-current={on ? "page" : undefined}
                      data-testid={`settings-tab-${id}`}
                      className={[
                        "nav-item",
                        on ? "nav-item-active" : "",
                        danger && !on ? "text-danger hover:bg-danger-soft hover:text-danger" : "",
                      ].join(" ")}
                    >
                      <Icon
                        className={[
                          "h-4 w-4 shrink-0",
                          on && !danger ? "text-brand-text" : "",
                          on && danger ? "text-danger" : "",
                        ].join(" ")}
                      />
                      <span className="min-w-0 flex-1 truncate">{itemLabel}</span>
                      {!!badge && badge > 0 && (
                        <span className="count-badge shrink-0">{badge > 99 ? "99+" : badge}</span>
                      )}
                    </button>
                  );
                })}
              </div>
            ))}
          </div>
        </nav>

        <div className="flex min-w-0 flex-1 flex-col bg-surface">
          <div className="flex h-14 shrink-0 items-center justify-between gap-3 border-b border-line pl-6 pr-4">
            <h2 className="h-page truncate">{title}</h2>
            <button
              type="button"
              onClick={onClose}
              className="btn-icon border border-line bg-surface-card"
              aria-label={t("common.close")}
              title={t("common.close")}
            >
              <X className="h-4 w-4" />
            </button>
          </div>
          <div ref={page} className="min-h-0 flex-1 select-text overflow-y-auto">
            <div className="mx-auto max-w-3xl p-6">{children}</div>
          </div>
          {footer && <div className="modal-footer shrink-0 bg-surface">{footer}</div>}
        </div>
      </div>
    </div>
  );
}
