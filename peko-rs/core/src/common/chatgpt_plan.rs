//! A ChatGPT plan as a model credential (OpenAI plan sharing).
//!
//! `peko credential login chatgpt` signs in with ChatGPT in the browser
//! (`peko_providers::chatgpt` has the protocol) and stores the result as
//! one vault credential: namespace `llm`, kind `oauth_token`, material
//! the current access token, and metadata `{ "oauth": "chatgpt_plan",
//! "host_id": …, "session": PlanSession }` — the session holds the
//! refresh token, so it lives only in the encrypted vault. A model whose
//! `credential_id` names it (`api_format = "openai_responses"`,
//! `base_url = "https://api.openai.com/v1"`) is billed to the plan.
//!
//! The vault's credential provider hands such a credential out as a
//! [`PlanTokenSource`]: every request asks it for a token, and it renews
//! the token shortly before it expires, writing the rotated refresh
//! token back. Renewals of one credential are serialized in this
//! process, and the vault is re-read first, so a token another process
//! just renewed is used rather than renewed again (a reused refresh
//! token ends the sign-in).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use peko_provider_api::{CredentialError, TokenFuture, TokenSource};
use peko_providers::chatgpt::{self, PlanSession, PlanTokens, RenewError, Renewal, Returning};
use secrecy::{ExposeSecret, SecretString};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::common::vault::{Credential, CredentialKind, Vault};

/// Namespace plan credentials are stored under, beside API keys.
pub const NAMESPACE: &str = "llm";
/// `metadata.oauth` of a plan credential.
const MARK: &str = "chatgpt_plan";
/// How long a sign-in waits for the browser.
const SIGN_IN_TIMEOUT: Duration = Duration::from_mins(30);

/// The plan session stored with `credential`, if it is a plan credential.
#[must_use]
pub fn plan_session(credential: &Credential) -> Option<PlanSession> {
    if credential.kind != CredentialKind::OAuthToken
        || credential.metadata.get("oauth").and_then(|v| v.as_str()) != Some(MARK)
    {
        return None;
    }
    serde_json::from_value(credential.metadata.get("session")?.clone()).ok()
}

/// Whether `credential` is a signed-in ChatGPT plan.
#[must_use]
pub fn is_plan_credential(credential: &Credential) -> bool {
    plan_session(credential).is_some()
}

