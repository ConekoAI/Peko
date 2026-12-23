//! API adapters - convert between unified types and provider-specific formats
//!
//! Each adapter handles the specific JSON schema and behavior of one API type:
//! - `OpenAI`: Chat Completions API
//! - Anthropic: Messages API
//! - OpenAI-Compatible: Same as `OpenAI` with different base URL

use crate::mock::MockAdapter;
use crate::transport::AuthConfig;
use anyhow::Result;
use peko_provider_api::{
    ChatOptions, ChatResponse, ContentBlock, LlmMessage, MessageRole, StreamEvent, ToolDefinition,
};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub mod anthropic;
pub mod compat;
pub mod openai;
pub mod openai_responses;

pub use anthropic::AnthropicAdapter;
pub use compat::OpenAiCompatibleAdapter;
pub use openai::OpenAiAdapter;
pub use openai_responses::OpenAiResponsesAdapter;

/// The text an adapter sends in place of an audio or video block its API
/// format cannot carry (ADR-088).
pub(crate) fn media_omitted_note(mime_type: &str) -> String {
    format!("[A {mime_type} attachment was left out: this API cannot carry it.]")
}

/// The call a model made with `arguments` as its JSON text. None at all is
/// `{}`: a tool without parameters may be called without any. Text that is
/// not valid JSON (a reply cut off partway through the call) makes no call:
/// it is dropped, not run with guessed arguments.
pub(crate) fn tool_call(id: String, name: String, arguments: &str) -> Option<ContentBlock> {
    let arguments = if arguments.trim().is_empty() {
        serde_json::json!({})
    } else {
        match serde_json::from_str(arguments) {
            Ok(arguments) => arguments,
            Err(_) => {
                tracing::warn!(
                    tool = %name,
                    call = %id,
                    "dropping a tool call whose arguments are not valid JSON"
                );
                return None;
            }
        }
    };
    Some(ContentBlock::ToolCall {
        id,
        name,
        arguments,
    })
}

/// The error a provider reports inside a response stream, worded as a
/// refused request is (`HTTP error 529: overloaded_error: Overloaded`), so
/// the retry classifier reads both the same way. `error` is the provider's
/// error object, or its bare message. A kind with no known status is left
/// to the classifier's reading of its name and message.
pub(crate) fn stream_error(error: &Value) -> anyhow::Error {
    let code = &error["code"];
    let kinds: Vec<&str> = [code.as_str(), error["type"].as_str()]
        .into_iter()
        .flatten()
        .filter(|kind| !kind.is_empty())
        .collect();
    let status = code.as_u64().or_else(|| {
        kinds.iter().find_map(|kind| match *kind {
            "overloaded_error" | "server_is_overloaded" | "slow_down" => Some(529),
            "api_error" | "server_error" | "internal_server_error" => Some(500),
            "rate_limit_error" | "rate_limit_exceeded" | "insufficient_quota" => Some(429),
            "billing_error" => Some(402),
            "authentication_error" | "invalid_api_key" => Some(401),
            "invalid_request_error" | "context_length_exceeded" => Some(400),
            _ => None,
        })
    });
    let mut text = status.map_or_else(
        || "Provider error".to_string(),
        |status| format!("HTTP error {status}"),
    );
    for (i, kind) in kinds.iter().enumerate() {
        if !kinds[..i].contains(kind) {
            text.push_str(&format!(": {kind}"));
        }
    }
    match error["message"].as_str().or(error.as_str()) {
        Some(message) => text.push_str(&format!(": {message}")),
        None => text.push_str(&format!(": {error}")),
    }
    anyhow::anyhow!(text)
}

/// Accumulates partial tool call data during streaming across multiple SSE events.
///
/// This component handles the stateful accumulation of tool call parts (id, name, arguments)
/// that arrive in separate chunks from streaming LLM responses. It provides a clean
/// separation between event parsing (adapter responsibility) and state accumulation.
#[derive(Debug)]
pub struct ToolCallAccumulator {
    /// Maps content index to partial tool call data
    buffer: Arc<Mutex<HashMap<usize, PartialToolCall>>>,
}

/// Internal state for a tool call being accumulated
#[derive(Debug, Default)]
struct PartialToolCall {
    id: Option<String>,
    name: Option<String>,
    arguments: String,
}

