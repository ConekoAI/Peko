//! ADR-159. Public history is anonymous. Only account operations ask
//! for a token, and only for the origin the person signed in to.
use super::hub_http::{host_of, hub_url, send, send_with_timeout, HubResponse};
use super::hub_listing::is_hub_id;
use crate::state::AppState;
use reqwest::{Client, RequestBuilder};
use serde::Deserialize;
use serde_json::json;
use std::time::Duration;

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum CommunityOp {
    Directory,
    Joined,
    Detail {
        slug: String,
        /// Read as the signed-in person: an invite-only community shows its
        /// channels only to members (ADR-159 D2a). Public ones read anonymously.
        #[serde(default)]
        signed: bool,
    },
    Membership {
        community: String,
    },
    Join {
        community: String,
        /// The code of an invite link, for an invite-only community.
        #[serde(default)]
        invite: Option<String>,
    },
    Leave {
        community: String,
    },
    Reads {
        community: String,
    },
    MarkRead {
        community: String,
        channel: String,
        sequence: u32,
    },
    Messages {
        community: String,
        channel: String,
        before: Option<u32>,
        after: Option<u32>,
        #[serde(default)]
        signed: bool,
    },
    Post {
        community: String,
        channel: String,
        client_id: String,
        text: String,
    },
    Report {
        community: String,
        channel: String,
        message: String,
        reason: String,
    },
    /// The owner's few lines about the community (ADR-159 D1b); empty clears them.
    Describe {
        community: String,
        description: String,
    },
    /// The owner's picture for the community: 256 px, PNG or JPEG, base64.
    SetPicture {
        community: String,
        image: String,
        content_type: String,
    },
    ClearPicture {
        community: String,
    },
}

fn segment(value: &str) -> Result<&str, String> {
    is_hub_id(value)
        .then_some(value)
        .ok_or_else(|| "Invalid community address".to_string())
}

impl CommunityOp {
    fn public(&self) -> bool {
        match self {
            Self::Directory => true,
            Self::Detail { signed, .. } | Self::Messages { signed, .. } => !signed,
            _ => false,
        }
    }

    fn build(&self, client: &Client, hub: &str) -> Result<RequestBuilder, String> {
        let url = |suffix: &str| hub_url(hub, &format!("/v1/communities{suffix}"));
        let membership = |id: &str| url(&format!("/{}/membership", segment(id)?));
        let feed = |id: &str, channel: &str| -> Result<String, String> {
            Ok(format!(
                "/{}/channels/{}/messages",
                segment(id)?,
                segment(channel)?
            ))
        };
        Ok(match self {
            Self::Directory => client.get(url("")?),
            Self::Joined => client.get(hub_url(hub, "/v1/me/communities")?),
            Self::Detail { slug, .. } => client.get(url(&format!("/{}", segment(slug)?))?),
            Self::Membership { community } => client.get(membership(community)?),
            Self::Join { community, invite } => match invite {
                Some(code) => client
                    .put(membership(community)?)
                    .json(&json!({ "invite": code })),
                None => client.put(membership(community)?),
            },
            Self::Leave { community } => client.delete(membership(community)?),
            Self::Reads { community } => {
                client.get(url(&format!("/{}/reads", segment(community)?))?)
            }
            Self::MarkRead {
                community,
                channel,
                sequence,
            } => client
                .put(url(&format!(
                    "/{}/channels/{}/read",
                    segment(community)?,
                    segment(channel)?
                ))?)
                .json(&json!({"sequence": sequence})),
            Self::Messages {
                community,
                channel,
                before,
                after,
                ..
            } => {
                let mut target = url(&feed(community, channel)?)?;
                match (before, after) {
                    (Some(n), None) => target.set_query(Some(&format!("before={n}"))),
                    (None, Some(n)) => target.set_query(Some(&format!("after={n}&wait=1"))),
                    (None, None) => (),
                    _ => return Err("Conflicting history cursors".into()),
                }
                client.get(target)
            }
            Self::Post {
                community,
                channel,
                client_id,
                text,
            } => client
                .post(url(&feed(community, channel)?)?)
                .json(&json!({"clientId": client_id, "text": text})),
            Self::Report {
                community,
                channel,
                message,
                reason,
            } => client
                .post(url(&format!(
                    "{}/{}/actions",
                    feed(community, channel)?,
                    segment(message)?
                ))?)
                .json(&json!({"action":"report","reason":reason})),
            Self::Describe {
                community,
                description,
            } => client
                .patch(url(&format!("/{}", segment(community)?))?)
                .json(&json!({ "description": description })),
            Self::SetPicture {
                community,
                image,
                content_type,
            } => client
                .put(url(&format!("/{}/picture", segment(community)?))?)
                .json(&json!({ "image": image, "contentType": content_type })),
            Self::ClearPicture { community } => {
                client.delete(url(&format!("/{}/picture", segment(community)?))?)
            }
        })
    }
}

