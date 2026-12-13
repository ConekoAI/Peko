// Tauri command: `start_oauth_callback_listener`.
//
// Spawns a localhost HTTP server on the configured port and waits
// for PekoHub to redirect the user's browser back to
// `http://localhost:<port><path>?code=…&state=…`. The server
// captures the `code` and `state` query parameters, replies with a
// tiny "you can close this tab" HTML page, and resolves the future
// with the captured values.
//
// We don't pull in `tiny_http`/`axum` for this — the request is
// 100% GET with a known path and a tiny response. Parsing
// HTTP/1.1 by hand keeps the dependency footprint at zero.
//
// The function holds the listener alive until one of:
//   (a) a single callback request arrives (success),
//   (b) the `tokio::time::sleep` deadline expires (timeout, the user
//       walked away from the browser), or
//   (c) a newer sign-in starts on the same port (its browser page never
//       loaded, say, and the user tried again).
//
// In every case the listener is dropped and the port freed, so the
// next attempt can bind it; a superseded attempt rejects at once. An
// attempt claims its place before it binds, so one that starts while
// another is still binding replaces it too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use urlencoding::decode;

const CALLBACK_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_REQUEST_BYTES: usize = 8 * 1024;

#[derive(Debug, serde::Serialize)]
pub struct OAuthCallbackPayload {
    pub code: String,
    pub state: String,
}

/// Callback sender: oneshot channel wrapped in an `Arc<Mutex<Option<_>>>`
/// so the accept loop can call `.take()` to ensure fire-once semantics
/// even if multiple requests land on the same port.
type CallbackSender = Arc<Mutex<Option<oneshot::Sender<Result<OAuthCallbackPayload, String>>>>>;

/// The sender of the sign-in currently waiting, so a newer one can end it
/// and take its port.
static ACTIVE: Mutex<Option<CallbackSender>> = Mutex::new(None);

/// Make `tx` the waiting sign-in, ending the one before it, if any: that one
/// rejects, and frees its port once its accept task stops.
fn take_over(tx: &CallbackSender) {
    let previous = ACTIVE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .replace(tx.clone());
    if let Some(previous) = previous {
        if let Some(sender) = previous.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = sender.send(Err("a newer sign-in started".to_string()));
        }
    }
}

/// This attempt is over: it no longer holds the slot (unless a newer one
/// already took it).
fn let_go(tx: &CallbackSender) {
    let mut active = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    if active.as_ref().is_some_and(|a| Arc::ptr_eq(a, tx)) {
        *active = None;
    }
}