impl ToolCallAccumulator {
    /// Create a new empty accumulator
    #[must_use]
    pub fn new() -> Self {
        Self {
            buffer: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Reset the accumulator, clearing all pending tool calls.
    /// Call this at the start of a new stream.
    pub fn reset(&self) {
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.clear();
        }
    }

    /// Accumulate a partial tool call part and return the complete tool call if finished.
    ///
    /// # Arguments
    /// * `index` - The content index (position) of this tool call
    /// * `id` - Tool call ID (usually provided in first chunk)
    /// * `name` - Tool name (usually provided in first chunk)
    /// * `arguments` - Partial JSON arguments (accumulated across chunks)
    ///
    /// # Returns
    /// * `Some(ContentBlock::ToolCall)` when all parts are received and JSON is valid
    /// * `None` if still accumulating or on error
    #[must_use]
    pub fn accumulate(
        &self,
        index: usize,
        id: Option<String>,
        name: Option<String>,
        arguments: Option<String>,
    ) -> Option<ContentBlock> {
        if let Ok(mut buffer) = self.buffer.lock() {
            let entry = buffer.entry(index).or_default();

            if let Some(id) = id {
                entry.id = Some(id);
            }
            if let Some(name) = name {
                entry.name = Some(name);
            }
            if let Some(args) = arguments {
                entry.arguments.push_str(&args);
            }

            // Check if we have a complete tool call
            if let (Some(id), Some(name)) = (&entry.id, &entry.name) {
                // Try to parse arguments as valid JSON
                if let Ok(arguments) = serde_json::from_str(&entry.arguments) {
                    // Remove from buffer and return complete tool call
                    let complete = ContentBlock::ToolCall {
                        id: id.clone(),
                        name: name.clone(),
                        arguments,
                    };
                    buffer.remove(&index);
                    return Some(complete);
                }
            }
        }
        None
    }

    /// Check if a tool call at the given index is new (not yet in buffer).
    #[must_use]
    /// Append an argument fragment to the call at `index` without
    /// completing it. Returns whether this fragment opened the call (no
    /// entry at `index` yet); `id` is recorded only in that case, so a
    /// later fragment keyed by a different id cannot replace the call's
    /// identity.
    pub fn append_arguments(&self, index: usize, id: Option<String>, fragment: &str) -> bool {
        if let Ok(mut buffer) = self.buffer.lock() {
            let opened = !buffer.contains_key(&index);
            let entry = buffer.entry(index).or_default();
            if opened {
                entry.id = id;
            }
            entry.arguments.push_str(fragment);
            return opened;
        }
        false
    }

    /// Replace the arguments of the call at `index` with a complete
    /// string the server sent (so a fragment lost or duplicated in the
    /// delta stream cannot corrupt them).
    pub fn set_arguments(&self, index: usize, arguments: String) {
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.entry(index).or_default().arguments = arguments;
        }
    }

    pub fn is_new_call(&self, index: usize, id: &str) -> bool {
        if let Ok(buffer) = self.buffer.lock() {
            !buffer.contains_key(&index)
                || buffer.get(&index).and_then(|p| p.id.as_deref()) != Some(id)
        } else {
            false
        }
    }

    /// Finalize any pending tool call at the given index.
    /// Call this when receiving a "stop" or "end" event for a content block.
    ///
    /// # Returns
    /// * `Some(ContentBlock::ToolCall)` if a pending tool call exists; one that never got any
    ///   arguments has `{}`
    /// * `None` if no pending tool call at this index, or its arguments are not valid JSON
    #[must_use]
    pub fn finalize(&self, index: usize) -> Option<ContentBlock> {
        if let Ok(mut buffer) = self.buffer.lock() {
            if let Some(entry) = buffer.remove(&index) {
                if let (Some(id), Some(name)) = (entry.id, entry.name) {
                    return tool_call(id, name, &entry.arguments);
                }
            }
        }
        None
    }
}

impl ToolCallAccumulator {
    /// At the end of a response: every call still buffered whose
    /// arguments are complete — valid JSON, or none at all (a call to a
    /// tool without parameters may never send any; it gets `{}`) — in
    /// index order. Calls whose arguments are cut off are dropped, not
    /// run with guessed arguments. The buffer is left empty.
    #[must_use]
    pub fn drain_finished(&self) -> Vec<(usize, ContentBlock)> {
        let Ok(mut buffer) = self.buffer.lock() else {
            return Vec::new();
        };
        let mut pending: Vec<_> = buffer.drain().collect();
        pending.sort_by_key(|(index, _)| *index);
        pending
            .into_iter()
            .filter_map(|(index, entry)| {
                let (Some(id), Some(name)) = (entry.id, entry.name) else {
                    return None;
                };
                tool_call(id, name, &entry.arguments).map(|call| (index, call))
            })
            .collect()
    }
}

