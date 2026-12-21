import { useState, type MouseEvent, type ReactNode } from "react";
import ReactMarkdown, { defaultUrlTransform } from "react-markdown";
import remarkGfm from "remark-gfm";
import rehypeSanitize, { defaultSchema } from "rehype-sanitize";
import rehypeHighlight from "rehype-highlight";
import { Check, Code, Copy, Image as ImageIcon } from "lucide-react";
import { useTranslation } from "react-i18next";
import { openUrl } from "@tauri-apps/plugin-opener";

import { t as translate } from "../../i18n";

import { copyText } from "./copy";
import { AttachmentView, baseName } from "./Attachments";
import ImageViewer from "./ImageViewer";
import { attachmentOpen } from "../../lib/api";

/**
 * A reply rendered as GitHub-flavoured markdown. Sanitizing runs before
 * highlighting, so the only classes in the output are the highlighter's
 * own. Code blocks show their language and a copy button.
 *
 * Raw HTML is never rendered. The few embeds a reply means as media
 * become markdown images first (`remarkEmbeds`): inline `<svg>` markup,
 * and `<img>` / `<audio>` / `<video>` tags with a `src`. Every image
 * then goes through `MarkdownImage`, which shows `data:` images and SVG
 * through `<img>` (no scripts, nothing external), files on this computer
 * through the attachment viewer (confined to the pekos' folder), and
 * leaves remote URLs as links: loading them would tell a server that,
 * and when, the reply was read.
 */
// Inline code is a tinted span: the typography plugin's backticks around
// it are turned off (they showed as literal characters).
// `wrapped` is for text hard-wrapped at a fixed width (the changelog):
// its single newlines join lines of one paragraph, as markdown means them,
// instead of breaking the line as they do in a chat reply.
export default function Markdown({ children, wrapped = false }: { children: string; wrapped?: boolean }) {
  return (
    <div className="prose prose-sm max-w-none break-words leading-relaxed [--tw-prose-body:var(--fg-soft)] [--tw-prose-headings:var(--fg)] [--tw-prose-bold:var(--fg)] [--tw-prose-links:var(--brand-text)] [--tw-prose-counters:var(--fg-subtle)] [--tw-prose-bullets:var(--line-strong)] [--tw-prose-hr:var(--line)] [--tw-prose-quotes:var(--fg-muted)] [--tw-prose-quote-borders:var(--line-strong)] [--tw-prose-code:var(--fg)] [--tw-prose-th-borders:var(--line-strong)] [--tw-prose-td-borders:var(--line)] [--tw-prose-captions:var(--fg-subtle)] prose-pre:my-2 prose-pre:bg-transparent prose-pre:p-0 prose-code:font-normal prose-code:before:content-none prose-code:after:content-none [&_:not(pre)>code]:rounded [&_:not(pre)>code]:bg-surface-sunken [&_:not(pre)>code]:px-1.5 [&_:not(pre)>code]:py-0.5 [&_:not(pre)>code]:text-[0.85em]">
      <ReactMarkdown
        remarkPlugins={wrapped ? [remarkGfm, remarkEmbeds] : [remarkGfm, remarkEmbeds, remarkLineBreaks]}
        rehypePlugins={[[rehypeSanitize, SCHEMA], [rehypeHighlight, { detect: false }]]}
        urlTransform={urlTransform}
        components={{
          pre: CodeBlock,
          img: ({ src, alt }) => <MarkdownImage src={typeof src === "string" ? src : ""} alt={alt} />,
          a: ({ href, children }) => <MarkdownLink href={href}>{children}</MarkdownLink>,
        }}
      >
        {children}
      </ReactMarkdown>
    </div>
  );
}

/** The default schema, plus `data:` images and `file:` URLs (see `urlTransform`). */
const SCHEMA = {
  ...defaultSchema,
  protocols: {
    ...defaultSchema.protocols,
    src: [...(defaultSchema.protocols?.src ?? []), "data", "file"],
    href: [...(defaultSchema.protocols?.href ?? []), "file"],
  },
};

