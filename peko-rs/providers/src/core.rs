//! Unified provider implementation
//!
//! This module provides a single provider implementation that works with
//! any `ApiAdapter`. All provider-specific logic is delegated to the adapter.

use crate::adapters::{AnyAdapter, ApiAdapter};
use crate::transport::HttpClient;
use futures::StreamExt;
use peko_provider_api::clamp_openai_prompt_cache_key;
use peko_provider_api::CacheRetention;
use peko_provider_api::{ChatOptions, ChatResponse, LlmMessage, StreamEvent, ToolDefinition};
use std::pin::Pin;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::info;

/// Slim options carried alongside the HTTP client.
///
/// Replaces the old `ProviderConfig` shape. The catalog is the
/// single source of truth for models; the only fields the
/// `Provider` struct itself needs are the six below.
#[derive(Debug, Clone)]
pub struct ProviderRuntimeOptions {
    /// Catalog-declared default model id, surfaced through
    /// `Provider::model_id()` for legacy callers.
    pub default_model_id: String,
    /// The catalog entry this provider was built from (`ModelConfig::id`),
    /// when it came from the catalog. The usage record names calls by it
    /// (ADR-141 D1): the wire model id alone doesn't say which entry.
    pub catalog_id: Option<String>,
    /// Catalog-declared context window, used by the agentic loop.
    pub context_window: Option<u32>,
    /// Per-request HTTP timeout, in seconds.
    pub timeout_seconds: u64,
    /// Number of retries for transient transport failures.
    pub max_retries: u32,
    /// Initial backoff between retries, in milliseconds.
    pub retry_delay_ms: u64,
    /// Per-model extra HTTP headers from the catalog entry, e.g.
    /// `anthropic-beta: interleaved-thinking-2025-05-08` or
    /// `OpenAI-Organization`. Merged with the adapter's built-in
    /// headers (e.g. `anthropic-version`); model-level headers
    /// win on name conflict so a user override is honored.
    pub extra_headers: Vec<(String, String)>,
    /// Stable session identifier used as the prompt-cache key
    /// (`prompt_cache_key` on OpenAI, `metadata.user_id` on
    /// Anthropic). When `None`, the provider's automatic
    /// prefix-detection is relied on. F23.
    pub session_id: Option<String>,
    /// Prompt-cache retention policy (F23). `Default` lets the
    /// provider pick its own TTL; `Long` requests the longest TTL
    /// the provider supports; `None` disables cache markers and
    /// session-affinity fields entirely.
    pub cache_retention: CacheRetention,
    /// F40: jitter fraction applied to the computed backoff
    /// (`[1-jitter, 1+jitter]` uniform band). `None` keeps the
    /// pre-F40 deterministic behavior; `Some(0.1)` matches codex's
    /// ±10% default. The factory wires `Some(crate::factory::PROVIDER_JITTER)`
    /// into every provider it constructs.
    pub retry_jitter: Option<f64>,
    /// PR 2 / `feature/model-first-config`: declarative capability
    /// descriptor (vision, audio, tools, streaming, thinking,
    /// json_mode, pricing). Copied from `ModelConfig::spec` when
    /// the factory builds the provider; surfaced through
    /// `Provider::spec()` and `ProviderView::spec()` so the
    /// engine's spec gate can refuse requests that would hit a
    /// capability the model doesn't have. `None` keeps the
    /// pre-PR-2 behaviour (no gate), which matches any model
    /// entry written before the spec was plumbed.
    pub spec: Option<crate::spec::ModelSpec>,
    /// How hard the model thinks on every turn (`ModelConfig::effort`);
    /// `None` sends no effort.
    pub thinking_effort: peko_provider_api::ThinkingEffort,
    /// The model's reply ceiling (`ModelConfig::max_output_tokens`);
    /// `None` when not known.
    pub max_output_tokens: Option<u32>,
}

impl Default for ProviderRuntimeOptions {
    fn default() -> Self {
        Self {
            default_model_id: String::new(),
            catalog_id: None,
            context_window: None,
            timeout_seconds: 300,
            max_retries: 3,
            retry_delay_ms: 1000,
            extra_headers: Vec::new(),
            session_id: None,
            cache_retention: CacheRetention::Default,
            retry_jitter: None,
            spec: None,
            thinking_effort: peko_provider_api::ThinkingEffort::None,
            max_output_tokens: None,
        }
    }
}

