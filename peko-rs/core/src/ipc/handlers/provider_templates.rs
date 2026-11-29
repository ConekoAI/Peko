//! `ModelDiscover`: the chat models an endpoint lists, read from the
//! endpoint with the given key, so a model is chosen without knowing its
//! id. Nothing is stored; `ModelAdd` does that.
//!
//! `ProviderList` (ADR-132): the providers Peko names, so the endpoint
//! is chosen without opening a provider's docs. The bundled list, and
//! with a search the models.dev entries that name a base URL.
//!
//! Also answers the retired `ModelTemplates` with an empty list for
//! clients built against the old vendor preset gallery (ADR-068); its
//! shape carried models, so it stays empty rather than being revived.

use crate::ipc::handlers::RequestHandler;
use crate::ipc::packet::{ModelDiscoverArgs, ProviderInfo, RequestPacket, ResponsePacket};
use crate::ipc::response_sink::ResponseSink;
use crate::ipc::send_response::send_response;
use crate::ipc::server::PeerAddr;
use async_trait::async_trait;
use peko_auth::caller::CallerContext;
use peko_providers::discovery::{self, DiscoveredModel};
use peko_providers::validator::Validator;
use peko_providers::{ApiFormat, ModelConfig};

pub(crate) struct ProviderTemplatesHandler {
    /// Where suggestions come from (`PEKO_MODEL_SUGGESTIONS`), `None`
    /// when turned off.
    suggestions: Option<String>,
}

impl ProviderTemplatesHandler {
    pub(crate) fn new() -> Self {
        Self {
            suggestions: discovery::suggestions_source(),
        }
    }
}

/// The chat models the endpoint in `args` lists, with what its list
/// says about each and, from `suggestions` (a models.dev URL; `None`
/// for none), what the public catalog suggests.
pub(crate) async fn discover(
    args: ModelDiscoverArgs,
    suggestions: Option<&str>,
) -> Result<Vec<DiscoveredModel>, String> {
    let base_url = args.base_url.trim();
    if base_url.is_empty() {
        return Err("a base URL is required".to_string());
    }
    let api_format = ApiFormat::from_wire(args.api_format.trim())
        .ok_or_else(|| format!("unknown API format '{}'", args.api_format))?;
    let key = args
        .key
        .filter(|k| !k.trim().is_empty())
        .map(|k| secrecy::SecretString::from(k.trim().to_string()));
    let mut probe = ModelConfig::new("discover", api_format, base_url, String::new());
    probe.requires_key = key.is_some();
    let mut models = Validator::list_models(&probe, key.as_ref()).await?;
    if let Some(catalog) = match suggestions {
        Some(source) => discovery::suggestions(source).await,
        None => None,
    } {
        catalog.apply(base_url, &mut models);
    }
    Ok(models)
}

/// The providers matching `search` (all the bundled ones without it),
/// with models.dev's when a search is given and `suggestions` names a
/// source. An unreachable catalog leaves the bundled matches.
pub(crate) async fn providers(
    search: Option<&str>,
    suggestions: Option<&str>,
) -> Vec<ProviderInfo> {
    let query = search.unwrap_or_default().trim();
    let more = match suggestions {
        Some(source) if !query.is_empty() => discovery::suggestions(source).await,
        _ => None,
    };
    peko_providers::provider_list::search(query, more.as_deref())
        .iter()
        .map(ProviderInfo::from)
        .collect()
}

