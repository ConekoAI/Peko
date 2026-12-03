// The webview's own right-click menu (Back, Refresh, Save as, Print…) has
// nothing to offer a desktop app, so it is turned off. It stays where it
// still earns its place: in text fields and over selected text, for
// cut, copy and paste. Menus the app draws itself are unaffected — they
// call preventDefault on their own and render their own.
export function installContextMenuGuard(): void {
  document.addEventListener("contextmenu", (e) => {
    if (isEditable(e.target)) return;
    const selection = window.getSelection();
    if (selection && !selection.isCollapsed && selection.toString().trim() !== "") return;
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