/// `metadata` with every refresh or ID token masked, for display.
#[must_use]
pub fn shown_metadata(metadata: &serde_json::Value) -> serde_json::Value {
    match metadata {
        serde_json::Value::Object(map) => map
            .iter()
            .map(|(k, v)| {
                let v = if matches!(k.as_str(), "refresh_token" | "id_token") && !v.is_null() {
                    serde_json::Value::String("(hidden)".into())
                } else {
                    shown_metadata(v)
                };
                (k.clone(), v)
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        serde_json::Value::Array(items) => items.iter().map(shown_metadata).collect(),
        other => other.clone(),
    }
}

/// The plan credential stored in slot `name`, if any.
#[must_use]
pub fn find_plan_credential(vault: &Vault, name: &str) -> Option<Credential> {
    vault
        .list_credentials(&crate::common::vault::CredentialFilter {
            namespace: Some(NAMESPACE.to_string()),
            ..Default::default()
        })
        .into_iter()
        .filter(|s| s.name == name)
        .filter_map(|s| vault.get_credential(&s.id))
        .find(is_plan_credential)
}

/// Store a signed-in plan in slot `name`, replacing the plan credential
/// already there (its id, and so every model that uses it, is kept).
/// Returns the credential id.
pub fn store_plan(vault: &Vault, name: &str, tokens: &PlanTokens, host_id: &str) -> Result<String> {
    let mut credential = Credential::now(
        NAMESPACE.to_string(),
        name.to_string(),
        CredentialKind::OAuthToken,
        tokens.access_token.clone(),
    );
    if let Some(existing) = find_plan_credential(vault, name) {
        credential.id = existing.id;
    }
    credential.metadata = serde_json::json!({
        "oauth": MARK,
        "host_id": host_id,
        "account": tokens.session.account(),
        "session": tokens.session,
    });
    vault.set_credential(&credential)?;
    Ok(credential.id)
}

/// What a new sign-in for slot `name` reuses: the computer's host id,
/// and the app registration of the account signed in there before.
#[must_use]
pub fn previous_sign_in(vault: &Vault, name: &str) -> (String, Option<Returning>) {
    let existing = find_plan_credential(vault, name);
    let host_id = existing
        .as_ref()
        .and_then(|c| c.metadata.get("host_id")?.as_str().map(str::to_string))
        .unwrap_or_else(|| format!("urn:uuid:{}", uuid::Uuid::new_v4()));
    let returning = existing.as_ref().and_then(plan_session).map(|s| Returning {
        client_id: s.client_id,
        email: s.email,
    });
    (host_id, returning)
}

/// The client every request to OpenAI for a ChatGPT plan uses: sign-in,
/// renewal, model list and revoke. It names Peko as its user agent.
#[must_use]
/// Its connections take the proxy in force when they are made
/// (`peko_providers::net`), since a token source lives as long as the engine.
pub fn http() -> reqwest::Client {
    peko_providers::net::client_builder()
        .user_agent(chatgpt::USER_AGENT)
        .timeout(Duration::from_secs(20))
        .build()
        .unwrap_or_default()
}

/// One renewal lock per credential, shared by every provider in this
/// process: two runs must not spend the same refresh token. It holds a
/// renewed credential the vault could not store, until it can.
fn renewal_lock(id: &str) -> Arc<tokio::sync::Mutex<Option<Credential>>> {
    type Locks = HashMap<String, Arc<tokio::sync::Mutex<Option<Credential>>>>;
    static LOCKS: OnceLock<Mutex<Locks>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    locks.entry(id.to_string()).or_default().clone()
}

/// Hands out the plan credential's access token, renewing it when it
/// is about to expire.
pub struct PlanTokenSource {
    vault: Arc<Vault>,
    id: String,
    http: reqwest::Client,
}

impl PlanTokenSource {
    #[must_use]
    pub fn new(vault: Arc<Vault>, id: impl Into<String>) -> Self {
        Self {
            vault,
            id: id.into(),
            http: http(),
        }
    }

    fn read(&self) -> Result<(SecretString, PlanSession), String> {
        let credential = self.vault.get_credential(&self.id).ok_or_else(|| {
            format!(
                "the ChatGPT sign-in was removed; {}",
                chatgpt::SIGN_IN_AGAIN
            )
        })?;
        let session = plan_session(&credential)
            .ok_or_else(|| "the credential is no longer a ChatGPT sign-in".to_string())?;
        Ok((credential.material, session))
    }

    /// Store the renewed `credential`. The old refresh token is spent, so
    /// one that cannot be stored now is kept in `unsaved` for the next call.
    fn store(&self, credential: Credential, unsaved: &mut Option<Credential>) {
        if let Err(e) = self.vault.set_credential(&credential) {
            tracing::error!(
                credential = %self.id,
                "could not store the renewed ChatGPT sign-in; it is lost if Peko stops now: {e:#}"
            );
            *unsaved = Some(credential);
        }
    }

    async fn current(&self) -> Result<SecretString, String> {
        let (token, session) = self.read()?;
        if chatgpt::renewal(&session, chatgpt::now_ms()) == Renewal::Fresh {
            return Ok(token);
        }
        let lock = renewal_lock(&self.id);
        let mut unsaved = lock.lock().await;
        // Another run, or another process, may have renewed it meanwhile.
        if let Err(e) = self.vault.reload_unlocked() {
            tracing::debug!("vault re-read before renewal failed: {e:#}");
        }
        let (mut token, mut session) = self.read()?;
        // Renewed here and not stored: the stored refresh token is spent.
        // A later sign-in replaces it.
        if let Some(credential) = unsaved.take() {
            if let Some(newer) =
                plan_session(&credential).filter(|s| s.expires_at_ms > session.expires_at_ms)
            {
                token = credential.material.clone();
                session = newer;
                self.store(credential, &mut unsaved);
            }
        }
        match chatgpt::renewal(&session, chatgpt::now_ms()) {
            Renewal::Fresh => Ok(token),
            Renewal::Wait => Err(format!(
                "the ChatGPT sign-in for {} cannot be renewed yet; try again shortly",
                session.account()
            )),
            Renewal::Renew => match chatgpt::renew(&self.http, &session).await {
                Ok(renewed) => {
                    let mut credential = self
                        .vault
                        .get_credential(&self.id)
                        .ok_or_else(|| "the ChatGPT sign-in was removed".to_string())?;
                    credential.material = renewed.access_token.clone();
                    credential.metadata["session"] =
                        serde_json::to_value(&renewed.session).map_err(|e| e.to_string())?;
                    self.store(credential, &mut unsaved);
                    tracing::info!(credential = %self.id, "renewed ChatGPT plan token");
                    Ok(renewed.access_token)
                }
                // Still usable for a little while: use it and retry the
                // renewal on a later request.
                Err(RenewError::Transient(e)) if session.expires_at_ms > chatgpt::now_ms() => {
                    tracing::warn!(credential = %self.id, "ChatGPT plan renewal failed, token still valid: {e}");
                    Ok(token)
                }
                Err(e) => Err(e.to_string()),
            },
        }
    }
}

impl TokenSource for PlanTokenSource {
    fn token(&self) -> TokenFuture<'_> {
        Box::pin(async move { self.current().await.map_err(CredentialError::Backend) })
    }
}

/// A sign-in waiting for the browser to come back.
pub struct PendingSignIn {
    listener: tokio::net::TcpListener,
    endpoints: chatgpt::Endpoints,
    sign_in: chatgpt::SignIn,
    http: reqwest::Client,
}

impl PendingSignIn {
    /// Discover OpenAI's endpoints and listen for the browser's return
    /// on a free loopback port.
    pub async fn start(host_id: &str, returning: Option<&Returning>) -> Result<Self> {
        let http = http();
        let endpoints = chatgpt::discover(&http).await?;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .context("could not listen for the sign-in reply")?;
        let port = listener.local_addr()?.port();
        let redirect = format!("http://127.0.0.1:{port}/auth/callback");
        let sign_in = chatgpt::SignIn::new(&endpoints, &redirect, host_id, returning);
        Ok(Self {
            listener,
            endpoints,
            sign_in,
            http,
        })
    }

    /// The URL to open in a browser.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.sign_in.url
    }

    /// Wait for the browser to come back to the loopback port, or for
    /// `pasted` to deliver the URL it ended on (a browser on another
    /// computer), then exchange the code for tokens.
    pub async fn finish(
        self,
        mut pasted: tokio::sync::mpsc::Receiver<String>,
    ) -> Result<PlanTokens> {
        let code = tokio::time::timeout(SIGN_IN_TIMEOUT, async {
            loop {
                tokio::select! {
                    accepted = self.listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { continue };
                        let Some(target) = read_request_target(&mut socket).await else { continue };
                        match self.sign_in.callback(&target) {
                            Ok(code) => {
                                reply(&mut socket, 200, &Page::SignedIn).await;
                                break Ok(code);
                            }
                            Err(e) => {
                                // Not this sign-in's reply (a favicon, a stale tab): keep waiting,
                                // unless OpenAI reported a failure for this one.
                                let ours = target.contains(&format!("state={}", self.sign_in.state()));
                                if ours {
                                    reply(&mut socket, 400, &Page::Failed(e.to_string())).await;
                                    break Err(e);
                                }
                                reply(&mut socket, 404, &Page::Elsewhere).await;
                            }
                        }
                    }
                    Some(line) = pasted.recv() => {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        break self.sign_in.callback(line);
                    }
                }
            }
        })
        .await
        .map_err(|_| anyhow!("the sign-in timed out; run the command again"))??;
        let tokens = chatgpt::exchange(&self.http, &self.endpoints, &self.sign_in, &code).await?;
        if !tokens.session.sharing_enabled() {
            bail!(
                "signed in as {}, but sharing your ChatGPT plan was not allowed; sign in again and allow it",
                tokens.session.account()
            );
        }
        Ok(tokens)
    }
}

