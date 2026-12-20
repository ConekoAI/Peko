//! Hub HTTP calls the webview can't make itself.
//!
//! The webview's content security policy (`tauri.conf.json`) allows no
//! outside hosts, so a `fetch()` to a hub fails in a built app. These
//! commands make the few hub calls the frontend needs. They are a fixed
//! set — the OAuth token endpoint, five named resources, one seed's text, the account
//! (with its picture) and its notifications — not a general proxy, which would undo what
//! the policy protects. Each returns
//! the hub's status and body as they came, so the frontend keeps its own
//! handling of both.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::state::AppState;

const TIMEOUT: Duration = Duration::from_secs(20);

/// A hub's answer: its HTTP status and body text.
#[derive(Debug, Serialize)]
pub struct HubResponse {
    pub status: u16,
    pub body: String,
}

/// The hub resources the frontend reads.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum HubResource {
    /// `GET /v1/runtimes`: the signed-in account's runtimes.
    Runtimes,
    /// `GET /v1/me/accessible-pekos`: pekos the account can reach.
    AccessiblePekos,
    /// `GET /v1/search`: one search over people, pekos and seeds. People
    /// and pekos are found only by their exact ID (hub ADR-009).
    Search,
    /// `GET /v1/seeds`: published seeds, newest first; `owner=peko` lists
    /// the official starter seeds.
    Seeds,
    /// `GET /v1/posts`: the requests and offers people posted (hub
    /// ADR-015). Public: read without a token.
    Posts,
}

impl HubResource {
    fn path(self) -> &'static str {
        match self {
            Self::Runtimes => "/v1/runtimes",
            Self::AccessiblePekos => "/v1/me/accessible-pekos",
            Self::Search => "/v1/search",
            Self::Seeds => "/v1/seeds",
            Self::Posts => "/v1/posts",
        }
    }

    /// Only the signed-in account may read it.
    fn needs_account(self) -> bool {
        matches!(self, Self::Runtimes | Self::AccessiblePekos)
    }
}

/// `base` joined with an absolute `path`, for an http(s) hub only.
pub(crate) fn hub_url(base: &str, path: &str) -> Result<reqwest::Url, String> {
    let api = crate::clients::hub_origin::hub_api_base(base);
    let base = reqwest::Url::parse(&api).map_err(|e| format!("not a hub URL ({base}): {e}"))?;
    if !matches!(base.scheme(), "http" | "https") {
        return Err(format!("not a hub URL ({base}): use http or https"));
    }
    base.join(path).map_err(|e| e.to_string())
}

/// Send `request` and return the hub's answer as it came.
///
/// A request made as the account (with a bearer token) is not sent to a
/// hub that turned the stored sign-in down: it is answered 401 here, so the
/// app's polls stop reaching PekoHub until the person signs in again
/// (`hub_auth::refused`). A 401 to one marks the sign-in turned down.
pub(crate) async fn send(
    request: reqwest::RequestBuilder,
    host: &str,
) -> Result<HubResponse, String> {
    send_with_timeout(request, host, TIMEOUT).await
}

pub(super) async fn send_with_timeout(
    request: reqwest::RequestBuilder,
    host: &str,
    timeout: Duration,
) -> Result<HubResponse, String> {
    let (client, request) = request.timeout(timeout).build_split();
    let request = request.map_err(|e| format!("Couldn't ask {host}: {e}"))?;
    let signed_to = request
        .headers()
        .contains_key(reqwest::header::AUTHORIZATION)
        .then(|| request.url().origin().ascii_serialization());
    if let Some(api) = signed_to.as_deref() {
        if crate::clients::hub_auth::refused(api).await {
            return Ok(signed_out());
        }
    }
    let resp = client
        .execute(request)
        .await
        .map_err(|e| format!("Couldn't reach {host}: {e}"))?;
    let status = resp.status().as_u16();
    if status == 401 {
        if let Some(api) = signed_to.as_deref() {
            crate::clients::hub_auth::note_refused(api).await;
        }
    }
    let body = resp
        .text()
        .await
        .map_err(|e| format!("The answer from {host} broke off: {e}"))?;
    Ok(HubResponse { status, body })
}

