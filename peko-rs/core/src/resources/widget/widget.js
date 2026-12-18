/* Peko chat widget (ADR-146 D7). One file, no dependencies.
 *
 *   <script src="https://desk.example.com/v1/widget.js" data-peko="desk" async></script>
 *
 * It talks only to the host it was loaded from, keeps the visitor's
 * token in this page's local storage, and shows one conversation.
 *
 * A page that knows who its visitor is adds `data-identity="<token>"`: an
 * identity token the business's backend signed for this visitor. The
 * peko then talks to that customer, and the widget keeps their token in
 * memory only, so nothing of theirs stays in the browser once the page
 * stops naming them. A page may set the attribute again with a fresh
 * token before the old one runs out.
 *
 * A page whose visitor is signed in to PekoHub adds
 * `data-hub-identity="<token>"` instead: a door token PekoHub signed for
 * them (`POST /v1/public/pekos/<owner>/<peko>/door-token`). The
 * conversation is then the one their account has with the peko, the
 * same one Peko Chat shows them.
 *
 * A site that lets no outside script run may serve its own copy of this
 * file and name the door: `data-door="https://desk.example.com"`.
 */
(function () {
  "use strict";
  var script = document.currentScript;
  if (!script || window.__pekoWidget) return;
  window.__pekoWidget = true;

  var peko = script.getAttribute("data-peko");
  if (!peko) return;
  // The door is the host the script came from, unless the page serves
  // its own copy of this file and names the door (`data-door`).
  var base = (script.getAttribute("data-door") || new URL(script.src).origin).replace(/\/+$/, "");
  var storeKey = "peko.visitor." + base + "." + peko;
  var lang = (document.documentElement.lang || navigator.language || "en").slice(0, 2);

  var TEXT = {
    en: { later: "I can't answer right now. I'll reply here as soon as I can.", again: "Something went wrong. Please try again.", open: "Chat", title: "Chat", ai: "You are talking to an AI assistant.", placeholder: "Write a message", send: "Send", busy: "We are busy right now. Please try again later.", failed: "That could not be sent. Please try again.", thinking: "is thinking", working: "is working", writing: "is writing", offline: "Reconnecting…", close: "Close", reply_withheld: "A reply was withheld: the owner's rules don't allow it.", budget_spent: "This assistant has reached its limit for this conversation for now. It answers again later; what you send is kept.", conversation_paused: "This conversation is paused.", identity: "We couldn't confirm who you are. Reload the page, or sign in again.", sign_in: "Sign in to chat here." },
    ja: { later: "ただいまお答えできません。対応でき次第こちらに返信します。", again: "問題が発生しました。もう一度お試しください。", open: "チャット", title: "チャット", ai: "AIアシスタントが対応しています。", placeholder: "メッセージを入力", send: "送信", busy: "ただいま混み合っています。しばらくしてからもう一度お試しください。", failed: "送信できませんでした。もう一度お試しください。", thinking: "考え中", working: "作業中", writing: "入力中", offline: "再接続中…", close: "閉じる", reply_withheld: "返信は差し控えられました。オーナーのルールで許可されていません。", budget_spent: "このアシスタントは、この会話で使える上限に達しました。後ほど返信します。送信された内容は保存されます。", conversation_paused: "この会話は一時停止中です。", identity: "ご本人確認ができませんでした。ページを再読み込みするか、もう一度ログインしてください。", sign_in: "チャットするにはログインしてください。" },
    zh: { later: "暂时无法回复，稍后会在这里答复您。", again: "出了点问题，请重试。", open: "聊天", title: "聊天", ai: "您正在与 AI 助手对话。", placeholder: "输入消息", send: "发送", busy: "当前繁忙，请稍后再试。", failed: "发送失败，请重试。", thinking: "正在思考", working: "正在处理", writing: "正在输入", offline: "正在重新连接…", close: "关闭", reply_withheld: "回复已被保留：所有者的规则不允许。", budget_spent: "该助手在本次对话中已达到当前上限，稍后会继续回复；您发送的内容会被保留。", conversation_paused: "此对话已暂停。", identity: "无法确认您的身份。请刷新页面，或重新登录。", sign_in: "请先登录后再聊天。" },
    es: { later: "Ahora no puedo responder. Contestaré aquí en cuanto pueda.", again: "Algo salió mal. Inténtalo de nuevo.", open: "Chat", title: "Chat", ai: "Estás hablando con un asistente de IA.", placeholder: "Escribe un mensaje", send: "Enviar", busy: "Ahora estamos ocupados. Inténtalo más tarde.", failed: "No se pudo enviar. Inténtalo de nuevo.", thinking: "está pensando", working: "está trabajando", writing: "está escribiendo", offline: "Reconectando…", close: "Cerrar", reply_withheld: "Se retuvo una respuesta: las reglas del propietario no la permiten.", budget_spent: "Este asistente alcanzó su límite para esta conversación por ahora. Responderá más tarde; lo que envíes se guarda.", conversation_paused: "Esta conversación está en pausa.", identity: "No pudimos confirmar quién eres. Recarga la página o vuelve a iniciar sesión.", sign_in: "Inicia sesión para chatear aquí." },
    fr: { later: "Je ne peux pas répondre pour le moment. Je répondrai ici dès que possible.", again: "Un problème est survenu. Réessayez.", open: "Discuter", title: "Discussion", ai: "Vous parlez à un assistant IA.", placeholder: "Écrivez un message", send: "Envoyer", busy: "Nous sommes occupés. Réessayez plus tard.", failed: "L'envoi a échoué. Réessayez.", thinking: "réfléchit", working: "travaille", writing: "écrit", offline: "Reconnexion…", close: "Fermer", reply_withheld: "Une réponse a été retenue : les règles du propriétaire ne la permettent pas.", budget_spent: "Cet assistant a atteint sa limite pour cette conversation pour le moment. Il répondra plus tard ; ce que vous envoyez est conservé.", conversation_paused: "Cette conversation est en pause.", identity: "Nous n'avons pas pu confirmer votre identité. Rechargez la page ou reconnectez-vous.", sign_in: "Connectez-vous pour discuter ici." },
    de: { later: "Ich kann gerade nicht antworten. Ich melde mich hier, sobald es geht.", again: "Etwas ist schiefgelaufen. Bitte erneut versuchen.", open: "Chat", title: "Chat", ai: "Sie sprechen mit einem KI-Assistenten.", placeholder: "Nachricht schreiben", send: "Senden", busy: "Wir sind gerade ausgelastet. Bitte später erneut versuchen.", failed: "Senden fehlgeschlagen. Bitte erneut versuchen.", thinking: "denkt nach", working: "arbeitet", writing: "schreibt", offline: "Verbindung wird wiederhergestellt…", close: "Schließen", reply_withheld: "Eine Antwort wurde zurückgehalten: Die Regeln des Besitzers erlauben sie nicht.", budget_spent: "Dieser Assistent hat sein Limit für diese Unterhaltung vorerst erreicht. Er antwortet später; was Sie senden, bleibt erhalten.", conversation_paused: "Diese Unterhaltung ist pausiert.", identity: "Wir konnten nicht bestätigen, wer Sie sind. Laden Sie die Seite neu oder melden Sie sich erneut an.", sign_in: "Melden Sie sich an, um hier zu chatten." }
  };
  var t = TEXT[lang] || TEXT.en;

  var state = { token: null, identified: false, name: peko, greeting: null, last: null, seen: {}, open: false, started: false, stream: null };
  try { state.token = localStorage.getItem(storeKey); } catch (e) { /* private window */ }

  // ---- drawing -----------------------------------------------------------
  var root = document.createElement("div");
  var shadow = root.attachShadow ? root.attachShadow({ mode: "open" }) : root;
  var accent = script.getAttribute("data-color") || "#0f766e";
  var css =
    ":host{all:initial}" +
    ".b{position:fixed;right:20px;bottom:20px;z-index:2147483000;font:14px/1.4 system-ui,-apple-system,Segoe UI,sans-serif;color:#111}" +
    ".o{background:" + accent + ";color:#fff;border:0;border-radius:999px;padding:12px 18px;font:inherit;font-weight:600;cursor:pointer;box-shadow:0 4px 14px rgba(0,0,0,.2)}" +
    ".p{display:none;flex-direction:column;width:360px;max-width:calc(100vw - 24px);height:520px;max-height:calc(100vh - 40px);background:#fff;border-radius:14px;box-shadow:0 8px 30px rgba(0,0,0,.25);overflow:hidden}" +
    ".p.on{display:flex}.h{background:" + accent + ";color:#fff;padding:12px 14px;display:flex;justify-content:space-between;align-items:center}" +
    ".h b{font-size:15px}.h small{display:block;opacity:.85;font-size:12px;min-height:16px}" +
    ".x{background:none;border:0;color:#fff;font-size:20px;cursor:pointer;line-height:1}" +
    ".n{background:#f1f5f4;color:#475569;font-size:12px;padding:6px 14px}" +
    ".m{flex:1;overflow-y:auto;padding:12px;display:flex;flex-direction:column;gap:8px;background:#fafafa}" +
    ".g{max-width:82%;padding:8px 11px;border-radius:12px;white-space:pre-wrap;word-wrap:break-word}" +
    ".g.you{align-self:flex-end;background:" + accent + ";color:#fff;border-bottom-right-radius:4px}" +
    ".g.peko{align-self:flex-start;background:#fff;border:1px solid #e5e7eb;border-bottom-left-radius:4px}" +
    ".g.note{align-self:center;background:none;color:#64748b;font-size:12px}" +
    ".q{display:flex;flex-wrap:wrap;gap:6px;margin-top:6px}.q button{border:1px solid " + accent + ";color:" + accent + ";background:#fff;border-radius:999px;padding:4px 10px;font:inherit;cursor:pointer}" +
    ".f{display:flex;gap:8px;padding:10px;border-top:1px solid #e5e7eb;background:#fff}" +
    ".f textarea{flex:1;resize:none;border:1px solid #d1d5db;border-radius:10px;padding:8px;font:inherit;height:40px;outline:none;background:#fff;color:#111;color-scheme:light}" +
    ".f button{background:" + accent + ";color:#fff;border:0;border-radius:10px;padding:0 14px;font:inherit;font-weight:600;cursor:pointer}" +
    ".f button:disabled{opacity:.5;cursor:default}";
  var style = document.createElement("style");
  style.textContent = css;
  shadow.appendChild(style);

  function el(tag, cls, text) {
    var e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text != null) e.textContent = text;
    return e;
  }
  var box = el("div", "b");
  var opener = el("button", "o", t.open);
  var panel = el("div", "p");
  var head = el("div", "h");
  var titleBox = el("div");
  var title = el("b", null, t.title);
  var status = el("small", null, "");
  titleBox.appendChild(title);
  titleBox.appendChild(status);
  var closer = el("button", "x", "×");
  closer.setAttribute("aria-label", t.close);
  head.appendChild(titleBox);
  head.appendChild(closer);
  var notice = el("div", "n", t.ai);
  var list = el("div", "m");
  list.setAttribute("aria-live", "polite");
  var form = el("form", "f");
  var input = el("textarea");
  input.placeholder = t.placeholder;
  input.maxLength = 4000;
  var sendBtn = el("button", null, t.send);
  sendBtn.type = "submit";
  form.appendChild(input);
  form.appendChild(sendBtn);
  panel.appendChild(head);
  panel.appendChild(notice);
  panel.appendChild(list);
  panel.appendChild(form);
  box.appendChild(panel);
  box.appendChild(opener);
  shadow.appendChild(box);

  function note(text) {
    var n = el("div", "g note", text);
    list.appendChild(n);
    list.scrollTop = list.scrollHeight;
    return n;
  }

  function draw(msg) {
    if (!msg || !msg.id || state.seen[msg.id]) return;
    state.seen[msg.id] = true;
    state.last = msg.id;
    if (msg.notice && msg.from !== "you") {
      // The runtime's own notice: a quiet line, not the assistant's bubble.
      note(t[msg.notice.code] || msg.text || "");
      return;
    }
    var bubble = el("div", "g " + (msg.from === "you" ? "you" : "peko"), msg.text || "");
    var choices = [];
    if (msg.from !== "you") {
      if (msg.options) choices = choices.concat(msg.options);
      if (msg.ask && msg.ask.questions) {
        msg.ask.questions.forEach(function (question) {
          if (question.text && question.text !== msg.text) bubble.appendChild(el("div", null, question.text));
          (question.options || []).forEach(function (o) { choices.push(o); });
        });
      }
    }
    if (choices.length) {
      var row = el("div", "q");
      choices.forEach(function (choice) {
        var b = el("button", null, choice);
        b.type = "button";
        b.onclick = function () { row.remove(); send(choice); };
        row.appendChild(b);
      });
      bubble.appendChild(row);
    }
    (msg.files || []).forEach(function (f) { bubble.appendChild(el("div", null, "📎 " + f.name)); });
    list.appendChild(bubble);
    list.scrollTop = list.scrollHeight;
  }

  // ---- talking to the door ----------------------------------------------
  function call(method, path, body) {
    var headers = {};
    if (state.token) headers.Authorization = "Bearer " + state.token;
    if (body) headers["Content-Type"] = "application/json";
    return fetch(base + path, { method: method, headers: headers, body: body ? JSON.stringify(body) : undefined, mode: "cors", credentials: "omit" });
  }

  function session() {
    // `data-hub-identity`: a door token PekoHub signed for the person
    // signed in there. The conversation is then the one their account
    // has with the peko, the same one Peko Chat shows them.
    var hubIdentity = script.getAttribute("data-hub-identity");
    var identity = hubIdentity || script.getAttribute("data-identity");
    var body = { peko: peko };
    if (identity) {
      if (hubIdentity) body.hub_identity = hubIdentity; else body.identity = identity;
      // A stored anonymous token is not this customer's.
      if (!state.identified) state.token = null;
    } else if (state.identified) {
      // The page no longer names them: back to the anonymous visitor.
      state.identified = false;
      try { state.token = localStorage.getItem(storeKey); } catch (e) { state.token = null; }
    }
    return call("POST", "/v1/visitor/session", body).then(function (r) {
      if (r.status === 429) throw new Error("busy");
      // The page's identity token was refused (expired, or not signed
      // by this peko's key): only a fresh page can name them again.
      if (r.status === 401 && identity) throw new Error("identity");
      // This peko talks only to visitors the website names.
      if (r.status === 401) throw new Error("sign_in");
      if (!r.ok) throw new Error("closed");
      return r.json();
    }).then(function (s) {
      state.token = s.token;
      state.identified = !!s.identified;
      if (!state.identified) {
        try { localStorage.setItem(storeKey, s.token); } catch (e) { /* private window */ }
      }
      if (s.peko && s.peko.name) { state.name = s.peko.name; title.textContent = s.peko.name; }
      state.greeting = s.greeting;
    });
  }

  function history() {
    return call("GET", "/v1/visitor/history?limit=50").then(function (r) {
      return r.ok ? r.json() : { messages: [] };
    }).then(function (h) {
      (h.messages || []).forEach(draw);
      if (!(h.messages || []).length && state.greeting) note(state.greeting);
    });
  }

  function listen() {
    if (state.stream) state.stream.abort();
    var control = new AbortController();
    state.stream = control;
    var path = "/v1/visitor/events" + (state.last ? "?after=" + encodeURIComponent(state.last) : "");
    fetch(base + path, { headers: { Authorization: "Bearer " + state.token }, signal: control.signal, mode: "cors", credentials: "omit" })
      .then(function (r) {
        if (!r.ok || !r.body) throw new Error("events");
        status.textContent = "";
        var reader = r.body.getReader();
        var decoder = new TextDecoder();
        var buffer = "";
        function pump() {
          return reader.read().then(function (chunk) {
            if (chunk.done) throw new Error("ended");
            buffer += decoder.decode(chunk.value, { stream: true });
            var parts = buffer.split("\n\n");
            buffer = parts.pop();
            parts.forEach(handle);
            return pump();
          });
        }
        return pump();
      })
      .catch(function () {
        if (control.signal.aborted || !state.open) return;
        status.textContent = t.offline;
        setTimeout(function () { if (state.open && state.stream === control) listen(); }, 3000);
      });
  }

  function handle(block) {
    var event = "message", data = "";
    block.split("\n").forEach(function (line) {
      if (line.indexOf("event:") === 0) event = line.slice(6).trim();
      else if (line.indexOf("data:") === 0) data += line.slice(5).trim();
    });
    if (!data) return;
    var value;
    try { value = JSON.parse(data); } catch (e) { return; }
    if (event === "post") draw(value);
    else if (event === "activity") status.textContent = value.phase && t[value.phase] ? state.name + " " + t[value.phase] : "";
    else if (event === "failed") note(value.retrying ? t.later : t.again);
  }

  function send(text) {
    text = (text || "").trim();
    if (!text) return;
    sendBtn.disabled = true;
    call("POST", "/v1/visitor/messages", { text: text }).then(function (r) {
      if (r.status === 401) {
        // The token is no longer good: start again as a new visitor.
        state.token = null;
        return session().then(function () { listen(); return call("POST", "/v1/visitor/messages", { text: text }); });
      }
      return r;
    }).then(function (r) {
      if (r.status === 429) note(t.busy);
      else if (!r.ok) note(t.failed);
      else input.value = "";
    }).catch(function (e) { note(trouble(e)); }).then(function () { sendBtn.disabled = false; input.focus(); });
  }

  // What to tell the visitor when the conversation could not go on.
  function trouble(e) {
    if (e && e.message === "busy") return t.busy;
    if (e && e.message === "identity") return t.identity;
    if (e && e.message === "sign_in") return t.sign_in;
    return t.failed;
  }

  function start() {
    if (state.started) { listen(); return; }
    state.started = true;
    session().then(history).then(listen).catch(function (e) {
      state.started = false;
      note(trouble(e));
    });
  }

  opener.onclick = function () {
    state.open = true;
    panel.classList.add("on");
    opener.style.display = "none";
    start();
    input.focus();
  };
  closer.onclick = function () {
    state.open = false;
    panel.classList.remove("on");
    opener.style.display = "";
    if (state.stream) state.stream.abort();
  };
  form.onsubmit = function (e) { e.preventDefault(); send(input.value); };
  input.onkeydown = function (e) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) { e.preventDefault(); send(input.value); }
  };

  (document.body || document.documentElement).appendChild(root);

  // A page that stops naming its visitor (they signed out) takes the
  // widget away: `window.__pekoWidget.remove()`, then loads it again.
  window.__pekoWidget = {
    remove: function () {
      state.open = false;
      if (state.stream) state.stream.abort();
      if (root.parentNode) root.parentNode.removeChild(root);
      window.__pekoWidget = null;
    }
  };
})();