/// Unified provider
///
/// Works with any `ApiAdapter` to provide LLM functionality.
/// All provider-specific formatting is handled by the adapter.
///
/// **Model is no longer stored on the adapter.** `Provider` retains
/// `default_model_id` from `ProviderRuntimeOptions` for legacy
/// callers, but every public `chat*` method accepts an explicit
/// `model_id` parameter that is threaded into the adapter's
/// `build_request`/`parse_response`/`parse_sse_event` calls.
#[derive(Clone)]
pub struct Provider {
    client: HttpClient,
    adapter: AnyAdapter,
    options: ProviderRuntimeOptions,
}

/// Merge the adapter's built-in headers with the catalog entry's
/// per-model overrides. Adapter headers come first; model headers
/// come second and win on header-name conflict so a user override
/// (e.g. a newer `anthropic-version`) is honored. Comparison is
/// case-insensitive to match HTTP/1.1 header semantics.
fn merge_extra_headers(
    adapter: &AnyAdapter,
    model_headers: &[(String, String)],
) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = adapter.extra_headers();
    for (name, value) in model_headers {
        let needle = name.to_ascii_lowercase();
        if let Some(existing) = out
            .iter_mut()
            .find(|(n, _)| n.to_ascii_lowercase() == needle)
        {
            existing.1 = value.clone();
        } else {
            out.push((name.clone(), value.clone()));
        }
    }
    out
}

/// Build the prompt-cache fields on `ChatOptions` from the runtime
/// options. When the adapter does not support cache control, both
/// fields are left at their defaults (`CacheRetention::Default`,
/// `prompt_cache_key: None`) so legacy callers keep their current
/// wire shape.
///
/// OpenAI's `prompt_cache_key` is clamped to 64 UTF-32 chars per
/// OpenAI's spec; Anthropic accepts any length and we forward the
/// session id verbatim (its adapters map to `metadata.user_id`).
fn project_cache_options(
    adapter: &AnyAdapter,
    options: &ProviderRuntimeOptions,
) -> (CacheRetention, Option<String>) {
    if !adapter.supports_prompt_cache_control() {
        return (CacheRetention::Default, None);
    }
    let prompt_cache_key = options
        .session_id
        .as_deref()
        .map(clamp_openai_prompt_cache_key);
    (options.cache_retention, prompt_cache_key)
}

impl Provider {
    /// Authenticate every request with a token from `source` instead of
    /// a static key (an OAuth sign-in whose tokens renew).
    #[must_use]
    pub fn with_token_source(
        mut self,
        source: std::sync::Arc<dyn peko_provider_api::TokenSource>,
    ) -> Self {
        self.client = self
            .client
            .with_auth(crate::transport::AuthConfig::Source(source));
        self
    }

    /// Create a new provider
    pub fn new(
        adapter: AnyAdapter,
        api_key: impl Into<String>,
        options: ProviderRuntimeOptions,
    ) -> anyhow::Result<Self> {
        let api_key = api_key.into();

        // Mock adapter does not need a real HTTP client or API key
        let merged_headers = merge_extra_headers(&adapter, &options.extra_headers);
        let client = if matches!(adapter, AnyAdapter::Mock(_)) {
            HttpClient::with_headers(
                adapter.base_url(),
                adapter.auth_config(&api_key),
                options.timeout_seconds,
                merged_headers,
            )?
        } else {
            // An empty key means a keyless endpoint (`requires_key =
            // false`, `peko model add --no-key`); the HTTP client then
            // sends no auth header. Whether a model may go without a key
            // is decided earlier, by `LlmResolver::resolve_api_key`.
            let auth = adapter.auth_config(&api_key);
            let mut client = HttpClient::with_headers(
                adapter.base_url(),
                auth,
                options.timeout_seconds,
                merged_headers,
            )?;

            // Wire retry policy from the runtime options.
            if let Some(mut retry_policy) = crate::transport::RetryPolicy::from_config(
                options.max_retries,
                options.retry_delay_ms,
            ) {
                // F40: apply the configured jitter band (defaults to
                // the pre-F40 deterministic behavior when `None`).
                if let Some(jitter) = options.retry_jitter {
                    retry_policy = retry_policy.with_jitter(jitter);
                }
                client = client.with_retry_policy(retry_policy);
            }

            // F40a: install the adapter's rate-limit parser so the
            // `HttpClient` captures a `RateLimitSnapshot` on every
            // non-success response. The default `None` keeps the
            // pre-F40a path (no parser, no snapshot). Anthropic →
            // `AnthropicRateLimitParser`; OpenAI Chat Completions
            // and OpenAI Responses → `OpenAiRateLimitParser`;
            // OpenAI-compatible proxies → `StandardRateLimitParser`.
            if let Some(parser) = adapter.rate_limit_parser() {
                client = client.with_rate_limit_parser(parser);
            }

            // ADR-132 D4: keep what successful replies say is left.
            if !options.default_model_id.is_empty() {
                client = client.with_limits_key(crate::limits::key(
                    adapter.base_url(),
                    &options.default_model_id,
                ));
            }

            client
        };

        let model_name = if options.default_model_id.is_empty() {
            "<unset — pass model_id per request>".to_string()
        } else {
            options.default_model_id.clone()
        };

        info!(
            "{} provider initialized (default model: {})",
            adapter.name(),
            model_name
        );

        Ok(Self {
            client,
            adapter,
            options,
        })
    }

