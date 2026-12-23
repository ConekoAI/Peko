//! A peko's click that brings nothing to the front (ADR-163 D2).
//!
//! In a browser with windows, a link to a new tab, a popup and a page's
//! `alert` each put Chrome in front of whatever the person is doing, even
//! from a minimised window. While the engine clicks or presses a key, the
//! page itself answers them instead: addresses are handed back for the
//! engine to open out of sight, and dialogs are accepted and reported.
//!
//! The page has its own functions back when the click is done, so what
//! the person does in the same page works as always. A popup a page opens
//! this way cannot talk to the page that opened it; where a sign-in needs
//! that, the peko hands the page to its owner.

/// Most new tabs one click opens.
pub const MAX_OPENED: usize = 5;

/// Evaluates to an object with `end()`, which puts the page's own
/// functions back and returns `{open: [address], said: [text]}`.
pub const BEGIN_JS: &str = r#"(() => {
  const open = [], said = [], undo = [];
  const want = (win, to) => { try { open.push(new URL(to, win.location.href).href); } catch (_) {} };
  const child = win => {
    let to = '';
    const location = {
      get href() { return to; }, set href(v) { to = String(v); want(win, to); },
      assign(v) { this.href = v; }, replace(v) { this.href = v; }, toString() { return to; },
    };
    return {
      closed: false, close() { this.closed = true; }, focus() {}, blur() {}, postMessage() {},
      get location() { return location; }, set location(v) { location.href = v; },
    };
  };
  const quiet = win => {
    const own = { open: win.open, alert: win.alert, confirm: win.confirm, prompt: win.prompt };
    win.open = (to) => { const w = child(win); if (to && String(to) !== 'about:blank') w.location = to; return w; };
    win.alert = m => { said.push(String(m)); };
    win.confirm = m => { said.push(String(m)); return true; };
    win.prompt = (m, d) => { said.push(String(m)); return d === undefined ? '' : String(d); };
    const inside = name => !name || ['_self', '_top', '_parent'].includes(name.toLowerCase())
      || Array.from(win.document.querySelectorAll('iframe')).some(f => f.name === name);
    const base = () => { const b = win.document.querySelector('base[target]'); return b ? b.target : ''; };
    const link = e => {
      if (e.defaultPrevented) return;
      const a = e.composedPath().find(n => n.tagName === 'A' || n.tagName === 'AREA');
      if (!a || !a.href || inside(a.target || base())) return;
      e.preventDefault();
      want(win, a.href);
    };
    const submit = e => {
      if (!e.defaultPrevented && !inside(e.target.target || base())) e.target.target = '_self';
    };
    win.addEventListener('click', link);
    win.addEventListener('submit', submit);
    undo.push(() => {
      Object.assign(win, own);
      win.removeEventListener('click', link);
      win.removeEventListener('submit', submit);
    });
    for (let i = 0; i < win.frames.length; i++) { try { if (win.frames[i].document) quiet(win.frames[i]); } catch (_) {} }
  };
  quiet(window);
  return { end() { for (const f of undo) { try { f(); } catch (_) {} } return { open, said }; } };
})()"#;
