// One tooltip for the whole app (DESIGN.md §7). Anything with a `title`
// gets the app's own label instead of the webview's: the same look
// everywhere, and up as soon as the pointer is on it, not a second later.
// It also shows on keyboard focus. While a label is up, its `title` is
// held here so the webview does not draw a second one; it goes back when
// the label goes away. `data-tip-side="top"` puts the label above.

const GAP = 6;
const EDGE = 8;

export function installTooltips(): void {
  let anchor: HTMLElement | null = null;
  let tip: HTMLDivElement | null = null;
  let held: string | null = null;
  let named = false;
  let titleWatch: MutationObserver | null = null;
  let pageWatch: MutationObserver | null = null;

  function place() {
    if (!anchor || !tip) return;
    const r = anchor.getBoundingClientRect();
    const w = tip.offsetWidth;
    const h = tip.offsetHeight;
    const above = r.top - GAP - h;
    const below = r.bottom + GAP;
    const wantsTop = anchor.closest("[data-tip-side]")?.getAttribute("data-tip-side") === "top";
    const fitsBelow = below + h <= window.innerHeight - EDGE;
    const top = (wantsTop && above >= EDGE) || !fitsBelow ? Math.max(EDGE, above) : below;
    const left = Math.min(
      Math.max(EDGE, r.left + r.width / 2 - w / 2),
      Math.max(EDGE, window.innerWidth - w - EDGE),
    );
    tip.style.top = `${Math.round(top)}px`;
    tip.style.left = `${Math.round(left)}px`;
  }

  function hide() {
    titleWatch?.disconnect();
    pageWatch?.disconnect();
    titleWatch = pageWatch = null;
    if (anchor) {
      if (held !== null && anchor.isConnected && !anchor.hasAttribute("title")) {
        anchor.setAttribute("title", held);
      }
      if (named) anchor.removeAttribute("aria-label");
    }
    tip?.remove();
    anchor = tip = held = null;
    named = false;
  }

  function show(el: HTMLElement) {
    if (el === anchor) return;
    hide();
    const text = el.getAttribute("title");
    if (!text || !text.trim()) return;
    anchor = el;
    held = text;
    el.removeAttribute("title");
    // A bare icon was named by its title alone: keep it named.
    if (
      !el.hasAttribute("aria-label") &&
      !el.hasAttribute("aria-labelledby") &&
      !el.textContent?.trim()
    ) {
      el.setAttribute("aria-label", text);
      named = true;
    }
    const label = document.createElement("div");
    label.setAttribute("role", "tooltip");
    label.className = "tooltip";
    label.textContent = text;
    document.body.appendChild(label);
    tip = label;
    place();
    // The label follows a title that changes under the pointer (Copy, then Copied).
    titleWatch = new MutationObserver(() => {
      const next = el.getAttribute("title");
      if (next === null) return;
      held = next;
      el.removeAttribute("title");
      label.textContent = next;
      place();
    });
    titleWatch.observe(el, { attributes: true, attributeFilter: ["title"] });
    // What it labels can leave the page while the pointer rests on it.
    pageWatch = new MutationObserver(() => {
      if (anchor && !anchor.isConnected) hide();
    });
    pageWatch.observe(document.body, { childList: true, subtree: true });
  }

  function titled(target: EventTarget | null): HTMLElement | null {
    if (!(target instanceof Element)) return null;
    const el = target.closest("[title]");
    return el instanceof HTMLElement ? el : null;
  }

  document.addEventListener("mouseover", (e) => {
    const el = titled(e.target);
    const on = anchor;
    const inside = !!on && e.target instanceof Node && on.contains(e.target);
    // Still on what the label is for, unless something titled inside it is nearer.
    if (inside && !(el && el !== on && on.contains(el))) return;
    if (el) show(el);
    else hide();
  });
  document.addEventListener("mouseout", (e) => {
    if (!e.relatedTarget) hide();
  });
  document.addEventListener("focusin", (e) => {
    const el = titled(e.target);
    if (el && el === e.target && el.matches(":focus-visible")) show(el);
  });
  document.addEventListener("focusout", hide);
  document.addEventListener("mousedown", hide, true);
  document.addEventListener("wheel", hide, { capture: true, passive: true });
  document.addEventListener("scroll", hide, true);
  document.addEventListener("keydown", (e) => {
    if (e.key === "Escape") hide();
  });
  window.addEventListener("blur", hide);
}
