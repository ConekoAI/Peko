//! One signed call to PekoHub as this computer's person (ADR-156 D1).
//!
//! PekoHub's posts and deals (Hub ADR-015) take a write from a website
//! session, an `account` token, or a computer's `PekoRuntime` proof while
//! that computer is on its person's signed device list (ADR-111), exactly
//! as `POST /v1/seeds` does ([`super::seed_publish`]). This module sends
//! one such call: any method, a path, a query and a JSON body, signed
//! with the runtime's key for the path it is sent to.
//!
//! What may be called is not decided here: the `Hub` tool holds the list
//! of paths (`tools/builtin/hub.rs`).

use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::common::paths::PathResolver;
use crate::tunnel::hub_directory::HubAgentDirectoryClient;
use crate::tunnel::registration::linked_account;

/// How long one call may take.
const TIMEOUT: Duration = Duration::from_secs(30);

/// How long the call to `path` may take. PekoHub reads and checks every file
/// of a page release before it answers a commit or a restore (ADR-162).
fn time_limit(path: &str) -> Duration {
    let release =
        path.starts_with("/v1/pages/") && (path.ends_with("/commit") || path.ends_with("/restore"));
    if release {
        Duration::from_secs(90)
    } else {
        TIMEOUT
    }
}

/// The most bytes of an answer that are read at all.
const MAX_READ_BYTES: usize = 4 * 1024 * 1024;

/// The methods a call may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

impl Method {
    /// `GET`, `POST`, `PATCH` or `DELETE`, in any case.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "GET" => Some(Self::Get),
            "POST" => Some(Self::Post),
            "PATCH" => Some(Self::Patch),
            "DELETE" => Some(Self::Delete),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    fn reqwest(self) -> reqwest::Method {
        match self {
            Self::Get => reqwest::Method::GET,
            Self::Post => reqwest::Method::POST,
            Self::Patch => reqwest::Method::PATCH,
            Self::Delete => reqwest::Method::DELETE,
        }
    }
}

/// What PekoHub answered.
#[derive(Debug, Clone, PartialEq)]
pub struct HubAnswer {
    /// The HTTP status.
    pub status: u16,
    /// The answer's bytes as text (at most [`MAX_READ_BYTES`]).
    pub text: String,
}

impl HubAnswer {
    /// PekoHub's own sentence for a refusal, where it gave one, with
    /// runtime tags defused.
    #[must_use]
    pub fn said(&self) -> Option<String> {
        let body: Value = serde_json::from_str(&self.text).ok()?;
        let said = body["error"]
            .as_str()
            .or_else(|| body["message"].as_str())?;
        Some(peko_tools_core::neutralize_runtime_tags(said))
    }
}

/// What a call needs of this computer: where it is signed in, and its key.
pub struct HubCaller {
    resolver: PathResolver,
    runtime_did: String,
    key: Arc<ed25519_dalek::SigningKey>,
}

impl HubCaller {
    #[must_use]
    pub fn new(
        resolver: PathResolver,
        runtime_did: String,
        key: Arc<ed25519_dalek::SigningKey>,
    ) -> Self {
        Self {
            resolver,
            runtime_did,
            key,
        }
    }

    /// Bind an approved release to both the account and its Hub.
    pub(crate) async fn page_destination(&self) -> Result<(String, String)> {
        let account = linked_account(&self.resolver)
            .await
            .context("Sign in to PekoHub first")?;
        let credential =
            crate::tunnel::PekoHubCredential::from_file(&self.resolver.pekohub_config())?;
        let origin = crate::tunnel::hub_origin(&credential.url).context("Missing Hub origin")?;
        Ok((origin, account.id))
    }

    /// Send one call to the PekoHub this computer is signed in to.
    ///
    /// # Errors
    /// A sentence when this computer is not signed in, or PekoHub could
    /// not be reached. A refusal by PekoHub is not an error: it is the
    /// answer.
    pub async fn call(
        &self,
        method: Method,
        path: &str,
        query: &[(String, String)],
        body: Option<&Value>,
    ) -> Result<HubAnswer> {
        self.call_at(None, method, path, query, body).await
    }

