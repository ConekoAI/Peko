import { Trans, useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";
import { ExternalLink } from "lucide-react";

import { useState } from "react";
import PageManager from "../components/PageManager";
import HubSearch from "../components/hub/HubSearch";
import { useSettings } from "../hooks/useSettings";
import { resolveHubUrl } from "../lib/discovery";
import { newPostUrlFor } from "../lib/hubPosts";

/**
 * The Hub: what is on the selected PekoHub, read from inside the app,
 * under one search field (pekohub ADR-016). It finds services, posts,
 * pekos, people, seeds and mods, and anyone
 * or anything by its exact ID.
 *
 * The app reads; writing a post, replying and making a deal happen on
 * the hub's website, which "New post" and each post open in the browser.
 * The page keeps the address `/discover` it had as Discover.
 */
export default function Hub() {
  const { t } = useTranslation();
  const [pagesOpen, setPagesOpen] = useState(false);
  const { data: settings } = useSettings();
  const hubUrl = resolveHubUrl(settings?.find((s) => s.key === "pekohub.base_url")?.value);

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
          {pagesOpen && <PageManager close={() => setPagesOpen(false)} />}
          <button type="button" className="btn-secondary btn-sm shrink-0" onClick={() => setPagesOpen(true)}>
            {t("chat.pages.mine")}
          </button>
          <button
            type="button"
            className="btn-secondary btn-sm shrink-0"
            onClick={() => void openUrl(newPostUrlFor(hubUrl))}
          >
            <ExternalLink className="h-3.5 w-3.5" />
            {t("discover.newPost")}
          </button>
        </header>

        <div className="pt-5">
          {/* A different hub is a different search. */}
          <HubSearch key={hubUrl} hubUrl={hubUrl} />
        </div>
      </div>
    </div>
  );
}