    /// Provider name
    #[must_use]
    pub fn name(&self) -> &str {
        self.adapter.name()
    }

    /// Resolve the model id this provider should use when callers
    /// don't pass one explicitly. Pulled from the runtime options
    /// (which the factory sets to the catalog entry's declared
    /// `model_id`).
    #[must_use]
    pub fn model_id(&self) -> String {
        self.options.default_model_id.clone()
    }

    /// Catalog-declared context window, if any.
    #[must_use]
    pub fn context_window(&self) -> Option<u32> {
        self.options.context_window
    }

    /// The catalog entry this provider was built from, if any.
    #[must_use]
    pub fn catalog_id(&self) -> Option<&str> {
        self.options.catalog_id.as_deref()
    }

    /// Borrow the resolved runtime options (model id, context
    /// window, headers, …). Useful for tests that want to assert
    /// how the catalog entry was projected onto the live provider.
    #[must_use]
    pub fn options(&self) -> &ProviderRuntimeOptions {
        &self.options
    }

    /// Override the provider's `default_model_id`, returning a new
    /// `Provider` with the same client/adapter and the new model id.
    ///
    /// Used by `Agent::new_with_shared_executor_with_model_override` when a spawn
    /// inherits the parent's provider but needs to dispatch
    /// requests against a different catalog id (multi-model
    /// subagents, Phase 1 of `feature/multi-model-subagents`). The
    /// options struct is otherwise unchanged — same context
    /// window, same headers, same spec — so callers that pre-flown
    /// the spec via `provider.spec()` see the new id paired with
    /// the original `ModelSpec`.
    #[must_use]
    pub fn with_model_id(mut self, model_id: impl Into<String>) -> Self {
        self.options.default_model_id = model_id.into();
        // No longer the entry it was built from.
        self.options.catalog_id = None;
        self
    }

    /// PR 2 / `feature/model-first-config`: declarative capability
    /// descriptor copied from `ModelConfig::spec` at factory time.
    /// Returns `None` for entries written before PR 1; the engine
    /// treats that as "no gate" (pre-PR-2 behavior).
    #[must_use]
    pub fn spec(&self) -> Option<crate::spec::ModelSpec> {
        self.options.spec
    }

    /// The effort set on the model's catalog entry.
    #[must_use]
    pub fn thinking_effort(&self) -> peko_provider_api::ThinkingEffort {
        self.options.thinking_effort
    }

    /// The model's reply ceiling from its catalog entry, if known.
    #[must_use]
    pub fn max_output_tokens(&self) -> Option<u32> {
        self.options.max_output_tokens
    }

    /// Check if this provider supports native tool calling
    #[must_use]
    pub fn supports_native_tools(&self) -> bool {
        self.adapter.supports_native_tools()
    }

    /// Whether this provider's adapter emits prompt-cache markers
    /// (`cache_control` blocks for Anthropic, `prompt_cache_key` for
    /// OpenAI) when the caller supplies a `prompt_cache_key` or
    /// `cache_retention != None`. Mock adapters return `false`.
    #[must_use]
    pub fn supports_prompt_cache_control(&self) -> bool {
        self.adapter.supports_prompt_cache_control()
    }