/// Stream events a parser produced beyond the one it returned, waiting
/// for [`ApiAdapter::take_pending_events`]. Like the accumulator, a clone
/// starts empty: each clone parses its own response.
#[derive(Debug, Default)]
pub struct PendingEvents(Mutex<std::collections::VecDeque<StreamEvent>>);

impl PendingEvents {
    /// Return the first of `events` and queue the rest.
    pub fn first_and_queue(&self, events: Vec<StreamEvent>) -> Option<StreamEvent> {
        let mut events = events.into_iter();
        let first = events.next();
        if let Ok(mut queue) = self.0.lock() {
            queue.extend(events);
        }
        first
    }

    /// Everything queued, in order.
    pub fn take(&self) -> Vec<StreamEvent> {
        self.0
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }
}

impl Clone for PendingEvents {
    fn clone(&self) -> Self {
        Self::default()
    }
}

/// A response's stop reason, held until the usage that follows it: a Chat
/// Completions finish until its usage chunk (or `[DONE]`), a dropped
/// Responses call until `response.completed`. A clone starts empty.
#[derive(Debug, Default)]
pub struct HeldFinish(Mutex<Option<peko_provider_api::StopReason>>);

impl HeldFinish {
    pub fn hold(&self, reason: peko_provider_api::StopReason) {
        if let Ok(mut held) = self.0.lock() {
            *held = Some(reason);
        }
    }

    pub fn take(&self) -> Option<peko_provider_api::StopReason> {
        self.0.lock().ok().and_then(|mut held| held.take())
    }
}

impl Clone for HeldFinish {
    fn clone(&self) -> Self {
        Self::default()
    }
}

// A clone starts a new parser lifetime. Sharing partial calls by content index
// lets concurrent responses overwrite each other's tool identity and arguments.
impl Clone for ToolCallAccumulator {
    fn clone(&self) -> Self {
        Self::new()
    }
}

impl Default for ToolCallAccumulator {
    fn default() -> Self {
        Self::new()
    }
}

/// API format adapter trait
///
/// Implementations convert between unified internal types and provider-specific
/// request/response formats. Cloning preserves configuration and starts fresh
/// stream-parser state; concurrent requests must never share partial calls or usage.
///
/// **Model is not stored on the adapter.** `model_id` is passed in to
/// `build_request` per call so that the same adapter instance can serve
/// any model the provider offers. This is the structural change that
/// makes the runtime-owned provider catalog possible: adapters are
/// created per format, not per `(provider, model)` pair.
pub trait ApiAdapter: Send + Sync {
    /// Provider name (e.g., "openai", "anthropic")
    fn name(&self) -> &str;

    /// Base URL for API requests (without trailing slash)
    fn base_url(&self) -> &str;

    /// Build request for chat completion.
    ///
    /// `model_id` is the wire-format model identifier chosen by the
    /// caller at request time. Adapters must include it verbatim in
    /// the request body and must not store it.
    ///
    /// Returns (path, body) where path is the API endpoint (e.g.,
    /// "/chat/completions").
    fn build_request(
        &self,
        model_id: &str,
        messages: &[LlmMessage],
        tools: Option<&[ToolDefinition]>,
        options: &ChatOptions,
        stream: bool,
    ) -> Result<(String, Value)>;

    /// Parse non-streaming response into unified format
    fn parse_response(&self, model_id: &str, response: Value) -> Result<ChatResponse>;

    /// Parse SSE event data into unified stream event
    ///
    /// Returns None if the event should be skipped (e.g., keep-alive)
    fn parse_sse_event(&self, model_id: &str, data: &str) -> Result<Option<StreamEvent>>;

    /// Events the last `parse_sse_event` call produced beyond the one it
    /// returned (one SSE chunk can carry several: usage beside a finish,
    /// text beside a tool call, a tool call complete in one chunk). The
    /// stream loop drains this after every parse, in order.
    fn take_pending_events(&self) -> Vec<StreamEvent> {
        Vec::new()
    }