    /// Bind a community opt-in to the origin that was approved, even
    /// when the local registration changes while a turn is running.
    pub(crate) async fn call_at(
        &self,
        expected: Option<&str>,
        method: Method,
        path: &str,
        query: &[(String, String)],
        body: Option<&Value>,
    ) -> Result<HubAnswer> {
        anyhow::ensure!(
            linked_account(&self.resolver).await.is_some(),
            "this computer is not signed in to PekoHub, so there is no one to act as there. \
             Your owner signs in in Peko Chat, or with `peko auth login`"
        );
        let credential =
            crate::tunnel::PekoHubCredential::from_file(&self.resolver.pekohub_config())
                .context("this computer is not signed in to PekoHub")?;
        let origin =
            crate::tunnel::hub_origin(&credential.url).context("the sign-in names no PekoHub")?;
        anyhow::ensure!(
            expected.is_none_or(|hub| hub == origin),
            "PekoHub registration changed"
        );
        send(
            &origin,
            &self.runtime_did,
            &self.key,
            method,
            path,
            query,
            body,
        )
        .await
    }
}

/// `method path?query` at `origin`, signed as the runtime `runtime_did`
/// for the path as it is sent (PekoHub compares the proof's `path` with
/// the request's path, without its query).
pub(crate) async fn send(
    origin: &str,
    runtime_did: &str,
    key: &ed25519_dalek::SigningKey,
    method: Method,
    path: &str,
    query: &[(String, String)],
    body: Option<&Value>,
) -> Result<HubAnswer> {
    let mut url = reqwest::Url::parse(&format!("{origin}{path}"))
        .with_context(|| format!("`{path}` is not a path"))?;
    if !query.is_empty() {
        url.query_pairs_mut().extend_pairs(query);
    }
    // The path as the request line carries it (percent-encoded).
    let proof = HubAgentDirectoryClient::directory_proof(runtime_did, key, url.path())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let client = reqwest::Client::builder()
        .timeout(time_limit(path))
        .build()
        .context("could not make an HTTP client")?;
    let mut request = client
        .request(method.reqwest(), url)
        .header("authorization", format!("PekoRuntime {proof}"));
    if let Some(body) = body {
        request = request.json(body);
    }
    let mut response = request
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("could not reach PekoHub at {origin}: {}", plain(&e)))?;
    let status = response.status().as_u16();
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| anyhow::anyhow!("PekoHub's answer stopped part way: {}", plain(&e)))?
    {
        let room = MAX_READ_BYTES.saturating_sub(bytes.len());
        bytes.extend_from_slice(&chunk[..chunk.len().min(room)]);
        if bytes.len() >= MAX_READ_BYTES {
            break;
        }
    }
    Ok(HubAnswer {
        status,
        text: String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// A transport error in a few words, without the URL.
fn plain(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "it did not answer in time"
    } else if error.is_connect() {
        "no connection"
    } else {
        "the request failed"
    }
}

static CALLER: OnceLock<RwLock<Option<Arc<HubCaller>>>> = OnceLock::new();

fn slot() -> &'static RwLock<Option<Arc<HubCaller>>> {
    CALLER.get_or_init(|| RwLock::new(None))
}

/// Install this engine's caller (the daemon, at start).
pub fn install(caller: Arc<HubCaller>) {
    *slot().write().unwrap_or_else(|e| e.into_inner()) = Some(caller);
}