    /// ADR-061 (D3): one-shot, tool-free chat completion with
    /// caller-owned [`ChatOptions`].
    ///
    /// Unlike [`chat_with_tools`](Self::chat_with_tools), the request is
    /// built with `tools: None`, so the wire payload carries no tool
    /// surface at all (an empty `&[]` would still serialize
    /// `"tools": []` + `tool_choice`). The caller controls the options
    /// (`max_tokens`, …), except that its `cache_retention` /
    /// `prompt_cache_key` are overridden by the runtime-options
    /// projection.
    ///
    /// No session persistence, no streaming, no tool-calling loop —
    /// one request, one response. This is the completion-mode engine
    /// of the `ModelCall` built-in.
    pub async fn chat_response_with_options(
        &self,
        system_prompt: Option<&str>,
        message: &str,
        model: &str,
        options: &ChatOptions,
    ) -> anyhow::Result<ChatResponse> {
        let mut options = options.clone();
        let messages: Vec<LlmMessage> = if let Some(system) = system_prompt {
            vec![LlmMessage::system(system), LlmMessage::user(message)]
        } else {
            vec![LlmMessage::user(message)]
        };

        let (cache_retention, prompt_cache_key) =
            project_cache_options(&self.adapter, &self.options);
        options.cache_retention = cache_retention;
        options.prompt_cache_key = prompt_cache_key;

        if let AnyAdapter::Mock(mock) = &self.adapter {
            return mock.chat_with_tools(model, &messages, None, &options);
        }

        self.whole_reply(model, &messages, None, &options).await
    }

    /// One request, the reply in one piece.
    ///
    /// A ChatGPT plan (ADR-115) refuses a request that does not stream
    /// ("Stream must be set to true"), so there the reply is streamed
    /// and put together here.
    async fn whole_reply(
        &self,
        model_id: &str,
        messages: &[LlmMessage],
        tools: Option<&[ToolDefinition]>,
        options: &ChatOptions,
    ) -> anyhow::Result<ChatResponse> {
        let must_stream = self.client.uses_token_source()
            && matches!(self.adapter, AnyAdapter::OpenAiResponses(_));
        let (path, body) =
            self.adapter
                .build_request(model_id, messages, tools, options, must_stream)?;
        let headers = self.request_headers(model_id, options);
        let response: serde_json::Value = if must_stream {
            let stream = self.client.post_stream(&path, &body, &headers).await?;
            crate::adapters::openai_responses::collect_response(
                crate::transport::sse::SseParser::parse_stream(stream),
            )
            .await?
        } else {
            self.client.post_json(&path, &body, &headers).await?
        };
        self.adapter.parse_response(model_id, response)
    }

    /// Chat with native tool calling support (blocking)
    ///
    /// `model_id` is the wire-format model identifier; it is threaded
    /// into the adapter for this call only.
    pub async fn chat_with_tools(
        &self,
        model_id: &str,
        messages: &[LlmMessage],
        tools: &[ToolDefinition],
        options: &ChatOptions,
    ) -> anyhow::Result<ChatResponse> {
        // Short-circuit to mock adapter when testing
        if let AnyAdapter::Mock(mock) = &self.adapter {
            return mock.chat_with_tools(model_id, messages, Some(tools), options);
        }

        self.whole_reply(model_id, messages, Some(tools), options)
            .await
    }

    /// The headers one request carries beside the client's own.
    ///
    /// On a ChatGPT plan `prompt_cache_key` alone does not keep a
    /// conversation on one of OpenAI's servers, and each has a cache of its
    /// own: most follow-up requests found nothing there. `session_id` does.
    fn request_headers(&self, model_id: &str, options: &ChatOptions) -> Vec<(String, String)> {
        let mut headers = self.adapter.extra_request_headers(model_id, options);
        if self.client.uses_token_source()
            && matches!(self.adapter, AnyAdapter::OpenAiResponses(_))
            && options.cache_retention.is_enabled()
        {
            if let Some(key) = &options.prompt_cache_key {
                headers.push(("session_id".to_string(), key.clone()));
            }
        }
        headers
    }