    /// Events a parser still holds when the response's byte stream ends
    /// without its terminator — e.g. a `Done` held back for a usage
    /// chunk that never came. The stream loop forwards them last.
    fn end_of_stream(&self) -> Vec<StreamEvent> {
        Vec::new()
    }

    /// Get authentication configuration
    fn auth_config(&self, api_key: &str) -> AuthConfig;

    /// Get extra headers to add to requests (e.g., anthropic-version)
    fn extra_headers(&self) -> Vec<(String, String)> {
        vec![]
    }

    /// F25: get per-request headers that depend on the caller's
    /// `ChatOptions` and the model id. Default is empty (most
    /// adapters don't need dynamic headers). Anthropic uses this
    /// to attach `anthropic-beta: interleaved-thinking-2025-05-08`
    /// when budget-mode thinking is enabled (which is detected
    /// from the model id, not from `ChatOptions` alone). Headers
    /// returned here are merged after `extra_headers()`, so static
    /// headers win on collision.
    fn extra_request_headers(
        &self,
        _model_id: &str,
        _options: &ChatOptions,
    ) -> Vec<(String, String)> {
        vec![]
    }

    /// Check if this provider supports native tool calling
    fn supports_native_tools(&self) -> bool {
        true
    }

    /// Whether this adapter emits prompt-cache markers (`cache_control`
    /// blocks for Anthropic, `prompt_cache_key` for OpenAI) when the
    /// caller supplies `prompt_cache_key` or `cache_retention != None`.
    /// Default `true`. Mock / canned-response adapters override to
    /// `false` since their bodies are discarded.
    fn supports_prompt_cache_control(&self) -> bool {
        true
    }

    /// F40a: rate-limit parser the `HttpClient` runs over every
    /// non-success response to extract structured snapshot metadata
    /// (`RateLimitSnapshot`) before falling back to substring scan of
    /// the error message. Default is `None` — adapters that don't
    /// want snapshot capture stay on the pre-F40a path. Anthropic
    /// returns `Some(Arc::new(AnthropicRateLimitParser))`; the two
    /// OpenAI-format adapters return `Some(Arc::new(OpenAiRateLimitParser))`;
    /// OpenAI-compatible proxies return the `StandardRateLimitParser`
    /// union so they get whichever family the upstream actually emits.
    ///
    /// `peko_provider_api` is HTTP-free, so the trait returns an
    /// `Arc<dyn RateLimitParser>` rather than a closure over the
    /// adapter's `reqwest::HeaderMap`. The transport layer translates
    /// `reqwest::HeaderMap` into `Vec<HeaderEntry>` before calling.
    fn rate_limit_parser(&self) -> Option<std::sync::Arc<dyn peko_provider_api::RateLimitParser>> {
        None
    }

    /// F40a: classifier for retry-eligibility of a non-success
    /// response. Lets adapters tag vendor-specific terminal errors
    /// (e.g. Anthropic's "usage limit reached") that the generic
    /// body-string classifier would otherwise retry forever. Default
    /// is `None` so `HttpClient` falls back to
    /// [`peko_provider_api::BodyStringClassifier`]. Returned as
    /// `Arc<dyn RetryClassifier>` so callers can stash it in the
    /// shared budget without an extra allocation per call.
    fn wire_classifier(&self) -> Option<std::sync::Arc<dyn peko_provider_api::RetryClassifier>> {
        None
    }
}

/// Helper function to convert unified `MessageRole` to string
fn role_to_string(role: MessageRole) -> &'static str {
    match role {
        MessageRole::System => "system",
        MessageRole::User => "user",
        MessageRole::Assistant => "assistant",
        MessageRole::Tool => "tool",
    }
}

/// Helper function to extract text from content blocks
fn extract_text_content(blocks: &[ContentBlock]) -> String {
    blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("")
}

/// The text of a tool-role message. The engine wraps a tool's output in a
/// `ToolResult` block (`LlmMessage::tool_result`), so the text lives
/// inside it; top-level `Text` blocks are kept too. The OpenAI wire
/// formats carry this as a plain string (Chat Completions `content`,
/// Responses `function_call_output.output`).
/// One `(call id, output text)` per `ToolResult` in a tool message.
///
/// A tool message can answer several calls at once — history repair
/// pairs all of an assistant turn's parallel calls into one — but the
/// OpenAI protocols take one output per call id. Each result keeps its
/// own block id; stray text blocks ride on the first output. A message
/// with no `ToolResult` block falls back to its own `tool_call_id`.
pub(crate) fn tool_outputs(message: &peko_message::LlmMessage) -> Vec<(String, String)> {
    let mut outputs: Vec<(String, String)> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                tool_call_id,
                content,
                ..
            } => Some((tool_call_id.clone(), extract_text_content(content))),
            _ => None,
        })
        .collect();
    let stray: Vec<&str> = message
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    match outputs.first_mut() {
        Some((_, text)) if !stray.is_empty() => {
            text.push('\n');
            text.push_str(&stray.join("\n"));
        }
        Some(_) => {}
        None => outputs.push((
            message.tool_call_id.clone().unwrap_or_default(),
            tool_message_text(&message.content),
        )),
    }
    outputs
}