/// The answer to a call as the account while the sign-in is turned down,
/// made here without asking the hub.
fn signed_out() -> HubResponse {
    HubResponse {
        status: 401,
        body: r#"{"error":"Sign in to PekoHub again."}"#.to_string(),
    }
}

pub(crate) fn host_of(url: &reqwest::Url) -> String {
    match (url.host_str(), url.port()) {
        (Some(host), Some(port)) => format!("{host}:{port}"),
        (Some(host), None) => host.to_string(),
        _ => url.to_string(),
    }
}

/// `GET` one of [`HubResource`] on the hub at `base_url`, with the
/// account's token when given and `query` as the query string.
#[tauri::command]
pub async fn hub_get(
    state: tauri::State<'_, AppState>,
    base_url: String,
    resource: HubResource,
    access_token: Option<String>,
    query: Option<Vec<(String, String)>>,
) -> Result<HubResponse, String> {
    let mut url = hub_url(&base_url, resource.path())?;
    if let Some(query) = query {
        url.query_pairs_mut().extend_pairs(query);
    }
    let host = host_of(&url);
    let mut request = state.http.get(url).header("Accept", "application/json");
    let api = crate::clients::hub_origin::hub_api_base(&base_url);
    if access_token.is_some() && crate::clients::hub_auth::is_signed_in_hub(&api).await {
        // A sign-in PekoHub turned down isn't offered again: what only
        // the account may read is answered 401 here, and a public read
        // (search, seeds, posts) goes without it.
        if crate::clients::hub_auth::refused(&api).await {
            if resource.needs_account() {
                return Ok(signed_out());
            }
            return send(request, &host).await;
        }
        // The webview passes the token it read when it signed in; an
        // access token lasts an hour, and after that every read was a
        // 401 (your pekos on other computers stopped updating). Use the
        // signed-in account's token, refreshed when it's expiring. Any
        // other hub gets no token at all.
        let token = crate::clients::hub_auth::access_token(&state.http, &api)
            .await
            .or(access_token);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
    }
    send(request, &host).await
}

/// The most seed text taken from a hub: what `principal_create` accepts.
const MAX_SEED_BYTES: usize = 64 * 1024;

