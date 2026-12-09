// The webview's own right-click menu (Back, Refresh, Save as, Print…) has
// nothing to offer a desktop app, so it is turned off. It stays only in
// text fields, for cut, copy and paste. Selected text on a page is
// copied with the keyboard (Ctrl/Cmd+C); a right-click there belongs to
// the app, as on a message, whose own menu opens. Menus the app draws
// itself are unaffected — they call preventDefault on their own and
// render their own.
export function installContextMenuGuard(): void {
  document.addEventListener("contextmenu", (e) => {
    if (isEditable(e.target)) return;
    e.preventDefault();
  });
}

function isEditable(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  const field = target.closest("input, textarea, [contenteditable]");
  if (!field) return false;
  if (field instanceof HTMLInputElement) {
    return !field.readOnly && !field.disabled;
  }
  if (field instanceof HTMLTextAreaElement) {
    return !field.readOnly && !field.disabled;
  }
  return (field as HTMLElement).isContentEditable;
}