fn tool_message_text(blocks: &[ContentBlock]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        match block {
            ContentBlock::ToolResult { content, .. } => parts.push(extract_text_content(content)),
            ContentBlock::Text { text } => parts.push(text.clone()),
            _ => {}
        }
    }
    parts.join("\n")
}

/// Type-erased adapter enum for concrete provider cores.
///
/// Delegates all `ApiAdapter` methods to the underlying adapter variant,
/// allowing `Provider` to be a single concrete type instead of generic.
#[derive(Debug, Clone)]
pub enum AnyAdapter {
    OpenAi(OpenAiAdapter),
    OpenAiResponses(OpenAiResponsesAdapter),
    Anthropic(AnthropicAdapter),
    OpenAiCompatible(OpenAiCompatibleAdapter),
    Mock(MockAdapter),
}

impl ApiAdapter for AnyAdapter {
    fn name(&self) -> &str {
        match self {
            Self::OpenAi(a) => a.name(),
            Self::OpenAiResponses(a) => a.name(),
            Self::Anthropic(a) => a.name(),
            Self::OpenAiCompatible(a) => a.name(),
            Self::Mock(a) => a.name(),
        }
    }

    fn base_url(&self) -> &str {
        match self {
            Self::OpenAi(a) => a.base_url(),
            Self::OpenAiResponses(a) => a.base_url(),
            Self::Anthropic(a) => a.base_url(),
            Self::OpenAiCompatible(a) => a.base_url(),
            Self::Mock(a) => a.base_url(),
        }
    }

    fn build_request(
        &self,
        model_id: &str,
        messages: &[LlmMessage],
        tools: Option<&[ToolDefinition]>,
        options: &ChatOptions,
        stream: bool,
    ) -> Result<(String, Value)> {
        match self {
            Self::OpenAi(a) => a.build_request(model_id, messages, tools, options, stream),
            Self::OpenAiResponses(a) => a.build_request(model_id, messages, tools, options, stream),
            Self::Anthropic(a) => a.build_request(model_id, messages, tools, options, stream),
            Self::OpenAiCompatible(a) => {
                a.build_request(model_id, messages, tools, options, stream)
            }
            Self::Mock(a) => a.build_request(model_id, messages, tools, options, stream),
        }
    }

    fn parse_response(&self, model_id: &str, response: Value) -> Result<ChatResponse> {
        match self {
            Self::OpenAi(a) => a.parse_response(model_id, response),
            Self::OpenAiResponses(a) => a.parse_response(model_id, response),
            Self::Anthropic(a) => a.parse_response(model_id, response),
            Self::OpenAiCompatible(a) => a.parse_response(model_id, response),
            Self::Mock(a) => a.parse_response(model_id, response),
        }
    }

    fn parse_sse_event(&self, model_id: &str, data: &str) -> Result<Option<StreamEvent>> {
        match self {
            Self::OpenAi(a) => a.parse_sse_event(model_id, data),
            Self::OpenAiResponses(a) => a.parse_sse_event(model_id, data),
            Self::Anthropic(a) => a.parse_sse_event(model_id, data),
            Self::OpenAiCompatible(a) => a.parse_sse_event(model_id, data),
            Self::Mock(a) => a.parse_sse_event(model_id, data),
        }
    }

    fn take_pending_events(&self) -> Vec<StreamEvent> {
        match self {
            Self::OpenAi(a) => a.take_pending_events(),
            Self::OpenAiResponses(a) => a.take_pending_events(),
            Self::Anthropic(a) => a.take_pending_events(),
            Self::OpenAiCompatible(a) => a.take_pending_events(),
            Self::Mock(a) => a.take_pending_events(),
        }
    }