#[async_trait]
impl RequestHandler for ProviderTemplatesHandler {
    fn domain(&self) -> &'static str {
        "provider_templates"
    }
    fn matches(&self, request: &RequestPacket) -> bool {
        matches!(
            request,
            RequestPacket::ModelTemplates { .. }
                | RequestPacket::ModelDiscover { .. }
                | RequestPacket::ProviderList { .. }
        )
    }
    async fn handle(
        &self,
        request: RequestPacket,
        _caller: &CallerContext,
        sink: &dyn ResponseSink,
        _peer: &PeerAddr,
    ) -> anyhow::Result<()> {
        let response = match request {
            RequestPacket::ModelTemplates { request_id } => ResponsePacket::ModelTemplates {
                request_id,
                presets: vec![],
            },
            RequestPacket::ProviderList { request_id, search } => {
                ResponsePacket::ProviderListResult {
                    request_id,
                    providers: providers(search.as_deref(), self.suggestions.as_deref()).await,
                }
            }
            RequestPacket::ModelDiscover { request_id, args } => {
                match discover(args, self.suggestions.as_deref()).await {
                    Ok(models) => ResponsePacket::ModelsDiscovered {
                        request_id,
                        models: models.iter().map(|m| m.id.clone()).collect(),
                        details: models.into_iter().map(Into::into).collect(),
                    },
                    Err(message) => ResponsePacket::Error {
                        request_id,
                        message,
                    },
                }
            }
            _ => unreachable!("ProviderTemplatesHandler::matches allowed an unhandled variant"),
        };
        send_response(sink, response).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    struct CaptureSink(Arc<Mutex<Vec<u8>>>);
    #[async_trait]
    impl ResponseSink for CaptureSink {
        async fn send_bytes(&self, bytes: &[u8]) -> std::io::Result<()> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(())
        }
    }

    #[tokio::test]
    async fn legacy_discovery_returns_empty_presets() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = CaptureSink(bytes.clone());
        ProviderTemplatesHandler { suggestions: None }
            .handle(
                RequestPacket::ModelTemplates { request_id: 51 },
                &CallerContext::local(),
                &sink,
                &PeerAddr::Ip("127.0.0.1:0".parse().unwrap()),
            )
            .await
            .unwrap();
        let response: serde_json::Value = serde_json::from_slice(&bytes.lock().unwrap()).unwrap();
        assert_eq!(response["type"], "model_templates");
        assert_eq!(response["request_id"], 51);
        assert_eq!(response["presets"], serde_json::json!([]));
    }

    #[tokio::test]
    async fn the_provider_list_is_the_bundled_one_without_a_search() {
        let response = respond(RequestPacket::ProviderList {
            request_id: 7,
            search: None,
        })
        .await;
        assert_eq!(response["type"], "provider_list_result");
        let providers = response["providers"].as_array().unwrap();
        assert_eq!(
            providers.len(),
            peko_providers::provider_list::bundled().len()
        );
        let openai = providers.iter().find(|p| p["id"] == "openai").unwrap();
        assert_eq!(openai["base_url"], "https://api.openai.com/v1");
        assert_eq!(openai["api_format"], "openai_responses");
        assert_eq!(openai["auth"], serde_json::json!(["key"]));
        let plan = providers
            .iter()
            .find(|p| p["id"] == "openai-chatgpt-plan")
            .unwrap();
        assert_eq!(plan["auth"], serde_json::json!(["plan"]));
        assert_eq!(plan["base_url"], openai["base_url"]);
        assert!(plan.get("key_url").is_none());
        assert_eq!(openai["source"], "bundled");
        assert_eq!(openai["has_balance"], false);
        let deepseek = providers.iter().find(|p| p["id"] == "deepseek").unwrap();
        assert_eq!(deepseek["has_balance"], true);
        // Where it is and how it is paid for; never which models.
        for p in providers {
            let keys: Vec<&str> = p.as_object().unwrap().keys().map(String::as_str).collect();
            for key in &keys {
                assert!(
                    [
                        "id",
                        "name",
                        "base_url",
                        "api_format",
                        "auth",
                        "key_url",
                        "has_balance",
                        "source"
                    ]
                    .contains(key),
                    "unexpected field {key}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_search_adds_models_dev_providers_that_name_a_url() {
        let addr = serve(
            r#"{"acme":{"name":"Acme AI","api":"https://api.acme.example/v1","npm":"@ai-sdk/openai-compatible","models":{}},
                "acme-nowhere":{"name":"Acme Nowhere","models":{}}}"#,
        )
        .await;
        let response = respond_with(
            RequestPacket::ProviderList {
                request_id: 8,
                search: Some("acme".into()),
            },
            Some(format!("http://{addr}/api.json")),
        )
        .await;
        let providers = response["providers"].as_array().unwrap();
        assert_eq!(providers.len(), 1, "{providers:?}");
        assert_eq!(providers[0]["base_url"], "https://api.acme.example/v1");
        assert_eq!(providers[0]["source"], "models_dev");

        // With suggestions off, a search still filters the bundled list.
        let response = respond(RequestPacket::ProviderList {
            request_id: 9,
            search: Some("deepseek".into()),
        })
        .await;
        assert_eq!(response["providers"].as_array().unwrap().len(), 1);
    }

    async fn respond(request: RequestPacket) -> serde_json::Value {
        respond_with(request, None).await
    }

    async fn respond_with(
        request: RequestPacket,
        suggestions: Option<String>,
    ) -> serde_json::Value {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let sink = CaptureSink(bytes.clone());
        ProviderTemplatesHandler { suggestions }
            .handle(
                request,
                &CallerContext::local(),
                &sink,
                &PeerAddr::Ip("127.0.0.1:0".parse().unwrap()),
            )
            .await
            .unwrap();
        let bytes = bytes.lock().unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// A server that answers every request with `body`.
    async fn serve(body: &'static str) -> std::net::SocketAddr {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        addr
    }

    fn discover_at(addr: std::net::SocketAddr) -> RequestPacket {
        RequestPacket::ModelDiscover {
            request_id: 8,
            args: ModelDiscoverArgs {
                base_url: format!("http://{addr}"),
                api_format: "openai_completions".into(),
                key: Some("sk-test".into()),
            },
        }
    }

    #[tokio::test]
    async fn discover_lists_the_endpoints_chat_models() {
        let addr = serve(
            r#"{"data":[{"id":"text-embedding-3-small"},{"id":"gpt-4o"},{"id":"gpt-5","context_length":400000}]}"#,
        )
        .await;
        let r = respond(discover_at(addr)).await;
        assert_eq!(r["type"], "models_discovered", "{r}");
        assert_eq!(r["models"], serde_json::json!(["gpt-4o", "gpt-5"]));
        assert_eq!(
            r["details"],
            serde_json::json!([
                {"id": "gpt-4o"},
                {"id": "gpt-5", "reported": {"context_window": 400_000}}
            ])
        );
    }

    #[tokio::test]
    async fn discover_adds_what_the_catalog_suggests() {
        let endpoint = serve(r#"{"data":[{"id":"glm-5.4"},{"id":"gpt-5"}]}"#).await;
        let catalog = serve(
            r#"{"openai":{"models":{"gpt-5":{"reasoning":true,"tool_call":true,
                "reasoning_options":[{"type":"effort","values":["low","high"]}],
                "limit":{"context":400000,"output":128000},
                "canonical_model_id":"openai/gpt-5"}}}}"#,
        )
        .await;
        let r = respond_with(
            discover_at(endpoint),
            Some(format!("http://{catalog}/api.json")),
        )
        .await;
        assert_eq!(r["details"][0], serde_json::json!({"id": "glm-5.4"}), "{r}");
        assert_eq!(
            r["details"][1]["suggested"],
            serde_json::json!({
                "context_window": 400_000, "max_output_tokens": 128_000, "tools": true,
                "thinking": {"supported": true, "efforts": ["low", "high"]}
            })
        );
    }

    #[tokio::test]
    async fn discover_refuses_what_it_cannot_reach() {
        let r = respond(RequestPacket::ModelDiscover {
            request_id: 9,
            args: ModelDiscoverArgs {
                base_url: "https://example.com/v1".into(),
                api_format: "nope".into(),
                key: None,
            },
        })
        .await;
        assert_eq!(r["type"], "error");
        assert_eq!(r["message"], "unknown API format 'nope'");
        let r = respond(RequestPacket::ModelDiscover {
            request_id: 10,
            args: ModelDiscoverArgs::default(),
        })
        .await;
        assert_eq!(r["message"], "a base URL is required");
    }

    #[test]
    fn a_discover_request_never_prints_its_key() {
        let args = ModelDiscoverArgs {
            key: Some("sk-ant-secret".into()),
            ..Default::default()
        };
        assert!(!format!("{args:?}").contains("secret"));
    }
}