/// A seed's owner or name as the hub writes them: letters, digits, `.`,
/// `-` and `_`, starting with a letter or digit. Anything else would
/// let the caller choose another path on the hub.
pub(crate) fn is_seed_segment(segment: &str) -> bool {
    let mut chars = segment.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && segment.len() <= 128
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

/// Where the hub serves the newest version of the seed `owner/name`.
fn seed_path(owner: &str, name: &str) -> Result<String, String> {
    if !is_seed_segment(owner) || !is_seed_segment(name) {
        return Err(format!("not a seed's ID: {owner}/{name}"));
    }
    Ok(format!(
        "/v1/seeds/{owner}/{name}/versions/latest/seed.toml"
    ))
}

/// `GET` the newest text of the seed `owner/name` from the hub at
/// `base_url`, so a peko can be created from it without a download.
/// Anonymous: seeds are public. A seed over 64 KB is refused.
#[tauri::command]
pub async fn hub_seed(
    state: tauri::State<'_, AppState>,
    base_url: String,
    owner: String,
    name: String,
) -> Result<HubResponse, String> {
    let url = hub_url(&base_url, &seed_path(&owner, &name)?)?;
    let host = host_of(&url);
    let answer = send(state.http.get(url), &host).await?;
    if answer.body.len() > MAX_SEED_BYTES {
        return Err("A seed is at most 64 KB.".to_string());
    }
    Ok(answer)
}

/// `POST /oauth/token` on the hub at `base_url`: the authorization-code
/// exchange or a refresh. `params` is the JSON body; only those two
/// grant types are sent.
#[tauri::command]
pub async fn hub_oauth_token(
    state: tauri::State<'_, AppState>,
    base_url: String,
    params: serde_json::Map<String, serde_json::Value>,
) -> Result<HubResponse, String> {
    check_grant(&params)?;
    if params.get("grant_type").and_then(|v| v.as_str()) == Some("refresh_token") {
        signed_in_hub_only(&base_url).await?;
    }
    let url = hub_url(&base_url, "/oauth/token")?;
    let host = host_of(&url);
    let answer = send(state.http.post(url).json(&params), &host).await?;
    if params.get("grant_type").and_then(|v| v.as_str()) == Some("authorization_code")
        && (200..300).contains(&answer.status)
    {
        // Signed in again: what the hub turned down before is asked anew.
        crate::clients::hub_auth::signed_in_again();
    }
    Ok(answer)
}

/// `POST /oauth/revoke` on the hub at `base_url`: signing out revokes the
/// refresh token there (RFC 7009), not just here.
#[tauri::command]
pub async fn hub_oauth_revoke(
    state: tauri::State<'_, AppState>,
    base_url: String,
    token: String,
) -> Result<HubResponse, String> {
    signed_in_hub_only(&base_url).await?;
    let url = hub_url(&base_url, "/oauth/revoke")?;
    let host = host_of(&url);
    send(
        state
            .http
            .post(url)
            .json(&serde_json::json!({ "client_id": "peko-desktop", "token": token })),
        &host,
    )
    .await
}

/// Refuse to send the stored sign-in's refresh token anywhere but the hub
/// that issued it.
async fn signed_in_hub_only(base_url: &str) -> Result<(), String> {
    let api = crate::clients::hub_origin::hub_api_base(base_url);
    if crate::clients::hub_auth::is_signed_in_hub(&api).await {
        Ok(())
    } else {
        Err(format!(
            "{api} is not the PekoHub this computer is signed in to"
        ))
    }
}

fn check_grant(params: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    match params.get("grant_type").and_then(|v| v.as_str()) {
        Some("authorization_code" | "refresh_token") => Ok(()),
        other => Err(format!("unsupported grant type: {other:?}")),
    }
}

/// The signed-in PekoHub account, as the app shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HubAccount {
    /// The account's ID: the one a computer it registered links its
    /// person to (`local_user_account`).
    pub id: Option<String>,
    pub handle: String,
    pub display_name: Option<String>,
    /// The account's picture as a `data:` URL: the webview's content
    /// security policy loads no image from another host, so the backend
    /// fetches it (an `https` image of at most [`AVATAR_MAX_BYTES`]).
    pub avatar: Option<String>,
    /// The picture is one the person uploaded (ADR-137 D7), not their
    /// sign-in picture.
    pub avatar_uploaded: bool,
    /// The garden preset that is their picture (`garden:aloe`), if it is one.
    pub preset: Option<String>,
    /// Their bio on PekoHub (a few lines).
    pub bio: Option<String>,
}

const AVATAR_MAX_BYTES: usize = 512 * 1024;

/// Whom `token` signs in as on the hub at `hub` (`GET /v1/auth/me`): the
/// account's ID and handle. Runtime ADR-151 §7 A2: the app opens that
/// account's place before the engine signs it in.
pub(crate) async fn account_of_token(
    http: &reqwest::Client,
    hub: &str,
    token: &str,
) -> Result<(String, Option<String>), String> {
    let url = hub_url(hub, "/v1/auth/me")?;
    let host = host_of(&url);
    let answer = send(
        http.get(url)
            .header("Accept", "application/json")
            .bearer_auth(token),
        &host,
    )
    .await?;
    if !(200..300).contains(&answer.status) {
        return Err(format!(
            "{host} did not take the sign-in ({})",
            answer.status
        ));
    }
    let me: serde_json::Value =
        serde_json::from_str(&answer.body).map_err(|e| format!("{host} answered oddly: {e}"))?;
    let id = me
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|id| uuid_like(id))
        .ok_or_else(|| format!("{host} returned no account ID"))?
        .to_string();
    let handle = me
        .get("namespace")
        .and_then(|v| v.as_str())
        .filter(|h| !h.trim().is_empty())
        .map(str::to_owned);
    Ok((id, handle))
}

