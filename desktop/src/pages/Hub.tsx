import { useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink } from "lucide-react";

import HubLookup from "../components/hub/HubLookup";
import HubPosts from "../components/hub/HubPosts";
import { useSettings } from "../hooks/useSettings";
import { resolveHubUrl } from "../lib/discovery";
import { newPostUrlFor } from "../lib/hubPosts";

const TABS = ["posts", "seeds", "people"] as const;
type Tab = (typeof TABS)[number];

/**
 * The Hub: what is on the selected PekoHub, read from inside the app.
 *
 * - Posts: what people need and what they offer (pekohub ADR-015).
 * - Seeds: what a peko grows from, searched by name.
 * - People and pekos: found only by their exact ID (pekohub ADR-009).
 *
 * The app reads; writing a post, replying and making a deal happen on
 * the hub's website, which "New post" and each post open in the browser.
 * The page keeps the address `/discover` it had as Discover.
 */
export default function Hub() {
  const { t } = useTranslation();
  const { data: settings } = useSettings();
  const hubUrl = resolveHubUrl(settings?.find((s) => s.key === "pekohub.base_url")?.value);
  const [tab, setTab] = useState<Tab>("posts");

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto max-w-3xl px-8 py-8">
        <header className="flex items-start justify-between gap-4">
          <div className="min-w-0">
            <h1 className="h-page">{t("discover.title")}</h1>
            <p className="mt-1 text-xs leading-relaxed text-fg-muted">
              <Trans
                i18nKey="discover.intro"
                components={{ hub: <code className="code-inline">{hubUrl}</code> }}
              />
            </p>
          </div>
          <button
            type="button"
            className="btn-secondary btn-sm shrink-0"
            onClick={() => void openUrl(newPostUrlFor(hubUrl))}
          >
            <ExternalLink className="h-3.5 w-3.5" />
            {t("discover.newPost")}
          </button>
        </header>

        <div role="tablist" aria-label={t("discover.title")} className="mt-3 flex gap-5 border-b border-line">
          {TABS.map((name) => (
            <button
              key={name}
              type="button"
              role="tab"
              id={`hub-tab-${name}`}
              aria-selected={tab === name}
              aria-controls="hub-panel"
              onClick={() => setTab(name)}
              className={["tab", tab === name ? "tab-active" : ""].join(" ")}
            >
              {t(`discover.tabs.${name}`)}
            </button>
          ))}
        </div>

        <div role="tabpanel" id="hub-panel" aria-labelledby={`hub-tab-${tab}`} className="pt-5">
          {tab === "posts" ? (
            <HubPosts hubUrl={hubUrl} />
          ) : (
            // Each tab keeps its own search: a seed's name is no one's ID.
            <HubLookup key={tab} scope={tab} hubUrl={hubUrl} />
          )}
        </div>
      </div>
    </div>
  );
}
