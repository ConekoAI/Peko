//! HTTP client for PekoHub's public peko lookup.
//!
//! It returns raw `serde_json::Value` so that the command layer can map
//! it into frontend-facing structs, keeping the client thin.

const DEFAULT_BASE_URL: &str = "https://pekohub.ai/api";

/// Path helpers factored out so unit tests can pin the hub URL
/// contract without standing up a mock HTTP server.
fn public_peko_url(base_url: &str, owner: &str, name: &str) -> String {
    format!("{}/v1/public/pekos/{}/{}", base_url, owner, name)
}

/// URL-encode a single query-string value. Avoids pulling a
/// different crate just for this one helper.
fn urlencode(value: &str) -> String {
    urlencoding::encode(value).into_owned()
}

/// Thin wrapper around `reqwest` for PekoHub API calls.
pub struct PekohubClient {
    http: reqwest::Client,
    base_url: String,
}

impl PekohubClient {
    pub fn new() -> Self {
        Self {
            http: reqwest::Client::new(),
            base_url: DEFAULT_BASE_URL.to_string(),
        }
    }

    /// Override the base URL (useful for testing / self-hosted hubs).
    pub fn with_base_url(mut self, url: String) -> Self {
        self.base_url = url.trim_end_matches('/').to_string();
        self
    }

    /// Resolve a public (or unlisted) principal by `${owner}/${name}`
    /// against the hub's anonymous `/v1/public/pekos/:owner/:pekoName`
    /// endpoint (renamed from the retired `/v1/public/principals/*`
    /// surface — the old paths 404 with no aliases). Returns the
    /// `liveInstance` envelope verbatim so the caller can decide
    /// which fields to persist. `invite_token` is forwarded as a
    /// query string (?token=...) for share-with-URL flows; PR #11
    /// surfaces the token in the wide UI.
    ///
    /// The endpoint is anonymous by contract — we never attach the
    /// OAuth token here so a user's anonymous share-link round-trip
    /// works without requiring them to be signed in.
    pub async fn get_public_principal(
        &self,
        owner: &str,
        name: &str,
        invite_token: Option<&str>,
    ) -> Result<serde_json::Value, String> {
        let mut url = public_peko_url(&self.base_url, owner, name);
        if let Some(token) = invite_token {
            url.push_str(&format!("?token={}", urlencode(token)));
        }
        let resp = self
            .http
            .get(&url)
            .send()
            .await
            .map_err(|e| format!("Couldn't look up the public peko: {e}"))?;
        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err("peko not found".to_string());
        }
        if !resp.status().is_success() {
            return Err(format!("pekohub error: {}", resp.status()));
        }
        resp.json().await.map_err(|e| e.to_string())
    }
}

impl Default for PekohubClient {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pin: the public lookup moved to `/v1/public/pekos/{owner}/{pekoName}`
    /// (pekohub ADR-005); the retired `/v1/public/principals/*` paths
    /// 404 with no aliases.
    #[test]
    fn public_peko_url_uses_new_path() {
        let url = public_peko_url("https://pekohub.org/api", "alice", "coding-assistant");
        assert_eq!(
            url,
            "https://pekohub.org/api/v1/public/pekos/alice/coding-assistant"
        );
        assert!(!url.contains("/public/principals/"));
    }
}
