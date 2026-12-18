//! One thing on a PekoHub, looked up by what its link names.
//!
//! A message may carry a link to a post, a seed, a peko or a person on
//! PekoHub; the window draws a small card under the message for each
//! (and reads a peko's own listing the same way). The webview can reach
//! no outside host, so the backend reads the Hub's public page data for
//! it: three fixed routes, each named by segments this file checks, with
//! no token. A person is read by `hub_http::hub_person`.

use super::hub_http::{host_of, hub_url, is_seed_segment, send, HubResponse};
use crate::state::AppState;

/// What to look up.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HubLook {
    /// `GET /v1/posts/:id`: a post, with its replies.
    Post { id: String },
    /// `GET /v1/seeds/:owner/:name`: a seed's page data.
    Seed { owner: String, name: String },
    /// `GET /v1/public/pekos/:owner/:name`: a public peko's page data.
    Peko { owner: String, name: String },
}

/// A post's ID as the Hub writes them: letters, digits, `-` and `_`.
/// Anything else would let the caller choose another path on the hub.
fn is_post_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
}

fn path_of(look: &HubLook) -> Result<String, String> {
    match look {
        HubLook::Post { id } if is_post_id(id) => Ok(format!("/v1/posts/{id}")),
        HubLook::Seed { owner, name } if is_seed_segment(owner) && is_seed_segment(name) => {
            Ok(format!("/v1/seeds/{owner}/{name}"))
        }
        HubLook::Peko { owner, name } if is_seed_segment(owner) && is_seed_segment(name) => {
            Ok(format!("/v1/public/pekos/{owner}/{name}"))
        }
        other => Err(format!("not something PekoHub names: {other:?}")),
    }
}

/// `GET` what `look` names on the hub at `base_url`, as anyone would see
/// it: the Hub's status and body as they came.
#[tauri::command]
pub async fn hub_look(
    state: tauri::State<'_, AppState>,
    base_url: String,
    look: HubLook,
) -> Result<HubResponse, String> {
    let url = hub_url(&base_url, &path_of(&look)?)?;
    let host = host_of(&url);
    send(
        state.http.get(url).header("Accept", "application/json"),
        &host,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(value: serde_json::Value) -> HubLook {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn names_the_three_public_routes() {
        let post = look(serde_json::json!({"kind": "post", "id": "p_brief"}));
        assert_eq!(path_of(&post).unwrap(), "/v1/posts/p_brief");
        let seed = look(serde_json::json!({"kind": "seed", "owner": "peko", "name": "briefing"}));
        assert_eq!(path_of(&seed).unwrap(), "/v1/seeds/peko/briefing");
        let peko = look(serde_json::json!({"kind": "peko", "owner": "theo", "name": "juniper"}));
        assert_eq!(path_of(&peko).unwrap(), "/v1/public/pekos/theo/juniper");
    }

    #[test]
    fn refuses_segments_that_would_name_another_path() {
        for bad in [
            serde_json::json!({"kind": "post", "id": "../me"}),
            serde_json::json!({"kind": "post", "id": "a/b"}),
            serde_json::json!({"kind": "post", "id": ""}),
            serde_json::json!({"kind": "seed", "owner": "peko", "name": "x/versions"}),
            serde_json::json!({"kind": "peko", "owner": "..", "name": "ada"}),
            serde_json::json!({"kind": "peko", "owner": "theo", "name": "a?b"}),
        ] {
            assert!(path_of(&look(bad.clone())).is_err(), "{bad}");
        }
    }
}
