import { useTranslation } from "react-i18next";
import { ExternalLink, Plus } from "lucide-react";

import { deepLinkFor, shareUrlFor, type ExactHit } from "../../lib/discovery";
import { AvatarGlyph } from "../peko/PekoAvatar";

/**
 * What an exact ID found on the hub (pekohub ADR-009): one person, one
 * public peko or one seed, whether or not it is listed. A peko found
 * here can be added to the app: "Add to Peko Chat" invokes the same
 * `peko://add-peko` deep link a share link does, so it goes through
 * `installDeepLinkHandler` like a link clicked elsewhere. People and
 * seeds open on the hub's website.
 */
export default function ExactCard({ hit, hubUrl }: { hit: ExactHit; hubUrl: string }) {
  if (hit.kind === "peko") {
    return (
      <ResultCard
        kind="peko"
        title={hit.displayName}
        avatar={hit.avatar}
        id={hit.id}
        description={hit.description}
        href={shareUrlFor(hubUrl, hit)}
        addLink={deepLinkFor(hubUrl, hit)}
      />
    );
  }
  return (
    <ResultCard
      kind={hit.kind}
      title={hit.displayName ?? hit.id}
      id={hit.id}
      description={hit.kind === "seed" ? hit.description : null}
      href={hit.url}
    />
  );
}

function ResultCard({
  kind,
  title,
  avatar,
  id,
  description,
  href,
  addLink,
}: {
  kind: ExactHit["kind"];
  title: string;
  avatar?: string | null;
  id: string;
  description: string | null;
  href: string;
  addLink?: string;
}) {
  const { t } = useTranslation();
  return (
    <article className="card card-hover flex flex-col p-5" data-testid="hub-exact-card">
      <header className="flex items-start justify-between gap-2">
        <div className="min-w-0">
          <h3 className="h-section truncate">
            {avatar && (
              <AvatarGlyph avatar={avatar} source={{ public: true }} className="mr-1.5 select-none" />
            )}
            {title}
          </h3>
          <p className="mt-0.5 truncate font-mono text-xs text-fg-muted">{id}</p>
        </div>
        <span className="badge-neutral shrink-0">{t(`discover.kind.${kind}`)}</span>
      </header>

      {description && (
        <p className="mt-3 line-clamp-2 text-[13px] leading-relaxed text-fg-muted">{description}</p>
      )}

      <footer className="mt-auto flex flex-wrap items-center justify-between gap-2 pt-4">
        <a
          href={href}
          target="_blank"
          rel="noopener noreferrer"
          className="link inline-flex items-center gap-1 text-xs font-medium"
        >
          <ExternalLink className="h-3 w-3" />
          {t("discover.openInBrowser")}
        </a>
        {addLink && (
          <a href={addLink} className="btn-secondary btn-sm">
            <Plus className="h-3 w-3" />
            {t("discover.add")}
          </a>
        )}
      </footer>
    </article>
  );
}