/// An account ID as PekoHub gives them: a UUID, which also makes it a
/// safe folder name.
fn uuid_like(id: &str) -> bool {
    id.len() == 36
        && id.chars().enumerate().all(|(i, c)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                c == '-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// The signed-in account (`GET /v1/auth/me`) on the hub at `hub`, with its
/// picture; `None` when the app isn't signed in or the hub no longer takes
/// the sign-in.
#[tauri::command]
pub async fn hub_account(
    state: tauri::State<'_, AppState>,
    hub: String,
) -> Result<Option<HubAccount>, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let Some(token) = crate::clients::hub_auth::access_token(&state.http, &api).await else {
        return Ok(None);
    };
    let url = hub_url(&hub, "/v1/auth/me")?;
    let host = host_of(&url);
    let answer = send(
        state
            .http
            .get(url)
            .header("Accept", "application/json")
            .bearer_auth(token),
        &host,
    )
    .await?;
    if answer.status == 401 {
        return Ok(None);
    }
    if !(200..300).contains(&answer.status) {
        return Err(format!("{host} answered {} for the account", answer.status));
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Me {
        #[serde(default)]
        id: Option<String>,
        namespace: String,
        display_name: Option<String>,
        avatar_url: Option<String>,
        /// What usage events name the account by (pekohub ADR-014).
        analytics_id: Option<String>,
        #[serde(default)]
        avatar_uploaded: bool,
        /// `garden:<id>`, `img:<hash>`, or none (the sign-in picture).
        #[serde(default)]
        avatar: Option<String>,
        #[serde(default)]
        bio: Option<String>,
    }
    let me: Me = serde_json::from_str(&answer.body).map_err(|e| e.to_string())?;
    if let Some(analytics_id) = me.analytics_id.as_deref() {
        crate::usage::link_account(analytics_id);
    }
    let avatar = match me.avatar_url.as_deref() {
        Some(url) => avatar_data_url(&state.http, url).await,
        None => None,
    };
    Ok(Some(HubAccount {
        id: me.id,
        handle: me.namespace,
        display_name: me.display_name,
        avatar,
        avatar_uploaded: me.avatar_uploaded,
        preset: me.avatar.filter(|a| a.starts_with("garden:")),
        bio: me.bio.filter(|b| !b.trim().is_empty()),
    }))
}

/// `url`'s image as a `data:` URL, or `None` when it isn't an `https`
/// image of at most [`AVATAR_MAX_BYTES`] (the app shows initials then).
async fn avatar_data_url(http: &reqwest::Client, url: &str) -> Option<String> {
    use base64::Engine as _;
    let parsed = reqwest::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let resp = http
        .get(parsed)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_string();
    if !content_type.starts_with("image/") || content_type.contains("svg") {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > AVATAR_MAX_BYTES {
        return None;
    }
    Some(format!(
        "data:{content_type};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&bytes)
    ))
}

/// The signed-in account's notifications on the hub at `hub` (`GET
/// /v1/me/notifications`) — offers to take a peko, new sign-ins,
/// moderators' actions; the Hub sends no email. Uses the stored sign-in,
/// refreshed one call at a time (`hub_auth`).
#[tauri::command]
pub async fn hub_notifications(
    state: tauri::State<'_, AppState>,
    hub: String,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let url = hub_url(&hub, "/v1/me/notifications")?;
    let host = host_of(&url);
    send(
        state
            .http
            .get(url)
            .header("Accept", "application/json")
            .bearer_auth(token),
        &host,
    )
    .await
}

/// ADR-137 D7: upload `image` (standard base64 of the cropped picture)
/// as the signed-in person's own picture. The engine makes the picture
/// (256×256, encoded again), so PekoHub gets the same bytes a peko's
/// picture would be.
#[tauri::command]
pub async fn hub_account_avatar_set(
    state: tauri::State<'_, AppState>,
    hub: String,
    image: String,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let made = client
        .avatar_prepare(&image)
        .await
        .map_err(|e| format!("Couldn't make the picture: {e}"))?;
    if let Some(message) = super::avatar::error_of(&made) {
        return Err(message);
    }
    let (content_type, image) =
        super::avatar::picture_of(&made).ok_or_else(|| "Couldn't make the picture".to_string())?;
    let url = hub_url(&hub, "/v1/me/avatar")?;
    let host = host_of(&url);
    let body = serde_json::json!({ "image": image, "contentType": content_type });
    send(state.http.put(url).bearer_auth(token).json(&body), &host).await
}

/// Make the garden preset `preset` (`garden:aloe`) the signed-in person's
/// picture on PekoHub.
#[tauri::command]
pub async fn hub_account_avatar_preset(
    state: tauri::State<'_, AppState>,
    hub: String,
    preset: String,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let url = hub_url(&hub, "/v1/me/avatar")?;
    let host = host_of(&url);
    let body = serde_json::json!({ "preset": preset });
    send(state.http.put(url).bearer_auth(token).json(&body), &host).await
}

/// Set (or, with `""`, clear) the signed-in person's bio on PekoHub.
#[tauri::command]
pub async fn hub_account_bio_set(
    state: tauri::State<'_, AppState>,
    hub: String,
    bio: String,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let url = hub_url(&hub, "/v1/people/me/bio")?;
    let host = host_of(&url);
    let body = serde_json::json!({ "bio": bio });
    send(state.http.put(url).bearer_auth(token).json(&body), &host).await
}

/// A person's face as PekoHub has it: a garden preset, else their
/// picture as a `data:` URL (the webview loads no image from another
/// host), else nothing (the app shows initials).
#[derive(Debug, Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct HubPersonFace {
    /// Their PekoHub account ID.
    pub id: String,
    pub handle: String,
    pub display_name: Option<String>,
    /// `garden:<id>` when their picture is a preset.
    pub preset: Option<String>,
    /// Their uploaded or sign-in picture as a `data:` URL.
    pub picture: Option<String>,
    /// Their bio; only `hub_person` reads it.
    pub bio: Option<String>,
}

/// One person as PekoHub describes them.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HubPersonRow {
    #[serde(default)]
    id: Option<String>,
    handle: String,
    #[serde(default)]
    display_name: Option<String>,
    #[serde(default)]
    avatar: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
    #[serde(default)]
    bio: Option<String>,
}

/// The most people one `hub_people` asks about (PekoHub's limit is 200;
/// each picture is a download).
const PEOPLE_PER_ASK: usize = 50;

async fn face_of(http: &reqwest::Client, row: HubPersonRow) -> HubPersonFace {
    let preset = row.avatar.filter(|a| a.starts_with("garden:"));
    let picture = match (&preset, row.avatar_url.as_deref()) {
        (None, Some(url)) => avatar_data_url(http, url).await,
        _ => None,
    };
    HubPersonFace {
        id: row.id.unwrap_or_default(),
        handle: row.handle,
        display_name: row.display_name.filter(|n| !n.trim().is_empty()),
        preset,
        picture,
        bio: row.bio.filter(|b| !b.trim().is_empty()),
    }
}

/// The faces of the PekoHub accounts `ids` (`POST /v1/people/names`),
/// asked with the signed-in account's token. Empty when the app isn't
/// signed in: PekoHub names people only to someone signed in.
#[tauri::command]
pub async fn hub_people(
    state: tauri::State<'_, AppState>,
    hub: String,
    ids: Vec<String>,
) -> Result<Vec<HubPersonFace>, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let Some(token) = crate::clients::hub_auth::access_token(&state.http, &api).await else {
        return Ok(Vec::new());
    };
    let ids: Vec<String> = ids.into_iter().take(PEOPLE_PER_ASK).collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let url = hub_url(&hub, "/v1/people/names")?;
    let host = host_of(&url);
    let answer = send(
        state
            .http
            .post(url)
            .bearer_auth(token)
            .json(&serde_json::json!({ "ids": ids })),
        &host,
    )
    .await?;
    if !(200..300).contains(&answer.status) {
        return Err(format!("{host} answered {} for people", answer.status));
    }
    #[derive(Deserialize)]
    struct Answer {
        people: Vec<HubPersonRow>,
    }
    let rows = serde_json::from_str::<Answer>(&answer.body)
        .map_err(|e| e.to_string())?
        .people;
    Ok(futures::future::join_all(rows.into_iter().map(|row| face_of(&state.http, row))).await)
}