#[tauri::command]
pub async fn hub_community(
    state: tauri::State<'_, AppState>,
    hub: String,
    operation: CommunityOp,
) -> Result<HubResponse, String> {
    let host = host_of(&hub_url(&hub, "/")?);
    let mut request = operation.build(&state.http, &hub)?;
    if !operation.public() {
        let api = crate::clients::hub_origin::hub_api_base(&hub);
        let token = crate::clients::hub_auth::access_token(&state.http, &api)
            .await
            .ok_or_else(|| "Sign in to PekoHub first.".to_string())?;
        request = request.bearer_auth(token);
    }
    if matches!(operation, CommunityOp::Messages { after: Some(_), .. }) {
        // A quiet channel holds the request for 20 seconds.
        return send_with_timeout(request, &host, Duration::from_secs(35)).await;
    }
    send(request, &host).await
}

/// This approval belongs to the hosting computer. Only the engine can
/// match an invitation to a local public peko and edit its permissions.
#[tauri::command]
pub async fn community_hosting(
    hub: String,
    community: String,
    change: Option<HostingChange>,
) -> Result<serde_json::Value, String> {
    let result = crate::ipc::IpcClient::new()
        .await
        .map_err(|e| e.to_string())?
        .community_hosting(
            &crate::clients::hub_origin::hub_api_base(&hub),
            &community,
            change
                .as_ref()
                .map(|c| (c.peko_id.as_str(), c.enabled, c.invite.as_deref())),
        )
        .await
        .map_err(|e| e.to_string())?;
    if result["type"] != "community_hosting_result" {
        return Err(result["message"]
            .as_str()
            .unwrap_or("Community hosting unavailable")
            .to_owned());
    }
    Ok(result)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostingChange {
    peko_id: String,
    enabled: bool,
    #[serde(default)]
    invite: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn op(value: Value) -> CommunityOp {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn anonymous_pages_and_signed_writes() {
        let client = Client::new();
        let hub = "https://pekohub.ai";
        let page = op(json!({"kind":"messages","community":"abc","channel":"def","after":0}));
        assert!(page.public());
        let request = page.build(&client, hub).unwrap().build().unwrap();
        assert_eq!(
            request.url().as_str(),
            "https://api.pekohub.ai/v1/communities/abc/channels/def/messages?after=0&wait=1"
        );
        // ADR-159 D2a: an invite-only community is read as the member.
        assert!(!op(json!({"kind":"detail","slug":"peko","signed":true})).public());
        assert!(op(json!({"kind":"detail","slug":"peko"})).public());
        let join = op(json!({"kind":"join","community":"abc","invite":"AbCdEfGhIjKlMnOpQrStUv"}))
            .build(&client, hub)
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(join.method(), reqwest::Method::PUT);
        assert_eq!(
            join.body().and_then(|b| b.as_bytes()),
            Some(br#"{"invite":"AbCdEfGhIjKlMnOpQrStUv"}"#.as_slice())
        );
        let post = op(
            json!({"kind":"post","community":"abc","channel":"def","clientId":"retry","text":"hello","author":"someone"}),
        );
        assert!(!post.public());
        let request = post.build(&client, hub).unwrap().build().unwrap();
        assert_eq!(request.method(), reqwest::Method::POST);
        assert_eq!(
            serde_json::from_slice::<Value>(request.body().unwrap().as_bytes().unwrap()).unwrap(),
            json!({"clientId":"retry","text":"hello"})
        );
        assert!(!CommunityOp::Joined.public());
    }

    #[test]
    fn the_owner_describes_the_community_and_sets_its_picture() {
        let client = Client::new();
        let hub = "https://pekohub.ai";
        let built = |value: Value| {
            let operation = op(value);
            assert!(!operation.public());
            operation.build(&client, hub).unwrap().build().unwrap()
        };
        let body = |request: &reqwest::Request| {
            serde_json::from_slice::<Value>(request.body().unwrap().as_bytes().unwrap()).unwrap()
        };
        let describe = built(json!({"kind":"describe","community":"abc","description":"Ask here"}));
        assert_eq!(describe.method(), reqwest::Method::PATCH);
        assert_eq!(
            describe.url().as_str(),
            "https://api.pekohub.ai/v1/communities/abc"
        );
        assert_eq!(body(&describe), json!({"description":"Ask here"}));
        let set = built(
            json!({"kind":"setPicture","community":"abc","image":"AQID","contentType":"image/png"}),
        );
        assert_eq!(set.method(), reqwest::Method::PUT);
        assert_eq!(
            set.url().as_str(),
            "https://api.pekohub.ai/v1/communities/abc/picture"
        );
        assert_eq!(
            body(&set),
            json!({"image":"AQID","contentType":"image/png"})
        );
        let clear = built(json!({"kind":"clearPicture","community":"abc"}));
        assert_eq!(clear.method(), reqwest::Method::DELETE);
        assert_eq!(
            clear.url().as_str(),
            "https://api.pekohub.ai/v1/communities/abc/picture"
        );
        assert!(
            op(json!({"kind":"describe","community":"../x","description":""}))
                .build(&client, hub)
                .is_err()
        );
    }

    #[test]
    fn caller_cannot_redirect_a_signed_request() {
        let client = Client::new();
        for bad in ["..", "a/b", "%2f", "foo?x", "//other.host"] {
            let report = op(
                json!({"kind":"report","community":"abc","channel":"def","message":bad,"reason":"spam"}),
            );
            assert!(report.build(&client, "https://example.org").is_err());
        }
    }
}