/// Stops the accept task, and so frees the port, however the attempt ends
/// (even when the command's future is dropped).
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Bind `addr`, waiting up to two seconds for a superseded listener to let
/// go of it (its task stops on the runtime's next turn, later on a busy
/// machine).
async fn bind_freed(addr: &str) -> std::io::Result<TcpListener> {
    let mut tries = 0;
    loop {
        match TcpListener::bind(addr).await {
            Ok(listener) => return Ok(listener),
            Err(e) if tries < 80 && e.kind() == std::io::ErrorKind::AddrInUse => {
                tries += 1;
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Start listening for the OAuth redirect on `127.0.0.1:port`.
///
/// Returns the captured `code`/`state` once PekoHub's browser
/// redirect lands, or rejects after `CALLBACK_TIMEOUT`.
#[tauri::command]
pub async fn start_oauth_callback_listener(
    port: u16,
    path: Option<String>,
) -> Result<OAuthCallbackPayload, String> {
    let path = path.unwrap_or_else(|| "/callback".to_string());
    let bind_addr = format!("127.0.0.1:{port}");

    let (tx, rx) = oneshot::channel::<Result<OAuthCallbackPayload, String>>();
    let tx = Arc::new(Mutex::new(Some(tx)));
    take_over(&tx);

    let listener = match bind_freed(&bind_addr).await {
        Ok(listener) => listener,
        Err(e) => {
            let_go(&tx);
            return Err(format!("failed to bind {bind_addr}: {e}"));
        }
    };

    // Drive the accept loop on a background task so this future
    // can `select!` between the channel and the timeout.
    let path_for_task = path.clone();
    let tx_for_task = tx.clone();
    let _task = AbortOnDrop(tokio::spawn(async move {
        accept_loop(listener, &path_for_task, tx_for_task).await;
    }));

    let outcome = tokio::select! {
        res = rx => res.map_err(|_| "callback channel closed".to_string()).and_then(|r| r),
        _ = tokio::time::sleep(CALLBACK_TIMEOUT) => {
            Err(format!(
                "OAuth callback timed out after {}s — did the browser redirect land?",
                CALLBACK_TIMEOUT.as_secs()
            ))
        }
    };
    let_go(&tx);
    outcome
}

async fn accept_loop(listener: TcpListener, path: &str, tx: CallbackSender) {
    loop {
        let (mut socket, _peer) = match listener.accept().await {
            Ok(s) => s,
            Err(_) => return, // listener dropped → task ends
        };

        let mut buf = vec![0u8; MAX_REQUEST_BYTES];
        let n = match socket.read(&mut buf).await {
            Ok(n) if n > 0 => n,
            _ => continue,
        };
        buf.truncate(n);
        let request = String::from_utf8_lossy(&buf).to_string();

        let (status_line, body) = handle_request(&request, path, &tx);

        let response = format!(
            "{status_line}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
        let _ = socket.shutdown().await;
        // The callback came and its page is written: stop listening, so
        // the port is free for the next sign-in.
        if tx.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            return;
        }
    }
}

/// Parse `request` for the first GET on `path`. If it carries
/// `code`+`state` query params, ship them off via the oneshot and
/// return a friendly HTML success body. Otherwise return a 4xx
/// status with an error body (410 when the sign-in is already over).
fn handle_request(
    request: &str,
    path: &str,
    tx: &Mutex<Option<oneshot::Sender<Result<OAuthCallbackPayload, String>>>>,
) -> (String, String) {
    // First line: "GET /path?… HTTP/1.1"
    let first_line = request.lines().next().unwrap_or("");
    let mut parts = first_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");

    if method != "GET" {
        return (
            "HTTP/1.1 405 Method Not Allowed".to_string(),
            error_page("Method not allowed"),
        );
    }

    // Split off the query string for path matching.
    let (req_path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };
    if req_path != path {
        return (
            "HTTP/1.1 404 Not Found".to_string(),
            error_page("Not found"),
        );
    }

    let params: HashMap<String, String> = parse_query(query);

    let code = match params.get("code") {
        Some(c) if !c.is_empty() => c.clone(),
        _ => {
            return (
                "HTTP/1.1 400 Bad Request".to_string(),
                error_page("Missing `code` query parameter"),
            );
        }
    };
    let state = match params.get("state") {
        Some(s) if !s.is_empty() => s.clone(),
        _ => {
            return (
                "HTTP/1.1 400 Bad Request".to_string(),
                error_page("Missing `state` query parameter"),
            );
        }
    };

    // Send exactly once — take() the oneshot sender. An empty slot means
    // this sign-in is over (a newer one replaced it, or it timed out): its
    // listener can still accept once before it stops, and must not tell
    // the browser the sign-in worked when nothing will receive the code.
    let Some(sender) = tx.lock().unwrap_or_else(|e| e.into_inner()).take() else {
        return (
            "HTTP/1.1 410 Gone".to_string(),
            error_page("This sign-in was replaced by a newer one."),
        );
    };
    let _ = sender.send(Ok(OAuthCallbackPayload { code, state }));
    // Runtime ADR-153 D3: the sign-in finishes in the app, which comes to
    // the front for it.
    if let Some(app) = crate::sidecar::current_app_handle() {
        crate::tray::show_main_window(&app);
    }

    ("HTTP/1.1 200 OK".to_string(), success_page())
}

/// The Peko mark (`desktop/public/favicon.svg`), inlined: this page is
/// served from a one-shot local listener and can load nothing else.
const LOGO_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect width="100" height="100" rx="22.5" fill="#008880"/><g transform="translate(7.36 1.81) scale(0.90)"><path d="M55.54 39.29L53.72 37.19L52.44 35.84L51.41 34.80L48.90 32.45L46.17 30.10L43.65 28.08L40.53 25.77L37.21 23.48L33.66 21.19L31.00 19.56L28.22 17.94L26.89 17.19L26.24 16.95L25.78 16.87L25.32 16.84L24.62 16.92L24.18 17.05L23.75 17.24L23.17 17.62L22.68 18.11L22.40 18.49L22.10 19.12L20.56 23.36L19.38 26.89L18.49 29.78L17.54 33.14L16.85 35.87L16.23 38.57L15.71 41.18L15.28 43.74L14.94 46.23L14.68 48.66L14.52 51.03L14.44 53.34L14.46 55.59L14.58 57.78L14.78 59.88L15.08 61.95L15.48 63.96L15.98 65.91L16.46 67.47L17.15 69.30L17.91 71.03L18.79 72.73L19.60 74.08L20.64 75.61L21.59 76.84L22.81 78.24L24.15 79.58L25.32 80.63L26.83 81.83L28.43 82.94L30.11 83.97L31.49 84.71L32.48 85.19L32.92 85.34L33.37 85.42L34.06 85.43L34.52 85.37L34.96 85.24L35.38 85.06L35.78 84.82L36.14 84.54L36.46 84.20L36.85 83.64L37.04 83.22L37.18 82.78L37.28 82.10L37.27 81.64L37.20 81.18L36.81 79.74L36.49 78.34L36.25 77.07L36.09 76.01L35.94 74.59L35.87 73.37L35.84 72.09L35.88 70.86L35.97 69.59L36.09 68.52L36.29 67.29L36.51 66.23L36.76 65.18L37.12 63.96L37.47 62.94L37.93 61.78L38.45 60.61L39.10 59.33L39.81 58.09L40.58 56.88L41.40 55.71L42.28 54.58L43.21 53.49L44.28 52.35L45.30 51.34L46.36 50.37L47.46 49.43L48.82 48.36L50.08 47.44L51.62 46.40L53.15 45.44L54.78 44.48L55.31 44.05L55.62 43.72L55.98 43.15L56.24 42.52L56.33 42.08L56.37 41.40L56.27 40.73L56.14 40.29L55.84 39.69Z" fill="#ffffff"/><path d="M48.08 88.14L48.50 88.69L48.83 89.00L49.21 89.27L49.82 89.58L50.27 89.71L50.72 89.79L53.02 89.96L54.59 90.02L55.86 90.01L57.36 89.96L58.58 89.86L60.01 89.69L61.18 89.50L62.54 89.21L63.62 88.93L64.68 88.60L65.49 88.31L66.46 87.91L67.24 87.56L68.15 87.09L68.89 86.67L69.75 86.12L70.40 85.66L71.69 84.64L72.44 83.95L73.04 83.35L73.58 82.76L74.24 81.98L74.75 81.30L75.35 80.45L76.33 78.81L77.20 77.06L77.94 75.21L78.57 73.26L79.09 71.22L79.51 69.05L79.84 66.52L80.03 64.15L80.10 62.44L80.12 60.66L80.09 58.83L80.01 56.94L79.89 55.01L79.71 53.02L79.49 50.98L79.21 48.89L78.85 46.53L78.63 45.87L78.42 45.46L78.15 45.09L77.66 44.60L77.29 44.33L76.67 44.02L76.23 43.89L75.78 43.81L75.31 43.80L74.63 43.89L73.17 44.33L71.13 45.00L69.18 45.68L67.29 46.39L65.48 47.11L63.73 47.85L62.04 48.62L60.42 49.41L59.16 50.07L57.08 51.25L55.13 52.47L53.31 53.74L51.62 55.07L50.07 56.46L48.66 57.90L47.38 59.41L46.28 60.95L45.41 62.38L44.67 63.82L44.27 64.76L43.99 65.51L43.51 67.03L43.17 68.59L42.94 70.22L42.85 71.82L42.89 73.67L43.06 75.31L43.36 76.99L43.83 78.88L44.37 80.58L45.12 82.49L45.90 84.20L46.91 86.15Z" fill="#ffffff"/></g></svg>"##;

const CHECK_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>"#;
const CROSS_ICON: &str = r#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M7 7l10 10M17 7L7 17"/></svg>"#;

/// Both pages share one layout; the colours are the desktop app's
/// (`desktop/src/styles/index.css`), light and dark.
const PAGE_TEMPLATE: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="color-scheme" content="light dark">
  <title>{{TITLE}}</title>
  <link rel="icon" href="data:image/svg+xml,{{ICON}}">
  <style>
    :root {
      --surface: #fafafa; --card: #ffffff; --line: #e4e4e4;
      --fg: #0a0a0a; --fg-muted: #5f5f5f; --fg-subtle: #8a8a8a;
      --ok: #17845e; --ok-soft: #e7f6ef;
      --danger: #c8344f; --danger-soft: #fdeef1;
      --shadow: 0 1px 2px rgb(0 0 0 / 0.04), 0 12px 32px -12px rgb(0 0 0 / 0.12);
    }
    @media (prefers-color-scheme: dark) {
      :root {
        --surface: #17181b; --card: #1d1e22; --line: #2e2f35;
        --fg: #f5f5f5; --fg-muted: #a3a3a3; --fg-subtle: #7c7c7c;
        --ok: #34d399; --ok-soft: rgb(52 211 153 / 0.1);
        --danger: #fb7185; --danger-soft: rgb(251 113 133 / 0.1);
        --shadow: 0 16px 40px -20px rgb(0 0 0 / 0.7);
      }
    }
    * { box-sizing: border-box; }
    html, body { height: 100%; }
    body {
      margin: 0; padding: 24px;
      display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 28px;
      background: var(--surface); color: var(--fg);
      font-family: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", system-ui, "Microsoft YaHei", sans-serif;
      -webkit-font-smoothing: antialiased;
    }
    .brand { display: flex; align-items: center; gap: 10px; font-size: 18px; font-weight: 600; letter-spacing: -0.01em; }
    .brand svg { width: 32px; height: 32px; display: block; }
    main {
      width: 100%; max-width: 400px; padding: 40px 32px 36px;
      background: var(--card); border: 1px solid var(--line); border-radius: 16px;
      box-shadow: var(--shadow); text-align: center;
    }
    .status {
      width: 52px; height: 52px; margin: 0 auto 20px; border-radius: 50%;
      display: flex; align-items: center; justify-content: center;
    }
    .status svg { width: 26px; height: 26px; }
    .ok .status { background: var(--ok-soft); color: var(--ok); }
    .failed .status { background: var(--danger-soft); color: var(--danger); }
    h1 { margin: 0 0 8px; font-size: 20px; line-height: 1.3; font-weight: 600; letter-spacing: -0.01em; }
    p { margin: 0; font-size: 15px; line-height: 1.55; color: var(--fg-muted); }
    p + p { margin-top: 6px; }
    footer { font-size: 12px; color: var(--fg-subtle); }
  </style>
</head>
<body class="{{KIND}}">
  <div class="brand">{{LOGO}}<span>Peko</span></div>
  <main>
    <div class="status">{{STATUS}}</div>
    <h1>{{HEADING}}</h1>
    {{BODY}}
  </main>
  <footer>This page came from Peko Desktop on this computer.</footer>
</body>
</html>"##;

fn page(kind: &str, title: &str, status: &str, heading: &str, body: &str) -> String {
    // A data: URL ends at `#`; attribute quotes become single quotes.
    let icon = LOGO_SVG.replace('#', "%23").replace('"', "'");
    PAGE_TEMPLATE
        .replace("{{TITLE}}", title)
        .replace("{{ICON}}", &icon)
        .replace("{{KIND}}", kind)
        .replace("{{LOGO}}", LOGO_SVG)
        .replace("{{STATUS}}", status)
        .replace("{{HEADING}}", heading)
        .replace("{{BODY}}", body)
}

fn success_page() -> String {
    page(
        "ok",
        "Finish in Peko",
        CHECK_ICON,
        "Finish in Peko",
        "<p>Peko finishes signing you in. You can close this tab.</p>",
    )
}

fn error_page(msg: &str) -> String {
    page(
        "failed",
        "Peko sign-in failed",
        CROSS_ICON,
        "Sign-in failed",
        &format!(
            "<p>{msg}</p>
    <p>Return to Peko and try again.</p>"
        ),
    )
}

/// Parse a `key=value&key2=value2` query string into a HashMap.
/// Values are percent-decoded; keys are kept as-is (OAuth only
/// cares about `code` and `state` which are well-known ASCII).
fn parse_query(query: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        let v_decoded = decode(v).map(|c| c.into_owned()).unwrap_or_default();
        out.insert(k.to_string(), v_decoded);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_query_extracts_code_and_state() {
        let p = parse_query("code=abc%20123&state=xyz");
        assert_eq!(p.get("code").map(|s| s.as_str()), Some("abc 123"));
        assert_eq!(p.get("state").map(|s| s.as_str()), Some("xyz"));
    }

    #[test]
    fn parse_query_handles_empty_value() {
        let p = parse_query("code=&state=ok");
        assert_eq!(p.get("code").map(|s| s.as_str()), Some(""));
        assert_eq!(p.get("state").map(|s| s.as_str()), Some("ok"));
    }

    #[test]
    fn parse_query_handles_no_equals() {
        let p = parse_query("code=ok&bare");
        assert_eq!(p.get("code").map(|s| s.as_str()), Some("ok"));
        assert_eq!(p.get("bare").map(|s| s.as_str()), Some(""));
    }

    #[test]
    fn handle_request_sends_payload_via_oneshot() {
        let (tx, rx) = oneshot::channel();
        let tx_slot = Arc::new(Mutex::new(Some(tx)));
        let req = "GET /callback?code=the-code&state=the-state HTTP/1.1\r\nHost: localhost\r\n\r\n";
        let (status, _body) = handle_request(req, "/callback", &tx_slot);
        assert!(status.starts_with("HTTP/1.1 200"));
        let captured = rx.blocking_recv().unwrap().unwrap();
        assert_eq!(captured.code, "the-code");
        assert_eq!(captured.state, "the-state");
    }

    #[test]
    fn handle_request_rejects_wrong_path() {
        let (tx, _rx) = oneshot::channel();
        let tx_slot = Arc::new(Mutex::new(Some(tx)));
        let req = "GET /not-callback HTTP/1.1\r\n\r\n";
        let (status, _) = handle_request(req, "/callback", &tx_slot);
        assert!(status.starts_with("HTTP/1.1 404"));
        // Sender still in the slot (no fire).
        assert!(tx_slot.lock().unwrap().is_some());
    }

    #[test]
    fn handle_request_after_the_sign_in_ended_does_not_claim_success() {
        let tx_slot: CallbackSender = Arc::new(Mutex::new(None));
        let req = "GET /callback?code=c&state=s HTTP/1.1\r\n\r\n";
        let (status, body) = handle_request(req, "/callback", &tx_slot);
        assert!(status.starts_with("HTTP/1.1 410"), "{status}");
        assert!(body.contains("replaced by a newer one"));
    }

    /// Both pages are complete: no placeholder is left unfilled, each
    /// carries the Peko mark, and each is marked as what it is.
    #[test]
    fn pages_are_filled_in_and_branded() {
        let ok = success_page();
        let failed = error_page("Not found");
        for page in [&ok, &failed] {
            assert!(!page.contains("{{"), "unfilled placeholder");
            assert!(page.contains(LOGO_SVG));
            assert!(page.contains("prefers-color-scheme: dark"));
            // Nothing to fetch: the listener stops after the callback.
            assert!(!page.contains("src=") && !page.contains("url("));
            assert!(!page.contains(r#"href="http"#));
        }
        assert!(ok.contains(r#"<body class="ok">"#));
        // Runtime ADR-153 D3: the app says when it is done, not this page.
        assert!(ok.contains("<h1>Finish in Peko</h1>"));
        assert!(!ok.contains("complete"));
        assert!(failed.contains(r#"<body class="failed">"#));
        assert!(failed.contains("<p>Not found</p>"));
    }

    #[test]
    fn handle_request_rejects_missing_code() {
        let (tx, _rx) = oneshot::channel();
        let tx_slot = Arc::new(Mutex::new(Some(tx)));
        let req = "GET /callback?state=ok HTTP/1.1\r\n\r\n";
        let (status, _) = handle_request(req, "/callback", &tx_slot);
        assert!(status.starts_with("HTTP/1.1 400"));
    }

    /// A sign-in whose browser page never loaded must not block the next
    /// one: the newer attempt ends it and takes the port, and once a
    /// callback lands the port is free again.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_new_sign_in_takes_the_port_and_frees_it_when_done() {
        // A port the system says is free right now. A fixed one can
        // already be taken, or be in a range Windows reserves.
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let first = tokio::spawn(start_oauth_callback_listener(port, None));
        // Let the first attempt bind.
        for _ in 0..500 {
            if tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let second = tokio::spawn(start_oauth_callback_listener(port, None));
        let superseded = tokio::time::timeout(Duration::from_secs(5), first)
            .await
            .expect("the first attempt ends at once")
            .unwrap();
        assert_eq!(superseded.unwrap_err(), "a newer sign-in started");

        // The second attempt gets the redirect.
        let mut sent = false;
        for _ in 0..500 {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                // A connection can still reach the first attempt as it closes
                // (Windows then resets it, elsewhere it may answer 410): try
                // again, like a browser would.
                if stream
                    .write_all(b"GET /callback?code=c2&state=s2 HTTP/1.1\r\n\r\n")
                    .await
                    .is_err()
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    continue;
                }
                let mut reply = Vec::new();
                let _ = stream.read_to_end(&mut reply).await;
                if String::from_utf8_lossy(&reply).contains("200 OK") {
                    sent = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(sent, "the second attempt answered the redirect");
        let payload = tokio::time::timeout(Duration::from_secs(5), second)
            .await
            .expect("the second attempt resolves")
            .unwrap()
            .unwrap();
        assert_eq!(
            (payload.code.as_str(), payload.state.as_str()),
            ("c2", "s2")
        );

        // Done: the port is free for the next sign-in.
        let mut freed = false;
        for _ in 0..500 {
            if TcpListener::bind(("127.0.0.1", port)).await.is_ok() {
                freed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(freed, "the port is released after a successful callback");
    }

    #[tokio::test]
    async fn start_listener_captures_real_redirect() {
        // Bind to 0 to let the OS pick a free port, then call
        // the same flow the Tauri command does. We can't use
        // the public command (it requires a fixed port and would
        // race the test), so we drive the internals via a
        // port-zero bind helper.
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let path = "/callback".to_string();
        let (tx, rx) = oneshot::channel();
        let tx_slot = Arc::new(Mutex::new(Some(tx)));
        let path_for_task = path.clone();
        let tx_for_task = tx_slot.clone();
        tokio::spawn(async move {
            accept_loop(listener, &path_for_task, tx_for_task).await;
        });

        // Fake a PekoHub redirect using std::net so we don't pull
        // in reqwest as a dev-dep just for this test.
        let url =
            "GET /callback?code=real-code&state=real-state HTTP/1.1\r\nHost: localhost\r\n\r\n"
                .to_string();
        let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("connect");
        use tokio::io::AsyncWriteExt;
        stream.write_all(url.as_bytes()).await.expect("write");
        // Drop the write half so the server sees EOF.
        drop(stream);

        let payload = rx.await.expect("oneshot").expect("callback");
        assert_eq!(payload.code, "real-code");
        assert_eq!(payload.state, "real-state");
    }
}