    fn end_of_stream(&self) -> Vec<StreamEvent> {
        match self {
            Self::OpenAi(a) => a.end_of_stream(),
            Self::OpenAiResponses(a) => a.end_of_stream(),
            Self::Anthropic(a) => a.end_of_stream(),
            Self::OpenAiCompatible(a) => a.end_of_stream(),
            Self::Mock(a) => a.end_of_stream(),
        }
    }

    fn auth_config(&self, api_key: &str) -> AuthConfig {
        match self {
            Self::OpenAi(a) => a.auth_config(api_key),
            Self::OpenAiResponses(a) => a.auth_config(api_key),
            Self::Anthropic(a) => a.auth_config(api_key),
            Self::OpenAiCompatible(a) => a.auth_config(api_key),
            Self::Mock(a) => a.auth_config(api_key),
        }
    }

    fn extra_headers(&self) -> Vec<(String, String)> {
        match self {
            Self::OpenAi(a) => a.extra_headers(),
            Self::OpenAiResponses(a) => a.extra_headers(),
            Self::Anthropic(a) => a.extra_headers(),
            Self::OpenAiCompatible(a) => a.extra_headers(),
            Self::Mock(a) => a.extra_headers(),
        }
    }

    fn extra_request_headers(
        &self,
        model_id: &str,
        options: &ChatOptions,
    ) -> Vec<(String, String)> {
        match self {
            Self::OpenAi(a) => a.extra_request_headers(model_id, options),
            Self::OpenAiResponses(a) => a.extra_request_headers(model_id, options),
            Self::Anthropic(a) => a.extra_request_headers(model_id, options),
            Self::OpenAiCompatible(a) => a.extra_request_headers(model_id, options),
            Self::Mock(a) => a.extra_request_headers(model_id, options),
        }
    }

    fn supports_native_tools(&self) -> bool {
        match self {
            Self::OpenAi(a) => a.supports_native_tools(),
            Self::OpenAiResponses(a) => a.supports_native_tools(),
            Self::Anthropic(a) => a.supports_native_tools(),
            Self::OpenAiCompatible(a) => a.supports_native_tools(),
            Self::Mock(a) => a.supports_native_tools(),
        }
    }

    fn supports_prompt_cache_control(&self) -> bool {
        match self {
            Self::OpenAi(a) => a.supports_prompt_cache_control(),
            Self::OpenAiResponses(a) => a.supports_prompt_cache_control(),
            Self::Anthropic(a) => a.supports_prompt_cache_control(),
            Self::OpenAiCompatible(a) => a.supports_prompt_cache_control(),
            Self::Mock(a) => a.supports_prompt_cache_control(),
        }
    }

    fn rate_limit_parser(&self) -> Option<std::sync::Arc<dyn peko_provider_api::RateLimitParser>> {
        match self {
            Self::OpenAi(a) => a.rate_limit_parser(),
            Self::OpenAiResponses(a) => a.rate_limit_parser(),
            Self::Anthropic(a) => a.rate_limit_parser(),
            Self::OpenAiCompatible(a) => a.rate_limit_parser(),
            Self::Mock(a) => a.rate_limit_parser(),
        }
    }

    fn wire_classifier(&self) -> Option<std::sync::Arc<dyn peko_provider_api::RetryClassifier>> {
        match self {
            Self::OpenAi(a) => a.wire_classifier(),
            Self::OpenAiResponses(a) => a.wire_classifier(),
            Self::Anthropic(a) => a.wire_classifier(),
            Self::OpenAiCompatible(a) => a.wire_classifier(),
            Self::Mock(a) => a.wire_classifier(),
        }
    }
}

#[cfg(test)]
mod tool_call_tests {
    use super::*;
    use peko_provider_api::{BodyStringClassifier, RetryClassification, RetryClassifier};
    use serde_json::json;