/// A person's public profile on PekoHub by handle (`GET
/// /v1/people/:handle`): their face and bio. `None` when no one has the
/// handle.
#[tauri::command]
pub async fn hub_person(
    state: tauri::State<'_, AppState>,
    hub: String,
    handle: String,
) -> Result<Option<HubPersonFace>, String> {
    let handle = handle.trim_start_matches('@');
    if handle.is_empty()
        || !handle
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    {
        return Err("not a handle".to_string());
    }
    let url = hub_url(&hub, &format!("/v1/people/{handle}"))?;
    let host = host_of(&url);
    let answer = send(
        state.http.get(url).header("Accept", "application/json"),
        &host,
    )
    .await?;
    if answer.status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&answer.status) {
        return Err(format!("{host} answered {} for @{handle}", answer.status));
    }
    let row: HubPersonRow = serde_json::from_str(&answer.body).map_err(|e| e.to_string())?;
    Ok(Some(face_of(&state.http, row).await))
}

/// ADR-137 D7: the person's sign-in picture again.
#[tauri::command]
pub async fn hub_account_avatar_reset(
    state: tauri::State<'_, AppState>,
    hub: String,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let url = hub_url(&hub, "/v1/me/avatar")?;
    let host = host_of(&url);
    send(state.http.delete(url).bearer_auth(token), &host).await
}