    /// Stream chat with native tool calling support
    pub async fn stream_with_tools(
        &self,
        model_id: &str,
        messages: &[LlmMessage],
        tools: &[ToolDefinition],
        options: &ChatOptions,
    ) -> anyhow::Result<Pin<Box<dyn futures::Stream<Item = anyhow::Result<StreamEvent>> + Send>>>
    {
        // Short-circuit to mock adapter when testing
        if let AnyAdapter::Mock(mock) = &self.adapter {
            return mock.stream_with_tools(model_id, messages, Some(tools), options);
        }

        let (path, body) =
            self.adapter
                .build_request(model_id, messages, Some(tools), options, true)?;
        let per_request_headers = self.request_headers(model_id, options);
        let stream = self
            .client
            .post_stream(&path, &body, &per_request_headers)
            .await?;

        // Parse SSE and convert to StreamEvent using a channel-based approach
        let adapter = self.adapter.clone();
        let model_id_owned = model_id.to_string();
        let (tx, rx) = mpsc::channel::<anyhow::Result<StreamEvent>>(100);

        tokio::spawn(async move {
            let mut sse_stream = crate::transport::sse::SseParser::parse_stream(stream);
            let mut ended = false;
            while let Some(result) = sse_stream.next().await {
                // The OpenAI-style `[DONE]` sentinel and the Anthropic-style
                // `message_stop` event (which `parse_sse_event` maps to
                // `StreamEvent::Done`) both mark the logical end of the
                // stream. Some providers hold the HTTP connection open
                // (keep-alive) after emitting them instead of closing the
                // byte stream, so relying on `sse_stream.next()` returning
                // `None` to terminate can block forever — stalling the
                // agentic loop and hanging `peko send` after the final
                // token. Stop once the canonical Done has been forwarded.
                // Adapters emit Done after the response's usage (the
                // Chat Completions adapter holds a finish until its
                // usage chunk), so usage is still delivered. Providers
                // that neither emit a Done event nor
                // close the connection will still hang; the only safe
                // mitigation there is the per-request HTTP timeout.
                let is_openai_done = matches!(&result, Ok(event) if event.data.trim() == "[DONE]");

                // One SSE chunk can yield several events: the one
                // `parse_sse_event` returns, then any it queued.
                let mut outputs: Vec<anyhow::Result<StreamEvent>> = match result {
                    Ok(event) => match adapter.parse_sse_event(&model_id_owned, &event.data) {
                        Ok(first) => first.into_iter().map(Ok).collect(),
                        Err(e) => vec![Err(e)],
                    },
                    Err(e) => vec![Err(e)],
                };
                outputs.extend(adapter.take_pending_events().into_iter().map(Ok));

                let mut is_done_event = false;
                let mut closed = false;
                for output in outputs {
                    is_done_event |= matches!(&output, Ok(crate::StreamEvent::Done { .. }));
                    if tx.send(output).await.is_err() {
                        closed = true;
                        break;
                    }
                }

                if closed || is_openai_done || is_done_event {
                    ended = true;
                    break;
                }
            }
            // The byte stream ended before its terminator: forward
            // whatever the parser still holds (a held finish).
            if !ended {
                for event in adapter.end_of_stream() {
                    if tx.send(Ok(event)).await.is_err() {
                        break;
                    }
                }
            }
            // tx dropped here, closing the channel
        });

        Ok(Box::pin(ReceiverStream::new(rx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::openai::OpenAiAdapter;
    use crate::mock::MockAdapter;
    use peko_message::ContentBlock;

    fn runtime_options() -> ProviderRuntimeOptions {
        ProviderRuntimeOptions {
            default_model_id: "gpt-4o-mini".to_string(),
            context_window: None,
            timeout_seconds: 300,
            max_retries: 3,
            retry_delay_ms: 1000,
            ..Default::default()
        }
    }

    /// A tool call an OpenAI-format server sends whole in one chunk
    /// reaches the stream as a completed call, before `Done`.
    #[tokio::test]
    async fn a_whole_tool_call_in_one_chunk_reaches_the_stream() {
        use std::io::{BufRead, Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let call = serde_json::json!({"choices":[{"delta":{"role":"assistant","tool_calls":[{
                "index":0,"id":"call_1","type":"function",
                "function":{"name":"Bash","arguments":"{\"command\":\"date\"}"}}]},
                "finish_reason":null}]});
            let finish = serde_json::json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}],
                "usage":{"prompt_tokens":3,"completion_tokens":2,"total_tokens":5}});
            let sse = format!("data: {call}\n\ndata: {finish}\n\ndata: [DONE]\n\n");
            let mut socket = reader.into_inner();
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                sse.len()
            )
            .unwrap();
        });
        let provider = Provider::new(
            AnyAdapter::OpenAi(OpenAiAdapter::new().with_base_url(url)),
            "test-only-key",
            runtime_options(),
        )
        .unwrap();
        let mut stream = provider
            .stream_with_tools("m", &[], &[], &ChatOptions::default())
            .await
            .unwrap();
        let mut events = Vec::new();
        while let Some(event) =
            tokio::time::timeout(std::time::Duration::from_secs(5), stream.next())
                .await
                .unwrap()
        {
            events.push(event.unwrap());
        }
        server.join().unwrap();
        let end = events
            .iter()
            .position(|e| matches!(e, StreamEvent::ToolCallEnd { .. }))
            .expect("the call reaches the stream");
        let done = events
            .iter()
            .position(|e| matches!(e, StreamEvent::Done { .. }))
            .expect("the stream finishes");
        assert!(end < done);
        assert!(matches!(
            &events[done],
            StreamEvent::Done {
                stop_reason: crate::StopReason::ToolUse
            }
        ));
        assert!(events
            .iter()
            .any(|e| matches!(e, StreamEvent::Usage { total: 5, .. })));
    }

    struct PlanToken;

    impl peko_provider_api::TokenSource for PlanToken {
        fn token(&self) -> peko_provider_api::TokenFuture<'_> {
            Box::pin(async { Ok(secrecy::SecretString::from("plan-token")) })
        }
    }

    /// A Responses endpoint on this computer that answers one request with
    /// `reply`, and the request body it got.
    fn responses_server(
        content_type: &'static str,
        reply: String,
    ) -> (String, std::thread::JoinHandle<serde_json::Value>) {
        use std::io::{BufRead, Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            write!(
                reader.into_inner(),
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            serde_json::from_slice(&body).unwrap()
        });
        (url, server)
    }

    fn responses_provider(url: &str) -> Provider {
        let adapter =
            crate::adapters::openai_responses::OpenAiResponsesAdapter::new().with_base_url(url);
        let mut options = runtime_options();
        options.max_retries = 0;
        Provider::new(AnyAdapter::OpenAiResponses(adapter), "key", options).unwrap()
    }

    fn sse(events: &[serde_json::Value]) -> String {
        events.iter().map(|e| format!("data: {e}\n\n")).collect()
    }

    /// A ChatGPT plan refuses requests that do not stream. Its closing
    /// event may leave `output` empty.
    #[tokio::test]
    async fn a_plan_gets_a_whole_reply_from_a_stream() {
        let usage = serde_json::json!({"input_tokens":10,"output_tokens":5,"total_tokens":15});
        let reply = sse(&[
            serde_json::json!({"type":"response.created","response":{}}),
            serde_json::json!({"type":"response.output_text.delta","output_index":0,"delta":"al"}),
            serde_json::json!({"type":"response.output_item.done","output_index":0,"item":{
                "type":"message","content":[{"type":"output_text","text":"allow"}]}}),
            serde_json::json!({"type":"response.incomplete","response":{"output":[],"usage":usage,
                "incomplete_details":{"reason":"max_output_tokens"}}}),
        ]);
        let (url, server) = responses_server("text/event-stream", reply);
        let provider = responses_provider(&url).with_token_source(std::sync::Arc::new(PlanToken));
        let got = provider
            .chat_response_with_options(Some("review"), "this", "m", &ChatOptions::default())
            .await
            .unwrap();
        assert_eq!(server.join().unwrap()["stream"], true);
        assert!(matches!(&got.content[..], [ContentBlock::Text { text }] if text == "allow"));
        assert_eq!(got.stop_reason, crate::StopReason::Length);
        assert_eq!((got.usage.input, got.usage.output), (10, 5));

        let reply = sse(&[
            serde_json::json!({"type":"response.output_item.done","output_index":0,"item":{
                "type":"function_call","call_id":"c1","name":"Read","arguments":"{\"a\":1}"}}),
            serde_json::json!({"type":"response.completed","response":{"output":[],"usage":usage}}),
        ]);
        let (url, server) = responses_server("text/event-stream", reply);
        let provider = responses_provider(&url).with_token_source(std::sync::Arc::new(PlanToken));
        let got = provider
            .chat_with_tools("m", &[LlmMessage::user("go")], &[], &ChatOptions::default())
            .await
            .unwrap();
        assert_eq!(server.join().unwrap()["stream"], true);
        assert_eq!(got.tool_calls.len(), 1);
        assert_eq!(got.stop_reason, crate::StopReason::ToolUse);
    }

    /// A reply that failed or was cut short is an error, not a short reply.
    #[tokio::test]
    async fn a_plan_reply_that_does_not_finish_is_an_error() {
        let item = serde_json::json!({"type":"response.output_item.done","item":{
            "type":"message","content":[{"type":"output_text","text":"allow"}]}});
        let failed = serde_json::json!({"type":"response.failed","response":{"error":{
            "code":"server_error","message":"oops"}}});
        for (events, says) in [
            (vec![item.clone(), failed], "oops"),
            (vec![item], "ended before"),
        ] {
            let (url, server) = responses_server("text/event-stream", sse(&events));
            let provider =
                responses_provider(&url).with_token_source(std::sync::Arc::new(PlanToken));
            let err = provider
                .chat_response_with_options(None, "this", "m", &ChatOptions::default())
                .await
                .unwrap_err();
            server.join().unwrap();
            assert!(format!("{err:#}").contains(says), "{err:#}");
        }
    }

    /// A plan names the conversation in a header too, so that it stays on
    /// the server that holds its cache. An API key does not.
    #[test]
    fn only_a_plan_sends_the_session_header() {
        let keyed = responses_provider("https://api.openai.com/v1");
        let plan = keyed
            .clone()
            .with_token_source(std::sync::Arc::new(PlanToken));
        let mut options = ChatOptions {
            cache_retention: CacheRetention::Default,
            prompt_cache_key: Some("s1".to_string()),
            ..ChatOptions::default()
        };
        let header = ("session_id".to_string(), "s1".to_string());
        assert_eq!(plan.request_headers("m", &options), [header]);
        assert!(keyed.request_headers("m", &options).is_empty());
        options.cache_retention = CacheRetention::None;
        assert!(plan.request_headers("m", &options).is_empty());
    }

    /// With an API key the request stays as it was.
    #[tokio::test]
    async fn an_api_key_gets_a_whole_reply_without_a_stream() {
        let reply = serde_json::json!({"output":[{"type":"message","content":[
            {"type":"output_text","text":"ok"}]}],
            "usage":{"input_tokens":1,"output_tokens":1,"total_tokens":2}});
        let (url, server) = responses_server("application/json", reply.to_string());
        let got = responses_provider(&url)
            .chat_response_with_options(None, "this", "m", &ChatOptions::default())
            .await
            .unwrap();
        assert_eq!(server.join().unwrap()["stream"], false);
        assert!(matches!(&got.content[..], [ContentBlock::Text { text }] if text == "ok"));
    }

    #[tokio::test]
    async fn concurrent_http_streams_keep_tool_calls_and_usage_separate() {
        use std::io::{BufRead, Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::mpsc as control;
        use std::time::Duration;

        fn events(values: Vec<serde_json::Value>) -> String {
            values
                .into_iter()
                .map(|v| format!("data: {v}\n\n"))
                .collect()
        }
        fn accept(listener: &TcpListener) -> (TcpStream, String) {
            let (stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse::<usize>().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let request: serde_json::Value = serde_json::from_slice(&body).unwrap();
            (
                reader.into_inner(),
                request["model"].as_str().unwrap().to_string(),
            )
        }
        fn start(id: &str, name: &str, input: u64) -> String {
            events(vec![
                serde_json::json!({"type":"message_start","message":{"usage":{
                "input_tokens":input,"output_tokens":0,"cache_read_input_tokens":input*10}}}),
                serde_json::json!({"type":"content_block_start","index":0,"content_block":{
                    "type":"tool_use","id":id,"name":name,"input":{}}}),
            ])
        }
        fn finish(args: serde_json::Value) -> String {
            events(vec![
                serde_json::json!({"type":"content_block_delta","index":0,"delta":{
                "type":"input_json_delta","partial_json":args.to_string()}}),
                serde_json::json!({"type":"content_block_stop","index":0}),
                serde_json::json!({"type":"message_delta","usage":{"output_tokens":3}}),
                serde_json::json!({"type":"message_stop"}),
            ])
        }
        async fn next(
            stream: &mut Pin<Box<dyn futures::Stream<Item = anyhow::Result<StreamEvent>> + Send>>,
        ) -> StreamEvent {
            tokio::time::timeout(Duration::from_secs(5), stream.next())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let (advance, commands) = control::channel();
        let server = std::thread::spawn(move || {
            let (first, model) = accept(&listener);
            let (second, _) = accept(&listener);
            let (mut a, mut b) = if model == "a-stream" {
                (first, second)
            } else {
                (second, first)
            };
            let a_start = start("a-call", "Bash", 11);
            let b_start = start("b-call", "Read", 22);
            let a_finish = finish(serde_json::json!({"command":"worker"}));
            let b_finish = finish(serde_json::json!({"file_path":"supervisor"}));
            for (socket, length) in [
                (&mut a, a_start.len() + a_finish.len()),
                (&mut b, b_start.len() + b_finish.len()),
            ] {
                write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n").unwrap();
            }
            a.write_all(a_start.as_bytes()).unwrap();
            if commands.recv_timeout(Duration::from_secs(5)).is_err() {
                return;
            }
            b.write_all(b_start.as_bytes()).unwrap();
            if commands.recv_timeout(Duration::from_secs(5)).is_err() {
                return;
            }
            a.write_all(a_finish.as_bytes()).unwrap();
            if commands.recv_timeout(Duration::from_secs(5)).is_err() {
                return;
            }
            b.write_all(b_finish.as_bytes()).unwrap();
        });
        let provider = Provider::new(
            AnyAdapter::Anthropic(crate::adapters::AnthropicAdapter::new().with_base_url(url)),
            "test-only-key",
            runtime_options(),
        )
        .unwrap();
        let options = ChatOptions::default();
        // Poll the first request until its parser has cached identity/usage, then
        // start the second. Server acceptance order is therefore deterministic.
        let a_future = provider.stream_with_tools("a-stream", &[], &[], &options);
        let b_future = provider.stream_with_tools("b-stream", &[], &[], &options);
        let (a, b) = tokio::join!(a_future, b_future);
        let (mut a, mut b) = (a.unwrap(), b.unwrap());
        assert!(matches!(next(&mut a).await, StreamEvent::Start { .. }));
        assert!(matches!(
            next(&mut a).await,
            StreamEvent::ToolCallStart { .. }
        ));
        advance.send(()).unwrap();
        assert!(matches!(next(&mut b).await, StreamEvent::Start { .. }));
        assert!(matches!(
            next(&mut b).await,
            StreamEvent::ToolCallStart { .. }
        ));
        advance.send(()).unwrap();
        for (stream, id, name, args, input) in [
            (
                &mut a,
                "a-call",
                "Bash",
                serde_json::json!({"command":"worker"}),
                11,
            ),
            (
                &mut b,
                "b-call",
                "Read",
                serde_json::json!({"file_path":"supervisor"}),
                22,
            ),
        ] {
            assert!(
                matches!(next(stream).await, StreamEvent::ToolCallEnd { tool_call:
                ContentBlock::ToolCall { id: got_id, name: got_name, arguments: got_args }, .. }
                if got_id == id && got_name == name && got_args == args)
            );
            assert!(
                matches!(next(stream).await, StreamEvent::Usage { input: got_input,
                cache_read_input_tokens: cache, output:3, .. } if got_input == input + input*10 && cache == input*10)
            );
            assert!(matches!(next(stream).await, StreamEvent::Done { .. }));
            if id == "a-call" {
                advance.send(()).unwrap();
            }
        }
        server.join().unwrap();
    }

    #[test]
    fn test_provider_creation() {
        let adapter = AnyAdapter::OpenAi(OpenAiAdapter::new());
        let result = Provider::new(adapter, "test_key", runtime_options());
        assert!(result.is_ok());
    }

    /// A keyless endpoint builds a provider (the resolver decides
    /// whether a model may go without a key).
    #[test]
    fn test_provider_creation_accepts_empty_key() {
        let adapter = AnyAdapter::OpenAi(OpenAiAdapter::new());
        let result = Provider::new(adapter, "", runtime_options());
        assert!(result.is_ok(), "an empty key is a keyless endpoint");
    }

    #[test]
    fn model_id_returns_default_from_options() {
        let adapter = AnyAdapter::OpenAi(OpenAiAdapter::new());
        let opts = ProviderRuntimeOptions {
            default_model_id: "gpt-5-test".to_string(),
            context_window: None,
            timeout_seconds: 60,
            max_retries: 1,
            retry_delay_ms: 100,
            ..Default::default()
        };
        let provider = Provider::new(adapter, "test_key", opts).unwrap();
        assert_eq!(provider.model_id(), "gpt-5-test");
    }

    #[tokio::test]
    async fn mock_chat_with_tools_works() {
        let adapter = MockAdapter::new();
        adapter.queue_text("hello from mock");
        let provider = Provider::new(
            AnyAdapter::Mock(adapter.clone()),
            "any-key",
            runtime_options(),
        )
        .unwrap();

        let response = provider
            .chat_with_tools("mock-model", &[], &[], &ChatOptions::default())
            .await
            .unwrap();
        let text: String = response
            .content
            .into_iter()
            .filter_map(|cb| match cb {
                ContentBlock::Text { text } => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(text, "hello from mock");
        assert_eq!(adapter.recorded_requests().len(), 1);
    }
}