/// The installed caller; none in command-line one-shots and most tests.
#[must_use]
pub fn caller() -> Option<Arc<HubCaller>> {
    slot().read().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A PekoHub that answers each connection with the next of `answers`
    /// (`(status line, JSON body)`) and returns the requests it got.
    pub(crate) async fn fake_hub(
        answers: Vec<(&'static str, String)>,
    ) -> (String, tokio::task::JoinHandle<Vec<String>>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for (status, body) in answers {
                let answer = format!(
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let n = socket.read(&mut buffer).await.unwrap();
                    request.extend_from_slice(&buffer[..n]);
                    let text = String::from_utf8_lossy(&request).to_string();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length: ")
                                    .map(str::to_string)
                            })
                            .and_then(|l| l.trim().parse::<usize>().ok())
                            .unwrap_or(0);
                        if body.len() >= length {
                            break;
                        }
                    }
                    if n == 0 {
                        break;
                    }
                }
                requests.push(String::from_utf8_lossy(&request).to_string());
                socket.write_all(answer.as_bytes()).await.unwrap();
            }
            requests
        });
        (origin, server)
    }

    /// The `path` claim of the proof a request carried, and its subject.
    pub(crate) fn proof_claims(request: &str) -> Value {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
        let proof = request
            .lines()
            .find_map(|l| l.strip_prefix("authorization: PekoRuntime "))
            .expect("signed");
        serde_json::from_slice(
            &URL_SAFE_NO_PAD
                .decode(proof.trim().split('.').nth(1).unwrap())
                .unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn only_the_calls_that_check_a_whole_release_wait_longer() {
        for path in ["/v1/posts", "/v1/pages", "/v1/pages/a/versions"] {
            assert_eq!(time_limit(path), TIMEOUT, "{path}");
        }
        for path in [
            "/v1/pages/a/versions/b/commit",
            "/v1/pages/a/versions/b/restore",
        ] {
            assert!(time_limit(path) > TIMEOUT, "{path}");
        }
    }

    /// A call is signed as this runtime for the path it is sent to (not
    /// its query), carries its body, and PekoHub's refusal comes back as
    /// the answer.
    #[tokio::test]
    async fn a_call_is_signed_for_its_path_and_a_refusal_is_the_answer() {
        let (origin, server) = fake_hub(vec![
            ("200 OK", r#"{"posts":[]}"#.to_string()),
            ("201 Created", r#"{"id":"p_1"}"#.to_string()),
            (
                "403 Forbidden",
                r#"{"error":"This computer is not on your device list yet"}"#.to_string(),
            ),
        ])
        .await;
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let query = vec![
            ("q".to_string(), "logo design".to_string()),
            ("kind".to_string(), "offer".to_string()),
        ];
        let listed = send(
            &origin,
            "did:key:zrt",
            &key,
            Method::Get,
            "/v1/posts",
            &query,
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            (listed.status, listed.text.as_str()),
            (200, r#"{"posts":[]}"#)
        );
        let body = serde_json::json!({"kind": "request", "title": "A logo", "body": "…"});
        let made = send(
            &origin,
            "did:key:zrt",
            &key,
            Method::Post,
            "/v1/posts/p_9/replies",
            &[],
            Some(&body),
        )
        .await
        .unwrap();
        assert_eq!(made.status, 201);
        let refused = send(
            &origin,
            "did:key:zrt",
            &key,
            Method::Delete,
            "/v1/posts/p_9",
            &[],
            None,
        )
        .await
        .unwrap();
        assert_eq!(refused.status, 403);
        assert!(refused.text.contains("not on your device list"));

        let requests = server.await.unwrap();
        assert!(
            requests[0].starts_with("GET /v1/posts?q=logo+design&kind=offer HTTP/1.1"),
            "{}",
            requests[0]
        );
        let claims = proof_claims(&requests[0]);
        assert_eq!(claims["sub"], "did:key:zrt");
        assert_eq!(claims["aud"], "peko-directory-v1");
        assert_eq!(claims["path"], "/v1/posts", "the query is not signed");
        assert!(requests[1].starts_with("POST /v1/posts/p_9/replies HTTP/1.1"));
        assert_eq!(proof_claims(&requests[1])["path"], "/v1/posts/p_9/replies");
        assert!(
            requests[1].contains(r#""title":"A logo""#),
            "{}",
            requests[1]
        );
        assert!(requests[2].starts_with("DELETE /v1/posts/p_9 HTTP/1.1"));
        assert_eq!(proof_claims(&requests[2])["path"], "/v1/posts/p_9");
    }

    #[tokio::test]
    async fn an_unreachable_hub_is_a_sentence() {
        // A port nothing listens on.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let key = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let error = send(
            &origin,
            "did:key:zrt",
            &key,
            Method::Get,
            "/v1/topics",
            &[],
            None,
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(
            error.starts_with("could not reach PekoHub at http://127.0.0.1:"),
            "{error}"
        );
    }

    #[test]
    fn methods_parse_in_any_case_and_nothing_else_does() {
        assert_eq!(Method::parse("get"), Some(Method::Get));
        assert_eq!(Method::parse(" Patch "), Some(Method::Patch));
        assert_eq!(Method::parse("PUT"), None);
        assert_eq!(Method::parse("HEAD"), None);
        assert_eq!(Method::Delete.as_str(), "DELETE");
    }
}