/// ADR-137 D8: report the picture named `hash`. The picture shown here
/// goes with the report (PekoHub never holds a private peko's picture;
/// it checks the bytes against the name).
#[tauri::command]
pub async fn hub_report_picture(
    state: tauri::State<'_, AppState>,
    hub: String,
    hash: String,
    reason: String,
    note: Option<String>,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let shown = client
        .avatar_get(&hash, None, None, None, None, false)
        .await
        .ok()
        .and_then(|v| super::avatar::picture_of(&v));
    let mut body = serde_json::json!({
        "target": format!("avatar:{hash}"),
        "reason": reason,
    });
    if let Some(note) = note.filter(|n| !n.trim().is_empty()) {
        body["note"] = serde_json::Value::String(note);
    }
    if let Some((content_type, image)) = shown {
        body["image"] = serde_json::Value::String(image);
        body["contentType"] = serde_json::Value::String(content_type);
    }
    let url = hub_url(&hub, "/v1/reports")?;
    let host = host_of(&url);
    send(state.http.post(url).bearer_auth(token).json(&body), &host).await
}

/// Mark notifications read (`POST /v1/me/notifications/read`): `ids`, or
/// all of them when `None`.
#[tauri::command]
pub async fn hub_notifications_read(
    state: tauri::State<'_, AppState>,
    hub: String,
    ids: Option<Vec<String>>,
) -> Result<HubResponse, String> {
    let api = crate::clients::hub_origin::hub_api_base(&hub);
    let token = crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
    let url = hub_url(&hub, "/v1/me/notifications/read")?;
    let host = host_of(&url);
    let body = match ids {
        Some(ids) => serde_json::json!({ "ids": ids }),
        None => serde_json::json!({}),
    };
    send(state.http.post(url).bearer_auth(token).json(&body), &host).await
}