/// Read an HTTP request's target (`/auth/callback?…`) from `socket`.
async fn read_request_target(socket: &mut tokio::net::TcpStream) -> Option<String> {
    let mut buf = vec![0u8; 8 * 1024];
    let n = tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buf))
        .await
        .ok()?
        .ok()?;
    let head = std::str::from_utf8(&buf[..n]).ok()?;
    let mut parts = head.lines().next()?.split_whitespace();
    (parts.next()? == "GET").then_some(())?;
    parts.next().map(str::to_string)
}

/// What the browser shows when it comes back to the loopback port.
enum Page {
    /// The reply carried a code: the sign-in goes on in Peko.
    SignedIn,
    /// OpenAI reported a failure for this sign-in.
    Failed(String),
    /// Not this sign-in's reply (a stale tab, a favicon).
    Elsewhere,
}

impl Page {
    fn html(&self) -> String {
        let (title, tone, heading, text, next) = match self {
            Page::SignedIn => (
                "Signed in to ChatGPT",
                "ok",
                "You're signed in",
                "Peko is connecting your ChatGPT plan.".to_string(),
                "You can close this tab and go back to Peko.",
            ),
            Page::Failed(why) => (
                "ChatGPT sign-in failed",
                "danger",
                "Sign-in didn't work",
                sentence(why),
                "Go back to Peko and try again.",
            ),
            Page::Elsewhere => (
                "Peko",
                "muted",
                "Nothing to see here",
                "This address isn't waiting for a sign-in.".to_string(),
                "If you were signing in, start again from Peko.",
            ),
        };
        let badge = match tone {
            "ok" => r#"<path d="M7 12.5l3.2 3.2L17 9"/>"#,
            "danger" => r#"<path d="M12 7.5v5.5M12 16.5v.01"/>"#,
            _ => r#"<path d="M8 12h8"/>"#,
        };
        format!(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta name="color-scheme" content="light dark">
<title>{title} · Peko</title>
<style>
:root {{ --bg:#fafafa; --card:#fff; --line:#e4e4e4; --fg:#0a0a0a; --muted:#5f5f5f; --subtle:#8a8a8a;
  --ok:#17845e; --danger:#c8344f;
  --leaf-back:#b7dd6b; --leaf-front:#008880; }}
@media (prefers-color-scheme: dark) {{ :root {{ --bg:#17181b; --card:#1d1e22; --line:#2e2f35; --fg:#f5f5f5;
  --muted:#a3a3a3; --subtle:#868686; --ok:#34d399; --danger:#fb7185;
  --leaf-back:#4eb8af; --leaf-front:#fff; }} }}
* {{ box-sizing:border-box; }}
html, body {{ height:100%; margin:0; }}
body {{ display:flex; flex-direction:column; align-items:center; justify-content:center; gap:20px; padding:24px;
  background:var(--bg); color:var(--fg);
  font:15px/1.55 "Inter Variable", Inter, ui-sans-serif, system-ui, -apple-system, "Segoe UI", Roboto, sans-serif;
  -webkit-font-smoothing:antialiased; }}
main {{ width:100%; max-width:400px; padding:40px 32px 32px; text-align:center; background:var(--card);
  border:1px solid var(--line); border-radius:16px; box-shadow:0 16px 40px -24px rgb(0 0 0/.35);
  animation:rise .4s cubic-bezier(.22,1,.36,1) both; }}
.mark {{ position:relative; width:64px; height:64px; margin:0 auto 20px; }}
.mark > svg {{ width:64px; height:64px; }}
.badge {{ position:absolute; right:-8px; bottom:-6px; width:28px; height:28px; border-radius:50%;
  display:grid; place-items:center; border:3px solid var(--card); }}
.badge svg {{ width:16px; height:16px; fill:none; stroke:currentColor; stroke-width:2.4; stroke-linecap:round; stroke-linejoin:round; }}
.ok {{ background:var(--ok); color:var(--card); }}
.danger {{ background:var(--danger); color:var(--card); }}
.muted {{ background:var(--subtle); color:var(--card); }}
h1 {{ margin:0 0 8px; font-size:20px; line-height:1.3; font-weight:600; letter-spacing:-.01em; }}
p {{ margin:0; color:var(--muted); }}
.next {{ margin-top:20px; padding-top:16px; border-top:1px solid var(--line); font-size:13px; color:var(--subtle); }}
footer {{ font-size:12px; color:var(--subtle); letter-spacing:.02em; }}
@keyframes rise {{ from {{ opacity:0; transform:translateY(8px); }} to {{ opacity:1; transform:none; }} }}
@media (prefers-reduced-motion: reduce) {{ main {{ animation:none; }} }}
</style>
</head>
<body>
<main>
  <div class="mark">
    <svg viewBox="14.44 16.84 65.68 73.18" aria-hidden="true">
      <path fill="var(--leaf-back)" d="M55.54 39.29L53.72 37.19L52.44 35.84L51.41 34.80L48.90 32.45L46.17 30.10L43.65 28.08L40.53 25.77L37.21 23.48L33.66 21.19L31.00 19.56L28.22 17.94L26.89 17.19L26.24 16.95L25.78 16.87L25.32 16.84L24.62 16.92L24.18 17.05L23.75 17.24L23.17 17.62L22.68 18.11L22.40 18.49L22.10 19.12L20.56 23.36L19.38 26.89L18.49 29.78L17.54 33.14L16.85 35.87L16.23 38.57L15.71 41.18L15.28 43.74L14.94 46.23L14.68 48.66L14.52 51.03L14.44 53.34L14.46 55.59L14.58 57.78L14.78 59.88L15.08 61.95L15.48 63.96L15.98 65.91L16.46 67.47L17.15 69.30L17.91 71.03L18.79 72.73L19.60 74.08L20.64 75.61L21.59 76.84L22.81 78.24L24.15 79.58L25.32 80.63L26.83 81.83L28.43 82.94L30.11 83.97L31.49 84.71L32.48 85.19L32.92 85.34L33.37 85.42L34.06 85.43L34.52 85.37L34.96 85.24L35.38 85.06L35.78 84.82L36.14 84.54L36.46 84.20L36.85 83.64L37.04 83.22L37.18 82.78L37.28 82.10L37.27 81.64L37.20 81.18L36.81 79.74L36.49 78.34L36.25 77.07L36.09 76.01L35.94 74.59L35.87 73.37L35.84 72.09L35.88 70.86L35.97 69.59L36.09 68.52L36.29 67.29L36.51 66.23L36.76 65.18L37.12 63.96L37.47 62.94L37.93 61.78L38.45 60.61L39.10 59.33L39.81 58.09L40.58 56.88L41.40 55.71L42.28 54.58L43.21 53.49L44.28 52.35L45.30 51.34L46.36 50.37L47.46 49.43L48.82 48.36L50.08 47.44L51.62 46.40L53.15 45.44L54.78 44.48L55.31 44.05L55.62 43.72L55.98 43.15L56.24 42.52L56.33 42.08L56.37 41.40L56.27 40.73L56.14 40.29L55.84 39.69Z"/>
      <path fill="var(--leaf-front)" d="M48.08 88.14L48.50 88.69L48.83 89.00L49.21 89.27L49.82 89.58L50.27 89.71L50.72 89.79L53.02 89.96L54.59 90.02L55.86 90.01L57.36 89.96L58.58 89.86L60.01 89.69L61.18 89.50L62.54 89.21L63.62 88.93L64.68 88.60L65.49 88.31L66.46 87.91L67.24 87.56L68.15 87.09L68.89 86.67L69.75 86.12L70.40 85.66L71.69 84.64L72.44 83.95L73.04 83.35L73.58 82.76L74.24 81.98L74.75 81.30L75.35 80.45L76.33 78.81L77.20 77.06L77.94 75.21L78.57 73.26L79.09 71.22L79.51 69.05L79.84 66.52L80.03 64.15L80.10 62.44L80.12 60.66L80.09 58.83L80.01 56.94L79.89 55.01L79.71 53.02L79.49 50.98L79.21 48.89L78.85 46.53L78.63 45.87L78.42 45.46L78.15 45.09L77.66 44.60L77.29 44.33L76.67 44.02L76.23 43.89L75.78 43.81L75.31 43.80L74.63 43.89L73.17 44.33L71.13 45.00L69.18 45.68L67.29 46.39L65.48 47.11L63.73 47.85L62.04 48.62L60.42 49.41L59.16 50.07L57.08 51.25L55.13 52.47L53.31 53.74L51.62 55.07L50.07 56.46L48.66 57.90L47.38 59.41L46.28 60.95L45.41 62.38L44.67 63.82L44.27 64.76L43.99 65.51L43.51 67.03L43.17 68.59L42.94 70.22L42.85 71.82L42.89 73.67L43.06 75.31L43.36 76.99L43.83 78.88L44.37 80.58L45.12 82.49L45.90 84.20L46.91 86.15Z"/>
    </svg>
    <span class="badge {tone}"><svg viewBox="0 0 24 24" aria-hidden="true">{badge}</svg></span>
  </div>
  <h1>{heading}</h1>
  <p>{text}</p>
  <p class="next">{next}</p>
</main>
<footer>Peko · ChatGPT plan</footer>
</body>
</html>"#,
            text = escape(&text),
        )
    }
}

/// `why` as a sentence: capitalized, with a full stop.
fn sentence(why: &str) -> String {
    let why = why.trim().trim_end_matches('.');
    let mut chars = why.chars();
    match chars.next() {
        Some(first) => format!("{}{}.", first.to_uppercase(), chars.as_str()),
        None => "The sign-in didn't finish.".to_string(),
    }
}

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

async fn reply(socket: &mut tokio::net::TcpStream, status: u16, page: &Page) {
    let body = page.html();
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: text/html; charset=utf-8\r\ncache-control: no-store\r\nreferrer-policy: no-referrer\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
}

/// A sign-in the engine runs for a client (Peko Chat), by flow id.
#[derive(Debug, Clone, PartialEq)]
pub enum FlowState {
    /// Waiting for the browser or a pasted address.
    Waiting,
    /// Signed in and stored.
    Done(SignedIn),
    /// Failed, with a message for people.
    Failed(String),
    /// Cancelled, or not known (ended long ago, or the engine restarted).
    Gone,
}

/// What a finished sign-in stored.
#[derive(Debug, Clone, PartialEq)]
pub struct SignedIn {
    pub credential_id: String,
    pub account: String,
    /// The plan's models; empty when the list could not be read.
    pub models: Vec<chatgpt::PlanModel>,
}

struct Flow {
    pasted: tokio::sync::mpsc::Sender<String>,
    state: Arc<Mutex<FlowState>>,
    task: tokio::task::AbortHandle,
    started: std::time::Instant,
}

/// How long a finished sign-in's result is kept for a client to read.
const FLOW_KEPT: Duration = Duration::from_mins(40);

/// The sign-ins the engine is running for clients. One at a time: a new
/// one cancels any still waiting.
#[derive(Default)]
pub struct SignInFlows {
    flows: Mutex<HashMap<String, Flow>>,
}

/// The engine's sign-in flows.
pub fn sign_in_flows() -> &'static SignInFlows {
    static FLOWS: OnceLock<SignInFlows> = OnceLock::new();
    FLOWS.get_or_init(SignInFlows::default)
}

impl SignInFlows {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Flow>> {
        self.flows
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Start a sign-in that stores into `vault` slot `name`. Returns
    /// `(flow_id, url)`; the browser should open `url`.
    pub async fn start(&self, vault: Arc<Vault>, name: &str) -> Result<(String, String)> {
        let (host_id, returning) = previous_sign_in(&vault, name);
        let pending = PendingSignIn::start(&host_id, returning.as_ref()).await?;
        let url = pending.url().to_string();
        let flow_id = uuid::Uuid::new_v4().to_string();
        let (pasted, rx) = tokio::sync::mpsc::channel(4);
        let state = Arc::new(Mutex::new(FlowState::Waiting));
        let result = state.clone();
        let name = name.to_string();
        let task = tokio::spawn(async move {
            let outcome = async {
                let tokens = pending.finish(rx).await?;
                let credential_id = store_plan(&vault, &name, &tokens, &host_id)
                    .context("could not store the ChatGPT sign-in")?;
                let mut models = chatgpt::list_models(&http(), tokens.access_token.expose_secret())
                    .await
                    .unwrap_or_default();
                // Tests never ask models.dev.
                let source =
                    peko_providers::discovery::suggestions_source().filter(|_| !cfg!(test));
                if let Some(source) = source {
                    if let Some(catalog) = peko_providers::discovery::suggestions(&source).await {
                        for m in &mut models {
                            m.details.suggested = catalog.suggest(chatgpt::API_BASE_URL, &m.slug);
                        }
                    }
                }
                anyhow::Ok(SignedIn {
                    credential_id,
                    account: tokens.session.account().to_string(),
                    models,
                })
            }
            .await;
            let state = match outcome {
                Ok(signed_in) => FlowState::Done(signed_in),
                Err(e) => FlowState::Failed(format!("{e:#}")),
            };
            *result
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = state;
        })
        .abort_handle();
        let mut flows = self.lock();
        flows.retain(|_, flow| {
            let waiting = matches!(
                *flow
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
                FlowState::Waiting
            );
            if waiting {
                flow.task.abort();
            }
            !waiting && flow.started.elapsed() < FLOW_KEPT
        });
        flows.insert(
            flow_id.clone(),
            Flow {
                pasted,
                state,
                task,
                started: std::time::Instant::now(),
            },
        );
        Ok((flow_id, url))
    }

    /// Where the sign-in `flow_id` stands. `pasted` hands a waiting one
    /// the address a browser on another computer ended on.
    pub fn status(&self, flow_id: &str, pasted: Option<String>) -> FlowState {
        let flows = self.lock();
        let Some(flow) = flows.get(flow_id) else {
            return FlowState::Gone;
        };
        let state = flow
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        if let (FlowState::Waiting, Some(pasted)) = (&state, pasted) {
            let _ = flow.pasted.try_send(pasted);
        }
        state
    }

    /// Stop waiting for the sign-in `flow_id`.
    pub fn cancel(&self, flow_id: &str) -> FlowState {
        if let Some(flow) = self.lock().remove(flow_id) {
            flow.task.abort();
        }
        FlowState::Gone
    }
}

/// Sign the plan credential `id` out: revoke its refresh token with
/// OpenAI (best effort). The caller deletes the credential.
pub async fn revoke(credential: &Credential) -> bool {
    match plan_session(credential) {
        Some(session) => chatgpt::revoke(&http(), &session).await,
        None => false,
    }
}

/// The access token of a credential for an immediate call (listing
/// models right after sign-in).
#[must_use]
pub fn access_token(credential: &Credential) -> &str {
    credential.material.expose_secret()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(access: &str, refresh: &str, expires_in_ms: i64, token_endpoint: &str) -> PlanTokens {
        PlanTokens {
            access_token: SecretString::from(access.to_string()),
            session: PlanSession {
                client_id: "oaiapp_1".into(),
                refresh_token: Some(refresh.into()),
                expires_at_ms: chatgpt::now_ms() + expires_in_ms,
                earliest_refresh_at_ms: None,
                scopes: vec![chatgpt::SHARING_SCOPE.into()],
                subject: "user-1".into(),
                email: Some("a@example.com".into()),
                token_endpoint: token_endpoint.into(),
                revocation_endpoint: None,
            },
        }
    }

    #[test]
    fn the_browser_page_says_how_the_sign_in_went() {
        let done = Page::SignedIn.html();
        assert!(done.contains("You're signed in"));
        assert!(done.contains("close this tab"));

        let failed = Page::Failed("chatGPT sign-in failed: <b>&nope</b>".into()).html();
        assert!(failed.contains("Sign-in didn't work"));
        assert!(failed.contains("ChatGPT sign-in failed: &lt;b&gt;&amp;nope&lt;/b&gt;."));
        assert!(!failed.contains("<b>"));
    }

    fn vault() -> (tempfile::TempDir, Arc<Vault>) {
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(Vault::for_test(dir.path(), "test-passphrase"));
        (dir, vault)
    }

    /// Answer every request on a local port with `body`, counting them.
    async fn token_server(body: String) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = hits.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mut buf = vec![0u8; 16 * 1024];
                let _ = socket.read(&mut buf).await;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(reply.as_bytes()).await;
            }
        });
        (url, hits)
    }

    #[tokio::test]
    async fn requests_name_peko_as_their_user_agent() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 16 * 1024];
            let n = socket.read(&mut buf).await.unwrap();
            let _ = socket
                .write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n")
                .await;
            String::from_utf8_lossy(&buf[..n]).to_lowercase()
        });
        http().get(&url).send().await.unwrap();
        let request = server.await.unwrap();
        let expected = format!("user-agent: peko/{}\r\n", env!("CARGO_PKG_VERSION"));
        assert!(request.contains(&expected), "{request}");
    }

    #[test]
    fn a_stored_plan_is_found_again_and_keeps_its_id() {
        let (_dir, vault) = vault();
        let first = store_plan(
            &vault,
            "chatgpt",
            &tokens("at-1", "rt-1", 3_600_000, ""),
            "urn:uuid:h",
        )
        .unwrap();
        let again = store_plan(
            &vault,
            "chatgpt",
            &tokens("at-2", "rt-2", 3_600_000, ""),
            "urn:uuid:h",
        )
        .unwrap();
        assert_eq!(first, again);
        let credential = vault.get_credential(&first).unwrap();
        assert!(is_plan_credential(&credential));
        assert_eq!(access_token(&credential), "at-2");
        let (host, returning) = previous_sign_in(&vault, "chatgpt");
        assert_eq!(host, "urn:uuid:h");
        assert_eq!(returning.unwrap().client_id, "oaiapp_1");
        // An ordinary API key is not a plan.
        let key = Credential::now(
            "llm",
            "openai",
            CredentialKind::ApiKey,
            SecretString::from("sk-x".to_string()),
        );
        assert!(!is_plan_credential(&key));
    }

    #[test]
    fn shown_metadata_hides_refresh_and_id_tokens() {
        let shown = shown_metadata(&serde_json::json!({
            "oauth": MARK,
            "session": {"refresh_token": "rt-1", "client_id": "oaiapp_1", "nested": [{"id_token": "x"}]}
        }));
        let text = shown.to_string();
        assert!(!text.contains("rt-1") && !text.contains("\"x\""), "{text}");
        assert!(text.contains("oaiapp_1"));
    }

    #[tokio::test]
    async fn a_fresh_token_is_used_without_renewing() {
        let (_dir, vault) = vault();
        let (url, hits) = token_server("{}".into()).await;
        let id = store_plan(
            &vault,
            "chatgpt",
            &tokens("at-1", "rt-1", 3_600_000, &url),
            "h",
        )
        .unwrap();
        let token = PlanTokenSource::new(vault, id).token().await.unwrap();
        assert_eq!(token.expose_secret(), "at-1");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn concurrent_requests_renew_an_expiring_token_once_and_store_it() {
        let (_dir, vault) = vault();
        let (url, hits) = token_server(
            serde_json::json!({
                "access_token": "at-2", "refresh_token": "rt-2", "token_type": "Bearer",
                "expires_in": 3600, "scope": chatgpt::SHARING_SCOPE
            })
            .to_string(),
        )
        .await;
        let id = store_plan(
            &vault,
            "chatgpt",
            &tokens("at-1", "rt-1", 10_000, &url),
            "h",
        )
        .unwrap();
        let a = PlanTokenSource::new(vault.clone(), id.clone());
        let b = PlanTokenSource::new(vault.clone(), id.clone());
        let (ta, tb) = tokio::join!(a.token(), b.token());
        assert_eq!(ta.unwrap().expose_secret(), "at-2");
        assert_eq!(tb.unwrap().expose_secret(), "at-2");
        assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
        let stored = plan_session(&vault.get_credential(&id).unwrap()).unwrap();
        assert_eq!(stored.refresh_token.as_deref(), Some("rt-2"));
    }

    #[tokio::test]
    async fn an_ended_sign_in_says_to_sign_in_again() {
        let (_dir, vault) = vault();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 4096];
            let _ = socket.read(&mut buf).await;
            let body = r#"{"error":"invalid_grant"}"#;
            let _ = socket
                .write_all(
                    format!(
                        "HTTP/1.1 400 X\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await;
        });
        let id = store_plan(&vault, "chatgpt", &tokens("at-1", "rt-1", -1, &url), "h").unwrap();
        let err = PlanTokenSource::new(vault, id).token().await.unwrap_err();
        assert!(
            err.to_string().contains("peko credential login chatgpt"),
            "{err}"
        );
    }

    /// A model whose credential is a plan is built with the renewing
    /// token source; one with an API key is not.
    #[tokio::test]
    async fn the_resolver_builds_plan_models_on_the_token_source() {
        use peko_providers::{ApiFormat, LlmResolver, ModelCatalog, ModelConfig};
        let (dir, vault) = vault();
        let plan = store_plan(
            &vault,
            "chatgpt",
            &tokens("at-1", "rt-1", 3_600_000, ""),
            "h",
        )
        .unwrap();
        let key = Credential::now(
            "llm",
            "openai",
            CredentialKind::ApiKey,
            SecretString::from("sk-x".to_string()),
        );
        vault.set_credential(&key).unwrap();
        let catalog = ModelCatalog::load_or_init(&dir.path().join("models.toml"))
            .await
            .unwrap();
        let resolver = LlmResolver::new(
            catalog,
            Arc::new(peko_providers::InMemorySecretStore::default()),
        )
        .with_credential_provider(Arc::new(
            crate::common::vault_credential_provider::VaultCredentialProvider::new(vault),
        ));
        let mut config = ModelConfig::new(
            "gpt-plan",
            ApiFormat::OpenAiResponses,
            chatgpt::API_BASE_URL,
            "gpt-5.5",
        );
        config.credential_id = Some(plan);
        assert!(resolver.token_source(&config).is_some());
        assert!(resolver.build_provider(&config).await.is_ok());
        config.credential_id = Some(key.id);
        assert!(resolver.token_source(&config).is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_renewal_that_is_not_stored_is_not_lost() {
        use std::os::unix::fs::PermissionsExt as _;
        let (dir, vault) = vault();
        // Each refresh token works once.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let mut used = std::collections::HashSet::new();
            while let Ok((mut socket, _)) = listener.accept().await {
                let mut buf = vec![0u8; 16 * 1024];
                let n = socket.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let rt = if req.contains("rt-1") { "rt-1" } else { "rt-2" };
                let (code, body) = if used.insert(rt) {
                    (200, serde_json::json!({"access_token": "at-2", "refresh_token": "rt-2",
                        "token_type": "Bearer", "expires_in": 3600, "scope": chatgpt::SHARING_SCOPE}).to_string())
                } else {
                    (400, r#"{"error":"invalid_grant"}"#.to_string())
                };
                let _ = socket.write_all(format!("HTTP/1.1 {code} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            }
        });
        let id = store_plan(
            &vault,
            "chatgpt",
            &tokens("at-1", "rt-1", 10_000, &url),
            "h",
        )
        .unwrap();
        let source = PlanTokenSource::new(vault.clone(), id.clone());
        let mode =
            |m| std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o500);
        let first = source.token().await.map(|t| t.expose_secret().to_string());
        assert_eq!(first.unwrap(), "at-2");
        mode(0o700);
        let second = source.token().await.map(|t| t.expose_secret().to_string());
        let stored = plan_session(&vault.get_credential(&id).unwrap()).unwrap();
        assert_eq!(second.unwrap(), "at-2");
        assert_eq!(stored.refresh_token.as_deref(), Some("rt-2"));
    }
}
