//! Being found on PekoHub is a choice (hub ADR-016 D1, D2).
//!
//! A person, and each public peko, has a switch, *listed*: off, they are
//! found only by exact ID; on, the Hub's search finds them by name and
//! words. A listed peko may also say it answers for a business, with a
//! line on what it does, a few topics, a place and a website.
//!
//! These are the signed-in person's own settings on PekoHub, written
//! with the stored sign-in (refreshed one call at a time, `hub_auth`), as
//! their name and bio are. A person's switch is read the same way; a
//! peko's is on its public page data (`hub_links::hub_look`), since the
//! Hub has no other read for it. Each command returns the Hub's
//! status and body as they came: a Hub from before listing answers 404,
//! and the window then shows no switch.

use super::hub_http::{host_of, hub_url, send, HubResponse};
use crate::state::AppState;

/// The stored sign-in's token for the hub at `hub`.
async fn token(state: &AppState, hub: &str) -> Result<String, String> {
    let api = crate::clients::hub_origin::hub_api_base(hub);
    crate::clients::hub_auth::access_token(&state.http, &api)
        .await
        .ok_or_else(|| "Sign in to PekoHub first.".to_string())
}

/// A peko's PekoHub ID as the Hub writes them: letters, digits and
/// hyphens. Anything else would let the caller choose another path.
pub(super) fn is_hub_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn peko_listing_path(hub_id: &str) -> Result<String, String> {
    let hub_id = hub_id.trim();
    if !is_hub_id(hub_id) {
        return Err(format!("not a peko's PekoHub ID: {hub_id}"));
    }
    Ok(format!("/v1/me/pekos/{hub_id}/listing"))
}

/// What a listed peko says when it answers for a business.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
pub struct PekoService {
    /// One line saying what it does.
    pub about: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub place: Option<String>,
    /// The business's website.
    #[serde(default)]
    pub site: Option<String>,
}

/// What a change does to what the peko says as a service.
#[derive(Debug, Clone, PartialEq, Eq)]
enum ServiceChange {
    /// Leave it as PekoHub has it (the field is not sent).
    Keep,
    /// It answers for no business.
    Clear,
    Set(PekoService),
}

/// The body of `PATCH /v1/me/pekos/:hubId/listing`. A service has no
/// empty fields, and one with no line on what it does is none.
fn peko_listing_body(listed: bool, change: ServiceChange) -> serde_json::Value {
    let clean = |text: Option<String>| text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    let mut body = serde_json::Map::new();
    body.insert("listed".into(), listed.into());
    let service = match change {
        ServiceChange::Keep => return serde_json::Value::Object(body),
        ServiceChange::Clear => None,
        ServiceChange::Set(service) => clean(Some(service.about)).map(|about| {
            let topics: Vec<String> = service
                .topics
                .into_iter()
                .filter_map(|topic| clean(Some(topic)))
                .collect();
            let mut said = serde_json::Map::new();
            said.insert("about".into(), about.into());
            if !topics.is_empty() {
                said.insert("topics".into(), topics.into());
            }
            if let Some(place) = clean(service.place) {
                said.insert("place".into(), place.into());
            }
            if let Some(site) = clean(service.site) {
                said.insert("site".into(), site.into());
            }
            serde_json::Value::Object(said)
        }),
    };
    body.insert("service".into(), service.unwrap_or(serde_json::Value::Null));
    serde_json::Value::Object(body)
}

/// Whether the signed-in person is found in the Hub's search
/// (`GET /v1/me/listing`).
#[tauri::command]
pub async fn hub_listing_get(
    state: tauri::State<'_, AppState>,
    hub: String,
) -> Result<HubResponse, String> {
    let token = token(&state, &hub).await?;
    let url = hub_url(&hub, "/v1/me/listing")?;
    let host = host_of(&url);
    let request = state
        .http
        .get(url)
        .header("Accept", "application/json")
        .bearer_auth(token);
    send(request, &host).await
}

/// Show the signed-in person in the Hub's search, or stop
/// (`PATCH /v1/me/listing`).
#[tauri::command]
pub async fn hub_listing_set(
    state: tauri::State<'_, AppState>,
    hub: String,
    listed: bool,
) -> Result<HubResponse, String> {
    let token = token(&state, &hub).await?;
    let url = hub_url(&hub, "/v1/me/listing")?;
    let host = host_of(&url);
    let body = serde_json::json!({ "listed": listed });
    send(state.http.patch(url).bearer_auth(token).json(&body), &host).await
}

/// Show one of the signed-in person's public pekos in the Hub's search,
/// or stop (`PATCH /v1/me/pekos/:hubId/listing`). `service` is what it
/// says when it answers for a business; without it, `keep_service` leaves
/// what PekoHub has (turning the switch off and on loses nothing), and
/// otherwise it answers for no business.
#[tauri::command]
pub async fn hub_peko_listing_set(
    state: tauri::State<'_, AppState>,
    hub: String,
    hub_id: String,
    listed: bool,
    service: Option<PekoService>,
    keep_service: Option<bool>,
) -> Result<HubResponse, String> {
    let path = peko_listing_path(&hub_id)?;
    let token = token(&state, &hub).await?;
    let url = hub_url(&hub, &path)?;
    let host = host_of(&url);
    let change = match service {
        Some(service) => ServiceChange::Set(service),
        None if keep_service.unwrap_or(false) => ServiceChange::Keep,
        None => ServiceChange::Clear,
    };
    let body = peko_listing_body(listed, change);
    send(state.http.patch(url).bearer_auth(token).json(&body), &host).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pekos_listing_is_asked_by_its_hub_id_only() {
        assert_eq!(
            peko_listing_path(" 7f70c1e2-aaaa-bbbb-cccc-1234567890ab ").unwrap(),
            "/v1/me/pekos/7f70c1e2-aaaa-bbbb-cccc-1234567890ab/listing"
        );
        for bad in ["", "a/b", "../me", "id?x=1", "a b"] {
            assert!(peko_listing_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_service_goes_without_its_empty_fields() {
        let service = PekoService {
            about: "  Outages and meter readings. ".into(),
            topics: vec!["electricity".into(), "  ".into()],
            place: Some(" ".into()),
            site: Some("https://desk.example".into()),
        };
        assert_eq!(
            peko_listing_body(true, ServiceChange::Set(service)),
            serde_json::json!({"listed": true, "service": {
                "about": "Outages and meter readings.",
                "topics": ["electricity"],
                "site": "https://desk.example",
            }})
        );
    }

    #[test]
    fn the_switch_alone_leaves_what_the_peko_says() {
        // Turning it off and on again loses nothing: `service` is not sent.
        assert_eq!(
            peko_listing_body(false, ServiceChange::Keep),
            serde_json::json!({"listed": false})
        );
        assert_eq!(
            peko_listing_body(true, ServiceChange::Clear),
            serde_json::json!({"listed": true, "service": null})
        );
        // With no line saying what it does, it is not a service.
        let blank = PekoService {
            about: " ".into(),
            topics: vec!["x".into()],
            place: None,
            site: None,
        };
        assert_eq!(
            peko_listing_body(true, ServiceChange::Set(blank)),
            serde_json::json!({"listed": true, "service": null})
        );
    }

    #[test]
    fn a_service_reads_what_the_window_sends() {
        let service: PekoService =
            serde_json::from_value(serde_json::json!({"about": "Front desk"})).unwrap();
        assert_eq!(service.about, "Front desk");
        assert!(service.topics.is_empty() && service.place.is_none() && service.site.is_none());
    }
}