/// The public share link of a peko on this runtime — its ID as a page,
/// `<website>/@<owner's handle>/<name>` (hub ADR-009) — from the hub the runtime is
/// registered with. The runtime knows the hub and the peko's hub id; the
/// hub knows the owner's handle. `None` when the peko isn't public, or
/// the runtime isn't registered, or the hub doesn't know the peko.
#[tauri::command]
pub async fn peko_share_link(
    state: tauri::State<'_, AppState>,
    name: String,
) -> Result<Option<String>, String> {
    let client = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| format!("IpcClient::new failed: {e}"))?;
    let peko = client
        .principal_get(&name)
        .await
        .map_err(|e| format!("Couldn't load the peko: {e}"))?;
    let Some(hub_id) = public_hub_id(&peko) else {
        return Ok(None);
    };
    let tunnel = client
        .tunnel_status()
        .await
        .map_err(|e| format!("tunnel_status failed: {e}"))?;
    let Some(hub) = tunnel.get("hub_url").and_then(|v| v.as_str()) else {
        return Ok(None);
    };
    let url = hub_url(hub, &format!("/v1/principals/by-hub-id/{hub_id}"))?;
    let host = host_of(&url);
    let answer = send(
        state.http.get(url).header("Accept", "application/json"),
        &host,
    )
    .await?;
    if answer.status == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&answer.status) {
        return Err(format!("{host} answered {}", answer.status));
    }
    let resolution: serde_json::Value = serde_json::from_str(&answer.body)
        .map_err(|e| format!("unexpected answer from {host}: {e}"))?;
    Ok(share_link(hub, &resolution))
}

/// The hub id of a public peko, from the runtime's `principal_get` answer.
fn public_hub_id(answer: &serde_json::Value) -> Option<String> {
    let peko = answer.get("principal")?;
    if peko.get("exposure").and_then(|v| v.as_str()) != Some("public") {
        return None;
    }
    peko.get("hub_id")
        .and_then(|v| v.as_str())
        .filter(|id| !id.is_empty())
        .map(str::to_string)
}

/// The peko's share link from the hub's directory answer: the hub's own
/// `shareUrl` (on its website), else `<website>/<ownerHandle>/<name>`.
fn share_link(hub: &str, resolution: &serde_json::Value) -> Option<String> {
    if let Some(url) = resolution.get("shareUrl").and_then(|v| v.as_str()) {
        return Some(url.to_string());
    }
    let hub = crate::clients::hub_origin::hub_web_origin(hub);
    let hub = hub.as_str();
    let handle = resolution.get("ownerHandle")?.as_str()?;
    let name = resolution.get("name")?.as_str()?;
    Some(format!(
        "{}/{}/{}",
        hub.trim_end_matches('/'),
        urlencoding_segment(handle),
        urlencoding_segment(name)
    ))
}

/// Percent-encode one path segment (handles and names are usually
/// plain, but a segment must never break the path).
fn urlencoding_segment(segment: &str) -> String {
    let mut url = reqwest::Url::parse("http://x/").expect("static URL parses");
    url.path_segments_mut()
        .expect("http URL has segments")
        .push(segment);
    url.path().trim_start_matches('/').to_string()
}

#[cfg(test)]
mod tests {

    /// The webview gets only an `https` image as a picture.
    #[tokio::test]
    async fn an_avatar_is_fetched_only_over_https() {
        let http = reqwest::Client::new();
        assert_eq!(
            avatar_data_url(&http, "http://example.com/a.png").await,
            None
        );
        assert_eq!(
            avatar_data_url(&http, "data:image/png;base64,AAAA").await,
            None
        );
        assert_eq!(avatar_data_url(&http, "not a url").await, None);
    }
    use super::*;

    #[test]
    fn resources_map_to_fixed_paths() {
        let url = hub_url(
            "https://api.pekohub.ai/",
            HubResource::AccessiblePekos.path(),
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://api.pekohub.ai/v1/me/accessible-pekos"
        );
        // The website's address reaches its API.
        let url = hub_url("https://pekohub.ai", HubResource::Runtimes.path()).unwrap();
        assert_eq!(url.as_str(), "https://api.pekohub.ai/v1/runtimes");
        // An absolute path replaces any path on the base, as `new URL(path, base)` does.
        let url = hub_url(
            "http://localhost:3000/somewhere",
            HubResource::Runtimes.path(),
        )
        .unwrap();
        assert_eq!(url.as_str(), "http://localhost:3000/v1/runtimes");
        assert_eq!(host_of(&url), "localhost:3000");
    }