/** react-markdown's filter, also keeping `data:image/…` sources and `file:` URLs. */
function urlTransform(url: string, key: string): string {
  if (key === "src" && /^data:image\//i.test(url)) return url;
  if (/^file:/i.test(url)) return url;
  return defaultUrlTransform(url);
}

/** SVG markup as a `data:` URL an `<img>` can show. */
export function svgDataUrl(markup: string): string {
  let svg = markup.trim();
  // An SVG document needs its namespace to render as an image.
  const openTag = svg.slice(0, svg.indexOf(">") + 1);
  if (!/\sxmlns\s*=/.test(openTag)) {
    svg = svg.replace(/^<svg/i, '<svg xmlns="http://www.w3.org/2000/svg"');
  }
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

/** The file on this computer a URL names, if it names one. */
export function localPath(url: string): string | null {
  let path: string;
  if (/^file:/i.test(url)) {
    try {
      path = decodeURIComponent(new URL(url).pathname);
    } catch {
      return null;
    }
    // file:///C:/x → C:/x
    if (/^\/[A-Za-z]:\//.test(path)) path = path.slice(1);
  } else if (url.startsWith("/") && !url.startsWith("//")) {
    try {
      path = decodeURIComponent(url);
    } catch {
      path = url;
    }
  } else if (/^[A-Za-z]:[\\/]/.test(url)) {
    path = url;
  } else {
    return null;
  }
  return path;
}

// ─── Embeds ──────────────────────────────────────────────────────

/** The parts of an mdast node `remarkEmbeds` reads. */
interface MdNode {
  type: string;
  value?: string;
  url?: string;
  alt?: string;
  children?: MdNode[];
  position?: { start: { offset?: number }; end: { offset?: number } };
}

/** Parents whose children are blocks: an embed there needs a paragraph. */
const FLOW_PARENTS = new Set(["root", "blockquote", "listItem", "footnoteDefinition"]);

const SVG_OPEN = /^\s*<svg[\s>/]/i;
const SVG_CLOSE = /<\/svg\s*>/gi;
const MEDIA_TAG = /^\s*<(img|audio|video)\b[^>]*>/i;

function attribute(html: string, name: string): string | undefined {
  const match = new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`, "i").exec(html);
  return match ? (match[1] ?? match[2]) : undefined;
}

/** `markup` up to its last `</svg>`, or null when it never closes. */
function closedSvg(markup: string): string | null {
  let end = -1;
  for (const match of markup.matchAll(SVG_CLOSE)) end = match.index + match[0].length;
  return end < 0 ? null : markup.slice(0, end);
}

/**
 * The image an HTML node at `children[i]` stands for, and how many
 * siblings it spans. SVG markup that a blank line split across several
 * nodes is read back from the source by position.
 */
function embedAt(
  children: MdNode[],
  i: number,
  source: string,
): { image: MdNode; count: number } | null {
  const node = children[i];
  const value = node.value ?? "";
  if (SVG_OPEN.test(value)) {
    const whole = closedSvg(value);
    if (whole) {
      return { image: { type: "image", url: svgDataUrl(whole), alt: translate("chat.markdown.svgImage") }, count: 1 };
    }
    const start = node.position?.start.offset;
    if (start === undefined) return null;
    for (let j = i + 1; j < children.length; j++) {
      const end = children[j].position?.end.offset;
      if (end === undefined) return null;
      const markup = closedSvg(source.slice(start, end));
      if (markup) {
        return {
          image: { type: "image", url: svgDataUrl(markup), alt: translate("chat.markdown.svgImage") },
          count: j - i + 1,
        };
      }
    }
    return null;
  }
  const tag = MEDIA_TAG.exec(value);
  if (tag) {
    const src = attribute(value, "src");
    if (!src) return null;
    return { image: { type: "image", url: src, alt: attribute(tag[0], "alt") ?? "" }, count: 1 };
  }
  return null;
}

function replaceEmbeds(parent: MdNode, source: string) {
  const children = parent.children;
  if (!children) return;
  for (let i = 0; i < children.length; i++) {
    const node = children[i];
    if (node.type === "html") {
      const embed = embedAt(children, i, source);
      if (embed) {
        const replacement = FLOW_PARENTS.has(parent.type)
          ? { type: "paragraph", children: [embed.image] }
          : embed.image;
        children.splice(i, embed.count, replacement);
      }
      continue;
    }
    replaceEmbeds(node, source);
  }
}

/** Turn HTML media in a reply into markdown images (see `Markdown`). */
function remarkEmbeds() {
  return (tree: MdNode, file: { value?: unknown }) => {
    replaceEmbeds(tree, String(file.value ?? ""));
  };
}

// ─── Line breaks ─────────────────────────────────────────────────

function breakLines(parent: MdNode) {
  const children = parent.children;
  if (!children) return;
  for (let i = 0; i < children.length; i++) {
    const node = children[i];
    if (node.type === "text" && node.value?.includes("\n")) {
      const parts: MdNode[] = [];
      node.value.split("\n").forEach((line, n) => {
        if (n > 0) parts.push({ type: "break" });
        if (line) parts.push({ type: "text", value: line });
      });
      children.splice(i, 1, ...parts);
      i += parts.length - 1;
      continue;
    }
    breakLines(node);
  }
}

/**
 * A line break in a reply's text is a line break on screen, as in any
 * chat: markdown alone joins the lines of a paragraph into one. Code is
 * untouched (its nodes are not text nodes).
 */
function remarkLineBreaks() {
  return (tree: MdNode) => {
    breakLines(tree);
  };
}

// ─── Images and links ────────────────────────────────────────────

/** An image in a reply that opens in the image viewer when clicked. */
function ViewableImage({ src, alt, className }: { src: string; alt: string; className: string }) {
  const { t } = useTranslation();
  const [viewing, setViewing] = useState(false);
  const name = alt || t("chat.markdown.image");
  return (
    <>
      <img
        src={src}
        alt={alt}
        title={t("chat.attachments.view", { name })}
        onClick={() => setViewing(true)}
        className={`cursor-zoom-in ${className}`}
      />
      {viewing && <ImageViewer src={src} name={name} onClose={() => setViewing(false)} />}
    </>
  );
}

function MarkdownImage({ src, alt }: { src: string; alt?: string }) {
  if (/^data:image\//i.test(src)) {
    return (
      <ViewableImage
        src={src}
        alt={alt ?? ""}
        className="not-prose my-1 inline-block max-h-96 max-w-full rounded-lg border border-line bg-surface-card object-contain"
      />
    );
  }
  const path = localPath(src);
  if (path) {
    return (
      <span className="not-prose my-1 inline-block align-bottom">
        <AttachmentView attachment={{ name: baseName(path), path, mime: "", size: 0 }} />
      </span>
    );
  }
  if (/^https?:/i.test(src)) {
    return (
      <a href={src} title={src} className="inline-flex items-center gap-1" {...inBrowser(src)}>
        <ImageIcon className="h-3.5 w-3.5 shrink-0" />
        {alt || src}
      </a>
    );
  }
  return alt ? <span>{alt}</span> : null;
}

/** A link; one to a file on this computer opens it in its app. */
function MarkdownLink({ href, children }: { href?: string; children?: ReactNode }) {
  const { t } = useTranslation();
  const path = href ? localPath(href) : null;
  if (path) {
    return (
      <button
        type="button"
        title={t("chat.attachments.open", { name: baseName(path) })}
        onClick={() => void attachmentOpen(path).catch(() => {})}
        className="text-brand-text underline underline-offset-2 hover:opacity-80"
      >
        {children}
      </button>
    );
  }
  // Display the actual origin even when a markdown label obscures it.
  if (href && /^https:\/\/[a-z0-9-]{1,63}\.peko\.page(?:[/?#]|$)/i.test(href)) {
    const url = new URL(href);
    const report = url.origin + "/_peko/report";
    return (
      <span>
        <a href={href} {...inBrowser(href)}>{children}</a>
        {textOf(children) !== href && <span className="ml-1 text-xs text-fg-muted">({url.hostname})</span>}
        <a className="ml-2 text-xs" href={report} {...inBrowser(report)}>{t("chat.pages.report")}</a>
      </span>
    );
  }
  if (href && EXTERNAL.test(href)) {
    return (
      <a href={href} {...inBrowser(href)}>
        {children}
      </a>
    );
  }
  return <a href={href}>{children}</a>;
}

/** Links a browser or the system opens, never the app's own window. */
const EXTERNAL = /^(https?|mailto|tel):/i;

/**
 * Props that send a link to the system's default browser: loading a web
 * page in the app's window would replace the conversation with no way
 * back (issue #775).
 */
function inBrowser(href: string) {
  return {
    target: "_blank",
    rel: "noopener noreferrer",
    onClick: (event: MouseEvent<HTMLAnchorElement>) => {
      event.preventDefault();
      void openUrl(href).catch(() => {});
    },
  };
}

// ─── Code blocks ─────────────────────────────────────────────────

/** Plain text of a rendered node tree (the highlighter splits code into spans). */
function textOf(node: ReactNode): string {
  if (node == null || typeof node === "boolean") return "";
  if (typeof node === "string" || typeof node === "number") return String(node);
  if (Array.isArray(node)) return node.map(textOf).join("");
  if (typeof node === "object" && "props" in node) {
    return textOf((node.props as { children?: ReactNode }).children);
  }
  return "";
}

function CodeBlock({ children }: { children?: ReactNode }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  const code = textOf(children).replace(/\n$/, "");
  const className =
    children && typeof children === "object" && "props" in children
      ? String((children.props as { className?: string }).className ?? "")
      : "";
  const language = /language-([\w-]+)/.exec(className)?.[1];
  // An SVG block shows the picture; its source is a click away.
  const isSvg = language?.toLowerCase() === "svg" && SVG_OPEN.test(code);
  const [showCode, setShowCode] = useState(!isSvg);

  async function copy() {
    if (await copyText(code)) {
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1500);
    }
  }

  return (
    <div className="not-prose my-2 overflow-hidden rounded-lg border border-line bg-surface">
      <div className="flex items-center justify-between border-b border-line bg-surface-raised px-3 py-1 font-mono text-2xs text-fg-subtle">
        <span>{language ?? t("chat.markdown.code")}</span>
        <span className="flex items-center gap-1">
          {isSvg && (
            <button
              type="button"
              onClick={() => setShowCode((v) => !v)}
              aria-label={showCode ? t("chat.markdown.showImage") : t("chat.markdown.showCode")}
              className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-sans transition-colors hover:bg-surface-sunken hover:text-fg"
            >
              {showCode ? <ImageIcon className="h-3 w-3" /> : <Code className="h-3 w-3" />}
              {showCode ? t("chat.markdown.image") : t("chat.markdown.codeLabel")}
            </button>
          )}
          <button
            type="button"
            onClick={copy}
            aria-label={copied ? t("common.copied") : t("chat.markdown.copyCode")}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 font-sans transition-colors hover:bg-surface-sunken hover:text-fg"
          >
            {copied ? <Check className="h-3 w-3" /> : <Copy className="h-3 w-3" />}
            {copied ? t("common.copied") : t("common.copy")}
          </button>
        </span>
      </div>
      {showCode ? (
        <pre className="overflow-x-auto bg-surface px-3.5 py-3 text-[12.5px] leading-relaxed text-fg">
          {children}
        </pre>
      ) : (
        <div className="flex justify-center bg-surface-card p-3">
          <ViewableImage src={svgDataUrl(code)} alt={t("chat.markdown.svgImage")} className="max-h-96 max-w-full object-contain" />
        </div>
      )}
    </div>
  );
}
