/**
 * Whether playing a file needs the system's decoder. The Chromium the app
 * ships on a Mac is built without AAC and H.264, the formats MP4 and
 * QuickTime files nearly always hold. The window's player can't be left to
 * find out by failing: a file with one format it has and one it hasn't
 * plays with the picture or the sound silently missing.
 */
export function needsSystemDecoder(name: string, mime?: string): boolean {
  const ext = name.split(".").pop()?.toLowerCase() ?? "";
  const mpeg4 =
    ["mp4", "m4v", "mov", "m4a", "aac"].includes(ext) ||
    /^(audio|video)\/(x-)?(mp4|m4a|m4v|aac|quicktime)$/.test(mime ?? "");
  return mpeg4 && !playsAac();
}

let aac: boolean | null = null;

function playsAac(): boolean {
  aac ??= document.createElement("audio").canPlayType('audio/mp4; codecs="mp4a.40.2"') !== "";
  return aac;
}