    #[test]
    fn only_http_hubs() {
        assert!(hub_url("file:///etc/passwd", "/v1/runtimes").is_err());
        assert!(hub_url("not a url", "/v1/runtimes").is_err());
    }

    #[test]
    fn resources_deserialize_from_snake_case() {
        let r: HubResource = serde_json::from_str("\"search\"").unwrap();
        assert_eq!(r, HubResource::Search);
        assert_eq!(r.path(), "/v1/search");
        // The peko directory is gone (hub ADR-009).
        assert!(serde_json::from_str::<HubResource>("\"discovery_search\"").is_err());
        assert!(serde_json::from_str::<HubResource>("\"anything_else\"").is_err());
    }

    #[test]
    fn a_seed_is_fetched_only_by_a_plain_id() {
        assert_eq!(
            seed_path("peko", "repo-watch").unwrap(),
            "/v1/seeds/peko/repo-watch/versions/latest/seed.toml"
        );
        let url = hub_url(
            "https://pekohub.ai",
            &seed_path("peko", "briefing").unwrap(),
        )
        .unwrap();
        assert_eq!(
            url.as_str(),
            "https://api.pekohub.ai/v1/seeds/peko/briefing/versions/latest/seed.toml"
        );
        for (owner, name) in [
            ("peko", "../../me"),
            ("..", "briefing"),
            ("peko", "a/b"),
            ("peko", "a?b"),
            ("peko", ""),
            ("", "briefing"),
            ("peko", "-x"),
            ("peko", "a b"),
        ] {
            assert!(seed_path(owner, name).is_err(), "{owner}/{name}");
        }
        let r: HubResource = serde_json::from_str("\"seeds\"").unwrap();
        assert_eq!(r.path(), "/v1/seeds");
        let r: HubResource = serde_json::from_str("\"posts\"").unwrap();
        assert_eq!(r.path(), "/v1/posts");
    }

    #[test]
    fn only_the_two_oauth_grants() {
        let grant = |g: &str| {
            let mut m = serde_json::Map::new();
            m.insert("grant_type".into(), g.into());
            check_grant(&m)
        };
        assert!(grant("authorization_code").is_ok());
        assert!(grant("refresh_token").is_ok());
        assert!(grant("client_credentials").is_err());
        assert!(check_grant(&serde_json::Map::new()).is_err());
    }

    #[test]
    fn share_link_from_the_runtime_and_the_hub() {
        let answer = serde_json::json!({
            "principal": { "name": "remy", "exposure": "public", "hub_id": "156f1a95-d977-4c4a-979e-8ed4848ae6eb" }
        });
        assert_eq!(
            public_hub_id(&answer).as_deref(),
            Some("156f1a95-d977-4c4a-979e-8ed4848ae6eb")
        );
        let private = serde_json::json!({ "principal": { "exposure": "private", "hub_id": "x" } });
        assert_eq!(public_hub_id(&private), None);
        let unregistered =
            serde_json::json!({ "principal": { "exposure": "public", "hub_id": null } });
        assert_eq!(public_hub_id(&unregistered), None);

        let resolution = serde_json::json!({ "name": "remy", "ownerHandle": "tester" });
        assert_eq!(
            share_link("https://api.pekohub.ai/", &resolution).as_deref(),
            Some("https://pekohub.ai/tester/remy"),
            "links name the website, not the API"
        );
        let with_share_url = serde_json::json!({
            "name": "remy", "ownerHandle": "tester",
            "shareUrl": "https://pekohub.ai/tester/remy"
        });
        assert_eq!(
            share_link("https://api.pekohub.ai", &with_share_url).as_deref(),
            Some("https://pekohub.ai/tester/remy")
        );
        // A hub that predates `ownerHandle` gives no link, not a wrong one.
        assert_eq!(
            share_link("https://pekohub.ai", &serde_json::json!({ "name": "remy" })),
            None
        );
        assert_eq!(urlencoding_segment("a b/c"), "a%20b%2Fc");
    }
}
