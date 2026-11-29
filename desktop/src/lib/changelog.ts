/**
 * The part of `CHANGELOG.md` about one version: the lines under its
 * `## [x.y.z] - date` heading, up to the next version's heading. Empty
 * when the changelog has no section for it (a build between releases).
 *
 * Read at build time (`vite.config.ts`, module `virtual:whats-new`), so
 * the app carries only its own version's notes, not the whole file.
 */
export function changelogSection(changelog: string, version: string): string {
  const lines = changelog.split(/\r?\n/);
  const heading = `## [${version}]`;
  const start = lines.findIndex((line) => line.startsWith(heading));
  if (start < 0) return "";
  let end = lines.length;
  for (let i = start + 1; i < lines.length; i++) {
    if (lines[i].startsWith("## ")) {
      end = i;
      break;
    }
  }
  return lines.slice(start + 1, end).join("\n").trim();
}