    #[test]
    fn a_call_ends_with_its_arguments_or_not_at_all() {
        for (arguments, expected) in [
            (r#"{"path":"a"}"#, Some(json!({"path":"a"}))),
            ("", Some(json!({}))),
            (r#"{"path":"a","content":"half of the fi"#, None),
        ] {
            let pending = || {
                let calls = ToolCallAccumulator::new();
                let _ = calls.append_arguments(0, Some("c1".into()), arguments);
                calls.buffer.lock().unwrap().get_mut(&0).unwrap().name = Some("Write".into());
                calls
            };
            let expected = expected.map(|arguments| ContentBlock::ToolCall {
                id: "c1".into(),
                name: "Write".into(),
                arguments,
            });
            assert_eq!(pending().finalize(0), expected);
            let drained: Vec<_> = pending()
                .drain_finished()
                .into_iter()
                .map(|(_, call)| call)
                .collect();
            assert_eq!(drained, expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn a_providers_stream_error_reads_like_a_refused_request() {
        let transient = RetryClassification::Transient { retry_after: None };
        for (error, text, class) in [
            (
                json!({"type":"overloaded_error","message":"Overloaded"}),
                "HTTP error 529: overloaded_error: Overloaded",
                transient.clone(),
            ),
            (
                json!({"code":502,"message":"upstream went away"}),
                "HTTP error 502: upstream went away",
                transient.clone(),
            ),
            (
                json!({"type":"requests","code":"rate_limit_exceeded","message":"Slow down"}),
                "HTTP error 429: rate_limit_exceeded: requests: Slow down",
                transient,
            ),
            (
                json!({"type":"insufficient_quota","code":"insufficient_quota","message":"No"}),
                "HTTP error 429: insufficient_quota: No",
                RetryClassification::QuotaExceeded,
            ),
            (
                json!({"type":"billing_error","message":"Pay first"}),
                "HTTP error 402: billing_error: Pay first",
                RetryClassification::QuotaExceeded,
            ),
            (
                json!({"type":"authentication_error","message":"Bad key"}),
                "HTTP error 401: authentication_error: Bad key",
                RetryClassification::AuthFailure,
            ),
            (
                json!({"type":"invalid_request_error","code":"context_length_exceeded","message":"Too long"}),
                "HTTP error 400: context_length_exceeded: invalid_request_error: Too long",
                RetryClassification::ContextWindowExceeded,
            ),
            (
                json!("something odd"),
                "Provider error: something odd",
                RetryClassification::InvalidRequest,
            ),
        ] {
            let error = stream_error(&error);
            assert_eq!(error.to_string(), text);
            assert_eq!(BodyStringClassifier.classify(&error), class, "{text}");
        }
    }
}

#[cfg(test)]
mod stream_isolation_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cloned_openai_format_streams_preserve_partial_calls_across_other_stream_end() {
        for base in [
            AnyAdapter::OpenAi(OpenAiAdapter::new()),
            AnyAdapter::OpenAiCompatible(OpenAiCompatibleAdapter::new(
                "compatible",
                "https://example.invalid/v1",
            )),
            AnyAdapter::OpenAiResponses(OpenAiResponsesAdapter::new()),
        ] {
            let responses = matches!(base, AnyAdapter::OpenAiResponses(_));
            let a = base.clone();
            let b = base.clone();
            let parse = |adapter: &AnyAdapter, value: Value| {
                adapter.parse_sse_event("test", &value.to_string()).unwrap()
            };
            for (adapter, id, name) in [(&a, "a-call", "Bash"), (&b, "b-call", "Read")] {
                let start = if responses {
                    json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":id,"delta":"{\"lane\":"})
                } else {
                    json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":id,"function":{"name":name,"arguments":"{\"lane\":"}}]}}]})
                };
                assert!(matches!(
                    parse(adapter, start),
                    Some(StreamEvent::ToolCallStart { .. })
                ));
            }
            for (adapter, id, name, lane) in
                [(&a, "a-call", "Bash", "a"), (&b, "b-call", "Read", "b")]
            {
                let partial = format!("\"{lane}\"}}");
                let end = if responses {
                    parse(
                        adapter,
                        json!({"type":"response.function_call_arguments.delta","output_index":0,"item_id":id,"delta":partial}),
                    );
                    parse(
                        adapter,
                        json!({"type":"response.output_item.done","output_index":0,"item":{"type":"function_call","call_id":id,"name":name}}),
                    )
                } else {
                    parse(
                        adapter,
                        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":partial}}]}}]}),
                    )
                };
                assert!(matches!(end, Some(StreamEvent::ToolCallEnd {tool_call:
                    ContentBlock::ToolCall {id: actual_id, name: actual_name, arguments}, ..})
                    if actual_id == id && actual_name == name && arguments == json!({"lane":lane})));
                if responses {
                    parse(adapter, json!({"type":"response.completed","response":{}}));
                } else {
                    adapter.parse_sse_event("test", "[DONE]").unwrap();
                }
            }
        }
    }
}
