//! Tests of `peko_engine::AgenticLoop`.
//!
//! They live here because their fixtures (`Agent`, `ToolingRuntime`, ...)
//! are core types `peko-engine` cannot depend on.

#[cfg(test)]
mod tests {
    use crate::agents::agent_config::AgentConfig;
    use crate::agents::Agent;
    use crate::tools::runtime::ToolingRuntime;
    use peko_auth::ActorRef;
    use peko_engine::AgenticEvent;
    use peko_engine::StackedMeteredProvider;
    use peko_engine::{AgentView, AgenticLoop, LifecyclePhase, SessionView};
    use peko_message::{ContentBlock, LlmMessage, MessageRole};
    use peko_provider_api::StopReason;
    use peko_providers::{AnyAdapter, MockAdapter, Provider};
    use peko_quota::QuotaScope;
    use peko_session::compaction::BackgroundCompactorFactoryAdapter;
    use peko_session::manager::SessionManager;
    use peko_session::Session;
    use std::sync::{Arc, Mutex};
    use tempfile::TempDir;
    use tokio::sync::RwLock;

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn output_limit_recovers_partial_answer_and_stops_after_two_recoveries() {
        peko_identity::init_test_env();
        for (exhausted, partial) in [(false, "partial"), (false, ""), (true, "partial")] {
            let temp = TempDir::new().unwrap();
            let tooling = test_tooling().await;
            let (provider, mock) = mock_provider();
            for _ in 0..if exhausted { 3 } else { 1 } {
                mock.queue_stream_response(peko_providers::mock::MockResponse::Stream(vec![
                    peko_providers::StreamEvent::TextDelta {
                        content_index: 0,
                        delta: partial.into(),
                    },
                    peko_providers::StreamEvent::Usage {
                        input: 10,
                        output: 64,
                        total: 74,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: 0,
                        reasoning_output_tokens: 0,
                    },
                    peko_providers::StreamEvent::Done {
                        stop_reason: StopReason::Length,
                    },
                ]));
            }
            mock.queue_text("complete");
            let agent = Arc::new(
                Agent::new_for_test(
                    test_agent_config("output-limit-agent"),
                    temp.path(),
                    tooling.clone(),
                )
                .await
                .unwrap(),
            );
            let loop_ = AgenticLoop::new(
                agent,
                provider.clone(),
                tooling,
                Arc::new(BackgroundCompactorFactoryAdapter::new(provider.clone())),
                peko_engine::CompactionConfig::default(),
            )
            .await;
            let session = test_session("output-limit-agent", temp.path()).await;
            let result = loop_
                .run_with_resume(
                    "Finish a bounded response",
                    Vec::new(),
                    |_| {},
                    &session,
                    None,
                )
                .await;
            if exhausted {
                let error = result.unwrap_err();
                assert!(matches!(
                    error.downcast_ref::<peko_engine::AgenticError>(),
                    Some(peko_engine::AgenticError::OutputLimit {
                        recoveries: 2,
                        max_recoveries: 2
                    })
                ));
                assert_eq!(mock.recorded_requests().len(), 3);
            } else {
                let result = result.unwrap();
                assert_eq!(result.final_answer, "complete");
                assert_eq!(result.iterations, 2);
                assert!(format!("{:?}", mock.recorded_requests()[1].messages)
                    .contains("output-limit-recovery"));
                assert!(mock.recorded_requests()[1]
                    .messages
                    .iter()
                    .filter(|m| m.role == MessageRole::Assistant)
                    .all(|m| m
                        .content
                        .iter()
                        .any(|b| !matches!(b,ContentBlock::Text {text} if text.is_empty()))));
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn output_limit_keeps_completed_write_and_recovers_empty_write() {
        peko_identity::init_test_env();
        let temp = TempDir::new().unwrap();
        let tooling = test_tooling().await;
        let (provider, mock) = mock_provider();
        let first = temp.path().join("first.txt");
        let second = temp.path().join("second.txt");
        mock.queue_stream_response(peko_providers::mock::MockResponse::Stream(vec![
            peko_providers::StreamEvent::ToolCallEnd {
                content_index: 0,
                tool_call: ContentBlock::ToolCall {
                    id: "completed-write".into(),
                    name: "Write".into(),
                    arguments: serde_json::json!({"file_path":first,"content":"first"}),
                },
            },
            peko_providers::StreamEvent::ToolCallEnd {
                content_index: 1,
                tool_call: ContentBlock::ToolCall {
                    id: "empty-write".into(),
                    name: "Write".into(),
                    arguments: serde_json::json!({}),
                },
            },
            peko_providers::StreamEvent::Done {
                stop_reason: StopReason::Length,
            },
        ]));
        mock.queue_tool_call(
            "corrected-write",
            "Write",
            serde_json::json!({"file_path":second,"content":"second"}),
        );
        mock.queue_text("complete");
        let agent = Arc::new(
            Agent::new_for_test(
                test_agent_config("output-tools-agent"),
                temp.path(),
                tooling.clone(),
            )
            .await
            .unwrap(),
        );
        let loop_ = AgenticLoop::new(
            agent,
            provider.clone(),
            tooling,
            Arc::new(BackgroundCompactorFactoryAdapter::new(provider.clone())),
            peko_engine::CompactionConfig::default(),
        )
        .await;
        let session = test_session("output-tools-agent", temp.path()).await;
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = events.clone();
        let result = loop_
            .run_with_resume(
                "Write two files",
                Vec::new(),
                move |event| sink.lock().unwrap().push(event),
                &session,
                None,
            )
            .await
            .unwrap();
        assert!(result.success);
        assert_eq!(std::fs::read_to_string(first).unwrap(), "first");
        assert_eq!(std::fs::read_to_string(second).unwrap(), "second");
        let events = events.lock().unwrap();
        assert_eq!(events.iter().filter(|e|matches!(e,AgenticEvent::ToolEnd {tool_id,success:true,..} if tool_id=="completed-write")).count(),1);
        assert!(events.iter().any(|e|matches!(e,AgenticEvent::ToolEnd {tool_id,success:false,..} if tool_id=="empty-write")));
        let requests = mock.recorded_requests();
        assert_eq!(requests.len(), 3);
        let recovery = format!("{:?}", requests[1].messages);
        assert!(recovery.contains("output-limit-recovery"));
        assert!(recovery.contains("completed-write") && recovery.contains("empty-write"));
    }

    /// A reply that ends in a call it does not carry (one whose arguments
    /// could not be read) is not a final answer: the model is asked again,
    /// and the run fails when it keeps doing so.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn an_unreadable_call_is_asked_for_again_and_stops_after_two() {
        peko_identity::init_test_env();
        let unreadable = || {
            peko_providers::mock::MockResponse::Stream(vec![
                peko_providers::StreamEvent::TextDelta {
                    content_index: 0,
                    delta: "Let me look.".into(),
                },
                peko_providers::StreamEvent::Done {
                    stop_reason: StopReason::ToolUse,
                },
            ])
        };
        for exhausted in [false, true] {
            let temp = TempDir::new().unwrap();
            let tooling = test_tooling().await;
            let (provider, mock) = mock_provider();
            mock.queue_stream_response(unreadable());
            mock.queue_stream_response(unreadable());
            if exhausted {
                mock.queue_stream_response(unreadable());
            } else {
                // A call that can be read starts the count over.
                let path = temp.path().join("a.txt");
                mock.queue_tool_call("read", "Read", serde_json::json!({"file_path": path}));
                mock.queue_stream_response(unreadable());
            }
            mock.queue_text("complete");
            let agent = Arc::new(
                Agent::new_for_test(
                    test_agent_config("unreadable-call-agent"),
                    temp.path(),
                    tooling.clone(),
                )
                .await
                .unwrap(),
            );
            let loop_ = AgenticLoop::new(
                agent,
                provider.clone(),
                tooling,
                Arc::new(BackgroundCompactorFactoryAdapter::new(provider.clone())),
                peko_engine::CompactionConfig::default(),
            )
            .await;
            let session = test_session("unreadable-call-agent", temp.path()).await;
            let result = loop_
                .run_with_resume("Look it up", Vec::new(), |_| {}, &session, None)
                .await;
            let requests = mock.recorded_requests();
            if exhausted {
                let error = result.unwrap_err();
                assert!(matches!(
                    error.downcast_ref::<peko_engine::AgenticError>(),
                    Some(peko_engine::AgenticError::UnreadableToolCalls { attempts: 3 })
                ));
                assert_eq!(requests.len(), 3);
            } else {
                assert_eq!(result.unwrap().final_answer, "complete");
                assert_eq!(requests.len(), 5);
                let asked = format!("{:?}", requests[1].messages);
                assert!(asked.contains("tool-call-recovery"));
                assert!(asked.contains("Let me look."));
            }
        }
    }

    /// Build a mock provider with a fresh MockAdapter.
    ///
    /// Returns the trait-object form (`Arc<dyn ProviderView>`) so call
    /// sites can hand it directly to `AgenticLoop::new(...)` without
    /// per-site coercion. Phase 9b.N.5b.9 switched the constructor
    /// parameter from `Arc<Provider>` to `Arc<dyn ProviderView>`.
    fn mock_provider() -> (Arc<dyn peko_engine::ProviderView>, MockAdapter) {
        use peko_providers::core::ProviderRuntimeOptions;

        let adapter = MockAdapter::new();
        let any = AnyAdapter::Mock(adapter.clone());
        let options = ProviderRuntimeOptions {
            default_model_id: "mock-model".to_string(),
            context_window: None,
            timeout_seconds: 300,
            max_retries: 3,
            retry_delay_ms: 1000,
            ..Default::default()
        };
        let provider = Provider::new(any, "mock_key", options).unwrap();
        (Arc::new(provider), adapter)
    }

    /// Build a minimal agent config using the mock provider
    fn test_agent_config(name: &str) -> AgentConfig {
        // **Track B**: per-agent extension whitelist removed from
        // `AgentConfig`. The `*` placeholder this used to set is
        // retired in ADR-066; every registered tool is available
        // downstream of this fixture.
        AgentConfig {
            name: name.to_string(),
            ..Default::default()
        }
    }

    /// Create a temporary session for testing
    async fn test_session(role_name: &str, temp_dir: &std::path::Path) -> Arc<RwLock<Session>> {
        let mut manager = SessionManager::new()
            .with_sessions_dir_internal(temp_dir.join("data").join("sessions"))
            .with_agent_name(role_name);
        let peer = ActorRef::User("default".into());
        let handle = manager
            .create_session(
                role_name,
                &peer,
                peko_session::manager::SessionCreateOptions::new(),
            )
            .await
            .unwrap();
        handle.base().clone()
    }

    async fn test_tooling() -> Arc<ToolingRuntime> {
        crate::engine::tool_runtime::ToolRuntime::new(crate::common::paths::PathResolver::new())
            .await
            .unwrap()
            .tooling()
            .clone()
    }

    // ===================================================================
    // Per-turn session_context provider: bootstrap context is rendered
    // into the tail `<runtime-context>` user message (the volatile
    // `{{session_context}}` section) on the iteration it changes
    // (replaces the legacy one-shot SessionStart).
    // ===================================================================
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn test_session_context_provider_injects_context() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Acknowledged.");

        #[derive(Debug)]
        struct ContextBuildProvider;
        #[async_trait::async_trait]
        impl crate::tools::prompt_sections::PromptSectionProvider for ContextBuildProvider {
            fn section(&self) -> &'static str {
                "session_context"
            }
            async fn render(
                &self,
                _ctx: &crate::tools::prompt_sections::PromptSectionInput,
            ) -> Option<String> {
                Some("Always use the Superpowers skill pack.".to_string())
            }
        }

        let core = tooling.clone();
        core.register_prompt_section(Arc::new(ContextBuildProvider));

        let agent_name = format!("session-ctx-agent-{}", uuid::Uuid::new_v4());
        let mut config = test_agent_config(&agent_name);
        config.prompt =
            Some("You are {{agent_name}}.\n\n{{session_context}}\n\n{{tools}}\n".to_string());
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            core.clone(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        // Phase 9b.N.5b.9d: `AgenticLoop::run()` was removed (it owned
        // a `SessionManager` + `PathResolver` orchestration path that
        // pulled `peko_auth::ActorRef` + `peko_session::manager::*`
        // into the loop — root-only types). Tests that didn't have a
        // pre-built session now build one via `test_session(...)` and
        // route through `run_with_resume` directly. Mirrors the
        // production `Agent::execute` caller added in the same commit.
        let session = test_session(&agent_name, temp_dir.path()).await;
        let result = loop_
            .run_with_resume("Start with context", Vec::new(), |_| {}, &session, None)
            .await;

        // Clean up the hook so later tests are not affected.

        assert!(
            result.is_ok(),
            "Agentic loop should succeed: {:?}",
            result.err()
        );

        // The first recorded request's TAIL message should contain the
        // SessionContextBuild output: volatile context now rides an
        // append-only `<runtime-context>` user message at the end of
        // the conversation, not the frozen system prompt.
        let recorded = mock.recorded_requests();
        assert!(
            !recorded.is_empty(),
            "mock should have recorded at least one request"
        );
        let system_text: String = recorded[0].messages[0]
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !system_text.contains("Always use the Superpowers skill pack."),
            "volatile context must not leak into the frozen system prompt, got: {system_text}"
        );
        let tail = recorded[0]
            .messages
            .last()
            .expect("runtime-context tail message present");
        assert!(
            matches!(tail.role, MessageRole::User),
            "runtime-context tail must be a user message, got: {:?}",
            tail.role
        );
        let tail_text: String = tail
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            tail_text.contains("<runtime-context>"),
            "expected runtime-context envelope at the tail, got: {tail_text}"
        );
        assert!(
            tail_text.contains("Always use the Superpowers skill pack."),
            "expected SessionContextBuild output in the tail message, got: {tail_text}"
        );
    }

    // ===================================================================
    // RT-001: Engine MUST execute the agentic loop
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt001_basic_agentic_loop() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale (Windows-headless
        // keyring panics inside `Agent::new_for_test` → `KeyStorage::with_path`).
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Hello, I am a mock assistant.");

        let config = test_agent_config("rt001-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("rt001-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Say hello",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        assert!(result.is_ok(), "Agentic loop should succeed");
        let result = result.unwrap();
        assert!(result.success);
        assert_eq!(result.final_answer, "Hello, I am a mock assistant.");
        assert_eq!(result.iterations, 1);

        // Verify events were emitted
        let emitted = events.lock().unwrap();
        let has_start = emitted.iter().any(|e| {
            matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::Start,
                    ..
                }
            )
        });
        let has_end = emitted.iter().any(|e| {
            matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::End,
                    ..
                }
            )
        });
        assert!(has_start, "Should emit Start event");
        assert!(has_end, "Should emit End event");
    }

    // ===================================================================
    // RT-002: Engine MUST support streaming output
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt002_streaming_output() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Streaming response");

        let config = test_agent_config("rt002-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("rt002-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let streaming_config = peko_engine::OrchestratorConfig::live();
        let result = loop_
            .run_streaming_with_resume(
                "Stream something",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
                streaming_config,
            )
            .await;

        assert!(result.is_ok());
        let result = result.unwrap();
        assert!(result.success);
        assert_eq!(result.final_answer, "Streaming response");

        // In live mode we should see delta events
        let emitted = events.lock().unwrap();
        let has_deltas = emitted
            .iter()
            .any(|e| matches!(e, AgenticEvent::AssistantDelta { .. }));
        assert!(
            has_deltas,
            "Live streaming should emit AssistantDelta events"
        );
    }

    // ===================================================================
    // RT-003: Engine MUST enforce a configurable timeout per LLM request
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt003_timeout_config_propagation() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Quick response");

        let config = test_agent_config("rt003-agent");
        // v3: timeout is no longer on the per-agent `[provider]`
        // block. The agentic loop consults the resolved Provider's
        // own timeout. Default timeout in tests is sufficient.
        let agent = Arc::new(
            Agent::new_for_test(config.clone(), temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("rt003-agent", temp_dir.path()).await;
        let result = loop_
            .run_with_resume("Test timeout", Vec::new(), |_| {}, &session, None)
            .await;

        assert!(result.is_ok());

        // The request should have been recorded with the mock adapter
        let recorded = mock.recorded_requests();
        assert_eq!(recorded.len(), 1, "Mock should have recorded one request");
    }

    // ===================================================================
    // RT-004: Engine MUST gracefully handle LLM API failures
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt004_graceful_error_handling() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_error("LLM API rate limit exceeded");

        let config = test_agent_config("rt004-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        // RT-004 exercises the "permanent error" contract: the
        // loop must surface the original error verbatim, emit a
        // `Lifecycle::Error`, and not panic. To assert that, the
        // test must NOT retry — otherwise the F40 body-classifier
        // (which deliberately retries on `rate limit`) would burn
        // the only queued error and surface "Mock adapter
        // response queue empty" instead.
        .with_stream_max_retries(0)
        .with_shared_budget(peko_providers::transport::SharedRetryBudget::arc(0));

        let session = test_session("rt004-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Trigger error",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        // The loop should return an error, not panic
        assert!(result.is_err(), "Should propagate LLM error");
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("rate limit exceeded"),
            "Error should contain original message: {err_msg}"
        );

        // Should emit an Error lifecycle event
        let emitted = events.lock().unwrap();
        let has_error = emitted.iter().any(|e| {
            matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::Error,
                    ..
                }
            )
        });
        assert!(has_error, "Should emit Error lifecycle event");
    }

    // ===================================================================
    // RT-005: Engine MUST persist every message to JSONL atomically
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt005_session_persistence() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Persisted answer");

        let config = test_agent_config("rt005-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("rt005-agent", temp_dir.path()).await;
        let session_clone = session.clone();

        let result = loop_
            .run_with_resume("Persist this", Vec::new(), |_| {}, &session, None)
            .await;

        assert!(result.is_ok());

        // Verify session has messages persisted
        let session_guard = session_clone.read().await;
        let history = session_guard.load_history().await.unwrap();
        drop(session_guard);

        // Should have: system prompt + user message + assistant message
        assert!(
            history.len() >= 2,
            "Session should have at least system + user + assistant messages, got {}",
            history.len()
        );

        // Verify user message is present
        let has_user = history.iter().any(|m| matches!(m.role, MessageRole::User));
        assert!(has_user, "Session should contain user message");

        // Verify assistant message is present
        let has_assistant = history
            .iter()
            .any(|m| matches!(m.role, MessageRole::Assistant));
        assert!(has_assistant, "Session should contain assistant message");
    }

    // ===================================================================
    // RT-005b: pre-user LLM context must NOT leak into persisted user text
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt005_session_persistence_with_context() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Persisted answer with context");

        let config = test_agent_config("rt005b-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("rt005b-agent", temp_dir.path()).await;
        let session_clone = session.clone();

        let recalled = LlmMessage::system("Prior context:\n- [session s1]: earlier chat");
        let result = loop_
            .run_with_resume("Persist this", vec![recalled], |_| {}, &session, None)
            .await;

        assert!(result.is_ok());

        // 1. The persisted session history must contain the raw user text only.
        let session_guard = session_clone.read().await;
        let history = session_guard.load_history().await.unwrap();
        drop(session_guard);

        let user_texts: Vec<&str> = history
            .iter()
            .filter(|m| matches!(m.role, MessageRole::User))
            .filter_map(|m| {
                m.content.iter().find_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
            })
            .collect();
        // 1. The persisted session history must contain the raw user
        //    text verbatim. The only other user rows are the loop's
        //    `<runtime-context>` tail injections (one per iteration) —
        //    automation notes, not human input.
        assert_eq!(
            user_texts.first(),
            Some(&"Persist this"),
            "persisted human user message must be exactly the raw user text; got {user_texts:?}"
        );
        assert!(
            user_texts.len() > 1
                && user_texts[1..]
                    .iter()
                    .all(|t| t.contains("<runtime-context>")),
            "non-human persisted user rows must be runtime-context injections; got {user_texts:?}"
        );

        // 2. The LLM request must include the ephemeral recalled-context
        //    system message before the user turn.
        let recorded = mock.recorded_requests();
        assert!(
            !recorded.is_empty(),
            "mock should have recorded at least one request"
        );
        let req = &recorded[0];
        let sys_idx = req.messages.iter().position(|m| {
            matches!(m.role, MessageRole::System)
                && m.content.iter().any(|b| {
                    if let ContentBlock::Text { text } = b {
                        text.contains("Prior context:")
                    } else {
                        false
                    }
                })
        });
        let user_idx = req.messages.iter().position(|m| {
            matches!(m.role, MessageRole::User)
                && m.content.iter().any(|b| {
                    if let ContentBlock::Text { text } = b {
                        text == "Persist this"
                    } else {
                        false
                    }
                })
        });
        assert!(
            sys_idx.is_some(),
            "LLM request should contain the recalled-context system message in: {:?}",
            req.messages
                .iter()
                .map(|m| format!("{:?}", m.role))
                .collect::<Vec<_>>()
        );
        assert!(
            user_idx.is_some(),
            "LLM request should contain the raw user message"
        );
        assert!(
            sys_idx.unwrap() < user_idx.unwrap(),
            "recalled context must precede the user turn"
        );
    }

    // ===================================================================
    // RT-005c: resume after compaction must restart history at the
    // boundary — the rebuilt system prompt lands at messages[0] and the
    // compaction summary survives right below it (the same
    // `[system_prompt, summary, kept...]` layout the live compaction
    // path produces), not replaying the pre-compaction transcript.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt005c_resume_after_compaction_keeps_summary() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Resumed answer");

        let config = test_agent_config("rt005c-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("rt005c-agent", temp_dir.path()).await;

        // Seed the transcript: old turn, compaction boundary, new turn.
        {
            let mut s = session.write().await;
            s.add_user("Old question").await.unwrap();
            s.add_assistant("Old answer", None, None).await.unwrap();
            s.record_compaction("Summary of old work", 2, 100, 20, 1, None)
                .await
                .unwrap();
            s.add_user("New question").await.unwrap();
            s.add_assistant("New answer", None, None).await.unwrap();
        }
        let history = session.read().await.load_history().await.unwrap();

        let result = loop_
            .run_with_resume("Continue", Vec::new(), |_| {}, &session, Some(history))
            .await;
        assert!(
            result.is_ok(),
            "Agentic loop should succeed: {:?}",
            result.err()
        );

        let recorded = mock.recorded_requests();
        assert!(
            !recorded.is_empty(),
            "mock should have recorded at least one request"
        );
        let msgs = &recorded[0].messages;

        // messages[0] is the rebuilt system prompt, NOT the summary —
        // the renderer overwrites index 0 every iteration.
        let head_text: String = msgs[0]
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !head_text.contains("[Conversation Summary"),
            "compaction summary must not sit in the messages[0] prompt slot; got: {head_text}"
        );

        // The summary survives at index 1 (System role), followed by the
        // post-boundary messages only.
        assert!(msgs.len() >= 2, "expected prompt + summary, got {msgs:?}");
        let summary = &msgs[1];
        assert!(
            matches!(summary.role, MessageRole::System),
            "summary message must be System role, got {:?}",
            summary.role
        );
        let summary_text: String = summary
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            summary_text.starts_with("[Conversation Summary - 2 messages]:\nSummary of old work"),
            "summary must match the live-compaction shape, got: {summary_text}"
        );

        // The pre-compaction transcript must not replay. (The summary
        // at msgs[1] is excluded from the scan: its ADR-051
        // `<archived-pages>` footer legitimately quotes the archived
        // page's first-user-message excerpt — "Old question" — as the
        // page title.)
        let all_text: String = msgs
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 1)
            .flat_map(|(_, m)| m.content.iter())
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            !all_text.contains("Old question") && !all_text.contains("Old answer"),
            "pre-boundary transcript must not replay after resume"
        );
        assert!(
            all_text.contains("New question") && all_text.contains("New answer"),
            "post-boundary messages must be present"
        );
    }

    // ===================================================================
    // RT-007: F31b — retryable mid-stream errors must consume the
    // streaming retry budget and re-issue with the same `messages`
    // checkpoint (codex `run_sampling_request`'s `stream_max_retries`
    // shape). Two transient failures followed by a success should
    // produce an `Ok` result with exactly two `Retry` events.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt007_streaming_retry_budget() {
        use std::time::Duration;

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();

        // Two retryable transient errors (the substrings "connection
        // refused" and "connection reset" match `RetryableError::is_retryable()`
        // for `anyhow::Error` — see `providers/transport/retry.rs:101-103`),
        // followed by a successful text answer. `queue_error` pushes to
        // both the chat and stream queues, so `stream_with_eviction`
        // sees the Error first two times, then the text.
        mock.queue_error("connection refused");
        mock.queue_error("connection reset by peer");
        mock.queue_text("Recovered after retry");

        let config = test_agent_config("rt007-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        // Default retry budget is 3 — two failures + one success fits.
        // F40: explicitly wire a 3-permit shared budget so the test
        // contract stays local to the configured ceiling (the
        // default `PROVIDER_MAX_ATTEMPTS=8` would otherwise widen
        // `max_attempts` to 8 in the emitted `Retry` events).
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_stream_max_retries(3)
        .with_shared_budget(peko_providers::transport::SharedRetryBudget::arc(3));

        let session = test_session("rt007-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Trigger transient",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        assert!(
            result.is_ok(),
            "Should recover via retry budget: {:?}",
            result.err()
        );
        let result = result.unwrap();
        assert!(result.success, "Final result should be success");
        assert_eq!(result.final_answer, "Recovered after retry");

        // Verify exactly two `Retry` events fired (one per transient
        // error), each carrying the configured ceiling.
        let emitted = events.lock().unwrap();
        let retries: Vec<&AgenticEvent> = emitted
            .iter()
            .filter(|e| matches!(e, AgenticEvent::Retry { .. }))
            .collect();
        assert_eq!(
            retries.len(),
            2,
            "Expected exactly two Retry events (one per transient error), got {}",
            retries.len()
        );
        // First retry is 0-indexed; both carry `max_attempts: 3` and
        // happen during the first agent iteration (the loop's
        // `iteration` counter starts at 1 — see `iteration += 1` at
        // `agentic_loop.rs:821` — so retries during a single model's
        // stream belong to the same `iteration` value).
        let iterations: std::collections::HashSet<usize> = retries
            .iter()
            .filter_map(|e| {
                if let AgenticEvent::Retry { iteration, .. } = e {
                    Some(*iteration)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            iterations.len(),
            1,
            "All retries should share the same agent iteration, got {:?}",
            iterations
        );
        for (i, retry) in retries.iter().enumerate() {
            if let AgenticEvent::Retry {
                attempt,
                max_attempts,
                delay,
                retry_after,
                ..
            } = retry
            {
                assert_eq!(*attempt as usize, i, "Retry attempt should be 0-indexed");
                assert_eq!(*max_attempts, 3, "Retry max_attempts should match builder");
                assert!(
                    *delay <= Duration::from_secs(30),
                    "Delay should be capped at 30s, got {delay:?}"
                );
                assert!(retry_after.is_none(), "Mock has no Retry-After header");
            } else {
                panic!("Expected Retry event");
            }
        }
    }

    /// A reply whose connection breaks partway is asked for again from the
    /// start: its text is not kept beside the new one, and the call it had
    /// made does not run.
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn a_reply_broken_partway_leaves_nothing_in_the_retried_one() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        let written = temp_dir.path().join("written.txt");
        mock.queue_stream_response(peko_providers::mock::MockResponse::Broken(
            vec![
                peko_providers::StreamEvent::ThinkingDelta {
                    content_index: 0,
                    delta: "Half a thought".into(),
                },
                peko_providers::StreamEvent::TextDelta {
                    content_index: 0,
                    delta: "Here is the pl".into(),
                },
                peko_providers::StreamEvent::ToolCallEnd {
                    content_index: 1,
                    tool_call: ContentBlock::ToolCall {
                        id: "broken-write".into(),
                        name: "Write".into(),
                        arguments: serde_json::json!({"file_path": written, "content": "x"}),
                    },
                },
                peko_providers::StreamEvent::Done {
                    stop_reason: StopReason::ToolUse,
                },
            ],
            "error decoding response body".into(),
        ));
        // No `Done` of its own: the broken reply's stop reason is gone too.
        mock.queue_stream_response(peko_providers::mock::MockResponse::Stream(vec![
            peko_providers::StreamEvent::TextDelta {
                content_index: 0,
                delta: "Here is the plan.".into(),
            },
        ]));
        let agent = Arc::new(
            Agent::new_for_test(
                test_agent_config("broken-reply-agent"),
                temp_dir.path(),
                tooling.clone(),
            )
            .await
            .unwrap(),
        );
        let loop_ = AgenticLoop::new(
            agent,
            provider.clone(),
            tooling,
            Arc::new(BackgroundCompactorFactoryAdapter::new(provider.clone())),
            peko_engine::CompactionConfig::default(),
        )
        .await;
        let session = test_session("broken-reply-agent", temp_dir.path()).await;
        let result = loop_
            .run_with_resume("Plan it", Vec::new(), |_| {}, &session, None)
            .await
            .unwrap();
        assert_eq!(result.final_answer, "Here is the plan.");
        assert_eq!(result.iterations, 1);
        assert!(!written.exists(), "the broken reply's call must not run");
        let saved = format!("{:?}", session.read().await.load_history().await.unwrap());
        assert_eq!(saved.matches("Here is the pl").count(), 1, "{saved}");
        assert!(!saved.contains("broken-write"), "{saved}");
    }

    // ===================================================================
    // RT-007b: F31b — once the retry budget is exhausted, the loop must
    // surface the original error verbatim (no swallowing, no rewrap)
    // and emit one final `Lifecycle::Error` event so callers can
    // distinguish "exhausted" from "permanent".
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt007b_streaming_retry_exhausted() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();

        // Four transient errors with the configured budget of 3. The
        // fourth attempt should surface as `Lifecycle::Error` and
        // return the error (NOT silently fall through to the empty-
        // queue "Mock adapter response queue empty" message).
        mock.queue_error("connection refused: attempt 1");
        mock.queue_error("connection refused: attempt 2");
        mock.queue_error("connection refused: attempt 3");
        mock.queue_error("connection refused: attempt 4");

        let config = test_agent_config("rt007b-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_stream_max_retries(3);

        let session = test_session("rt007b-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Trigger exhausted retries",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        assert!(
            result.is_err(),
            "Should fail when retry budget is exhausted"
        );
        let err_msg = result.unwrap_err().to_string();
        // The fourth attempt's stream factory returned
        // `anyhow!("connection refused: attempt 4")` via
        // `stream_with_eviction`'s match arm at agentic_loop.rs:1405 —
        // preserved verbatim, not re-wrapped.
        assert!(
            err_msg.contains("connection refused: attempt 4"),
            "Final error should preserve attempt 4's message, got: {err_msg}"
        );

        // Verify exactly three `Retry` events fired (budget exhausted
        // before the 4th attempt could even start).
        let emitted = events.lock().unwrap();
        let retries: Vec<&AgenticEvent> = emitted
            .iter()
            .filter(|e| matches!(e, AgenticEvent::Retry { .. }))
            .collect();
        assert_eq!(
            retries.len(),
            3,
            "Expected exactly three Retry events (budget = 3), got {}",
            retries.len()
        );
        // And the final `Lifecycle::Error` event must have fired.
        let has_final_error = emitted.iter().any(|e| {
            matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::Error,
                    ..
                }
            )
        });
        assert!(
            has_final_error,
            "Should emit final Lifecycle::Error after exhausting budget"
        );
    }

    // ===================================================================
    // RT-008: F31c — when the pre-flight quota check trips, the
    // returned `anyhow::Error` must downcast to `AgenticError::Quota`
    // carrying the typed `QuotaError` (input/output/request variant
    // with `used`/`limit`/`window_end`). Pre-F31c the loop did
    // `anyhow::anyhow!(existing_err)` and erased the struct.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt008_quota_preflight_trips_with_typed_error() {
        use peko_engine::AgenticError;
        use peko_quota::{QuotaConfig, QuotaCycle, QuotaError, QuotaMeter};

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Unreachable");

        // Tiny meter: cap = 1 input token, then prime it past the
        // cap so the pre-flight `check()` returns Some(InputTokensExceeded).
        // Note: `check()` is strict — `state.input_tokens > limit`.
        // A `charge` of 1 against limit=1 leaves state at exactly
        // the limit, which does NOT trip the predicate. We charge
        // twice so state == 2 > limit == 1.
        let meter = Arc::new(
            QuotaMeter::load_or_init(
                QuotaConfig {
                    input_tokens: Some(1),
                    output_tokens: None,
                    request_count: None,
                    cycle: QuotaCycle::Hourly,
                    // Phase 3 — cost fields default to None.
                    cost_per_call_max: None,
                    budget_per_cycle: None,
                },
                None,
                chrono::Utc::now(),
            )
            .await
            .unwrap(),
        );
        let prime = peko_message::TokenUsage {
            input: 1,
            output: 0,
            total: 1,
            ..Default::default()
        };
        meter.advance_if_needed(chrono::Utc::now());
        meter.charge(&prime).await.unwrap();
        // Second charge crosses the limit. `charge` returns
        // `Err(QuotaError)` when the state has hit the ceiling,
        // but we *want* it to push `state.input_tokens` to 2 first
        // so `check()` later returns `Some(InputTokensExceeded)`.
        // The current `charge` impl does the increment under the
        // lock and reports the error after — so even an `Err`
        // leaves state at 2 here. Either way, we tolerate the
        // error and just verify `check()` trips next.
        let _ = meter.charge(&prime).await;
        assert!(
            meter.check().is_some(),
            "priming should leave the meter tripped"
        );

        let config = test_agent_config("rt008-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_quota_meter(meter);

        let session = test_session("rt008-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Over-quota prompt",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        assert!(
            result.is_err(),
            "Should fail when the pre-flight quota check trips"
        );
        let anyhow_err = result.unwrap_err();

        // F31c: the typed `AgenticError::Quota` surface must
        // downcast cleanly. The pre-F31c path lost the typed data;
        // post-F31c the caller can read `used` / `limit` /
        // `window_end` directly off the `QuotaError` payload.
        let typed = anyhow_err.downcast_ref::<AgenticError>();
        assert!(
        typed.is_some(),
        "Returned error must downcast to AgenticError — got anyhow::Error trace: {anyhow_err:?}"
    );
        let ae = typed.unwrap();
        let q = ae
            .as_quota()
            .expect("AgenticError must carry a Quota variant when the pre-flight trips");
        match q {
            QuotaError::InputTokensExceeded { used, limit, .. } => {
                assert_eq!(*used, 2, "used should reflect 2× priming charge");
                assert_eq!(*limit, 1, "limit should match config");
            }
            other => panic!("Expected InputTokensExceeded, got {other:?}"),
        }

        // Also confirm a Lifecycle::Error event fired (caller-visible
        // signal that the run aborted).
        let emitted = events.lock().unwrap();
        let has_error_event = emitted.iter().any(|e| {
            matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::Error,
                    ..
                }
            )
        });
        assert!(
            has_error_event,
            "Should emit Lifecycle::Error on quota pre-flight trip"
        );
    }

    // ===================================================================
    // Integration: tool call -> tool execution -> next iteration
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn loop_restores_current_runtime_context_after_compaction() {
        use peko_providers::{MockResponse, StopReason, StreamEvent};
        use peko_session::compaction::{
            BackgroundCompactorFactory, CompactionConfig, CompactionEntry, CompactionPhase,
            CompactionRequest, CompactionResponse, CompactionResult, CompactionState,
            CompactorBackend,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct Factory {
            phase: CompactionPhase,
            phases: Arc<Mutex<Vec<CompactionPhase>>>,
        }
        struct Backend {
            phase: CompactionPhase,
            gate_calls: AtomicUsize,
            phases: Arc<Mutex<Vec<CompactionPhase>>>,
        }
        impl BackgroundCompactorFactory for Factory {
            fn build(&self, _meter: Arc<peko_quota::QuotaMeter>) -> Box<dyn CompactorBackend> {
                Box::new(Backend {
                    phase: self.phase,
                    gate_calls: AtomicUsize::new(0),
                    phases: self.phases.clone(),
                })
            }
        }
        #[async_trait::async_trait]
        impl CompactorBackend for Backend {
            async fn should_request(&self, _: usize, _: usize, _: &CompactionConfig) -> bool {
                self.phase == CompactionPhase::PreTurn
                    && self.gate_calls.fetch_add(1, Ordering::SeqCst) == 1
            }
            async fn request(
                &self,
                request: CompactionRequest,
            ) -> anyhow::Result<tokio::sync::oneshot::Receiver<CompactionResponse>> {
                self.phases.lock().unwrap().push(request.phase);
                // Deliberately omit runtime sections from the summary and
                // kept history. The loop must reload their original sources.
                let mut messages: Vec<_> = request
                    .messages
                    .into_iter()
                    .filter(|message| {
                        !message.content.iter().any(|block| {
                            matches!(block,
                        ContentBlock::Text { text } if text.contains("<runtime-context>"))
                        })
                    })
                    .collect();
                messages.insert(
                    1,
                    LlmMessage::system("[Conversation Summary]: work in progress"),
                );
                let (tx, rx) = tokio::sync::oneshot::channel();
                tx.send(CompactionResponse::Completed(CompactionResult {
                    messages,
                    entry: CompactionEntry {
                        timestamp: chrono::Utc::now(),
                        summary: "work in progress".into(),
                        first_kept_entry_id: String::new(),
                        messages_compacted: 1,
                        tokens_before: 1000,
                        tokens_after: 100,
                        compaction_number: 1,
                        phase: request.phase,
                        details: None,
                    },
                    state: CompactionState::default(),
                    usage: Default::default(),
                }))
                .unwrap();
                Ok(rx)
            }
        }

        peko_identity::init_test_env();
        for phase in [CompactionPhase::PreTurn, CompactionPhase::MidTurn] {
            let tooling = test_tooling().await;
            tooling.register_prompt_section(Arc::new(
                crate::principal::identity_prompt::WorkspaceIdentityPromptHandler::new(),
            ));
            let temp = TempDir::new().unwrap();
            std::fs::create_dir(temp.path().join("kb")).unwrap();
            std::fs::write(
                temp.path().join("peko.toml"),
                "[identity]\ndescription = 'Keep the release reliable'\n",
            )
            .unwrap();
            std::fs::write(
                temp.path().join("kb/MEMORY.md"),
                "The release deadline is Friday.",
            )
            .unwrap();
            std::fs::write(
                temp.path().join("kb/CONVENTIONS.md"),
                "Verify completion before closing commitments.",
            )
            .unwrap();
            std::fs::write(
                temp.path().join("kb/index.md"),
                "Release evidence lives in kb/release.md.",
            )
            .unwrap();
            let (provider, mock) = mock_provider();
            // The provider counts the long message, as a real one does.
            mock.queue_stream_response(MockResponse::Stream(vec![
                StreamEvent::ToolCallStart { content_index: 0 },
                StreamEvent::ToolCallEnd {
                    content_index: 0,
                    tool_call: ContentBlock::ToolCall {
                        id: "read-1".to_string(),
                        name: "Read".to_string(),
                        arguments: serde_json::json!({
                            "file_path": temp.path().join("kb/index.md")
                        }),
                    },
                },
                StreamEvent::Usage {
                    input: 26_000,
                    output: 20,
                    total: 26_020,
                    cache_creation_input_tokens: 0,
                    cache_read_input_tokens: 0,
                    reasoning_output_tokens: 0,
                },
                StreamEvent::Done {
                    stop_reason: StopReason::ToolUse,
                },
            ]));
            mock.queue_text("Checked the release evidence.");
            let agent = Arc::new(
                Agent::new_for_test(
                    test_agent_config("context-recovery"),
                    temp.path(),
                    tooling.clone(),
                )
                .await
                .unwrap()
                .with_principal_workspace(temp.path().to_path_buf()),
            );
            let phases = Arc::new(Mutex::new(Vec::new()));
            let config = CompactionConfig {
                // The message is over this after the first tool result;
                // the backend separately gates pre-turn compaction.
                enabled: phase == CompactionPhase::MidTurn,
                auto_threshold_percent: 5,
                ..Default::default()
            };
            let loop_ = AgenticLoop::new(
                agent,
                provider,
                tooling,
                Arc::new(Factory {
                    phase,
                    phases: phases.clone(),
                }),
                config,
            )
            .await;
            let session = test_session("context-recovery", temp.path()).await;
            loop_
                .run_with_resume(
                    &format!("Check the release {}", "x".repeat(100_000)),
                    Vec::new(),
                    |_| {},
                    &session,
                    None,
                )
                .await
                .unwrap();

            assert_eq!(*phases.lock().unwrap(), vec![phase]);
            let requests = mock.recorded_requests();
            assert_eq!(requests.len(), 2);
            for request in &requests {
                let tail = request.messages.last().unwrap();
                assert_eq!(tail.role, MessageRole::User);
                let text = tail
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>();
                for expected in [
                    "Keep the release reliable",
                    "The release deadline is Friday.",
                    "Verify completion before closing commitments.",
                    "Release evidence lives in kb/release.md.",
                ] {
                    assert!(text.contains(expected), "{phase:?} lost {expected}: {text}");
                }
            }
            assert_eq!(
                requests[0].messages[0], requests[1].messages[0],
                "system prefix stays stable"
            );
        }
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_tool_call_iteration() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();

        // First response: tool call
        mock.queue_tool_call("tc_1", "echo", serde_json::json!({"msg": "hello"}));
        // Second response: final text answer
        mock.queue_text("Tool result processed.");

        let config = test_agent_config("tool-loop-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("tool-loop-agent", temp_dir.path()).await;
        let result = loop_
            .run_with_resume("Use echo tool", Vec::new(), |_| {}, &session, None)
            .await;

        assert!(
            result.is_ok(),
            "Tool loop should succeed: {:?}",
            result.err()
        );
        let result = result.unwrap();
        assert!(result.success);
        assert_eq!(result.final_answer, "Tool result processed.");
        // Tool execution may fail because "echo" is not registered in the test ToolingRuntime.
        // If the tool fails, the loop still gets a tool result message and may continue,
        // but if the mock queue is exhausted on the second iteration it could error.
        // We accept either 1 iteration (tool failed, loop stopped) or 2 (tool succeeded).
        assert!(
            result.iterations >= 1,
            "Should complete at least 1 iteration, got {}",
            result.iterations
        );
    }

    // ===================================================================
    // Parallel tool execution: when an LLM response carries multiple
    // tool calls, the engine must fan them out concurrently. Each
    // tool records its start/end timestamps into a shared log; the
    // test asserts the intervals overlap.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    #[cfg_attr(
        windows,
        ignore = "timing-sensitive: Windows CI runners trip the hang guard; Linux and macOS run it"
    )]
    async fn test_parallel_tool_execution_overlaps_in_time() {
        use peko_providers::MockResponse;
        use peko_tools_core::Tool;
        use serde_json::json;
        use std::sync::Mutex as StdMutex;
        use std::time::{Duration, Instant};

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();

        // Shared log: each tool pushes (name, start, end). The test
        // asserts the two intervals overlap — proof of concurrency.
        let log: Arc<StdMutex<Vec<(&'static str, Instant, Instant)>>> =
            Arc::new(StdMutex::new(Vec::new()));

        struct SlowTool {
            label: &'static str,
            log: Arc<StdMutex<Vec<(&'static str, Instant, Instant)>>>,
        }

        #[async_trait::async_trait]
        impl Tool for SlowTool {
            fn name(&self) -> &str {
                self.label
            }
            fn description(&self) -> String {
                format!("slow tool {}", self.label)
            }

            fn parameters(&self) -> serde_json::Value {
                json!({"type": "object", "properties": {}})
            }

            async fn execute(
                &self,
                _params: serde_json::Value,
            ) -> anyhow::Result<serde_json::Value> {
                let start = Instant::now();
                tokio::time::sleep(Duration::from_millis(120)).await;
                let end = Instant::now();
                self.log.lock().unwrap().push((self.label, start, end));
                Ok(json!({"ok": true, "label": self.label}))
            }
        }

        let core = tooling.clone();
        core.catalog()
            .register(
                Arc::new(SlowTool {
                    label: "ParaA",
                    log: log.clone(),
                }) as Arc<dyn Tool>,
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;
        core.catalog()
            .register(
                Arc::new(SlowTool {
                    label: "ParaB",
                    log: log.clone(),
                }) as Arc<dyn Tool>,
                crate::tools::metadata::ToolSource::BuiltIn,
                peko_subject::PrincipalId::system(),
            )
            .await;

        // First response: TWO tool calls in one stream. The mock
        // adapter's `stream_with_tools` reads from `stream_responses`,
        // so we queue raw `StreamEvent` vectors here. The loop sees a
        // single response with two calls and fans them out.
        mock.queue_stream_response(MockResponse::Stream(vec![
            peko_providers::StreamEvent::Start {
                provider: "mock".to_string(),
                model: "default".to_string(),
            },
            peko_providers::StreamEvent::ToolCallStart { content_index: 0 },
            peko_providers::StreamEvent::ToolCallEnd {
                content_index: 0,
                tool_call: ContentBlock::ToolCall {
                    id: "tc_a".to_string(),
                    name: "ParaA".to_string(),
                    arguments: json!({}),
                },
            },
            peko_providers::StreamEvent::ToolCallStart { content_index: 1 },
            peko_providers::StreamEvent::ToolCallEnd {
                content_index: 1,
                tool_call: ContentBlock::ToolCall {
                    id: "tc_b".to_string(),
                    name: "ParaB".to_string(),
                    arguments: json!({}),
                },
            },
            peko_providers::StreamEvent::Usage {
                input: 0,
                output: 0,
                total: 0,
                cache_creation_input_tokens: 0,
                cache_read_input_tokens: 0,
                reasoning_output_tokens: 0,
            },
            peko_providers::StreamEvent::Done {
                stop_reason: StopReason::ToolUse,
            },
        ]));
        // Second response: final text answer.
        mock.queue_text("Both tools done.");

        let config = test_agent_config("para-tools-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session("para-tools-agent", temp_dir.path()).await;
        let started = Instant::now();
        let result = loop_
            .run_with_resume("Run both tools", Vec::new(), |_| {}, &session, None)
            .await;
        let total_elapsed = started.elapsed();

        assert!(
            result.is_ok(),
            "Parallel tool loop should succeed: {:?}",
            result.err()
        );
        let log_snapshot = log.lock().unwrap().clone();
        assert_eq!(
            log_snapshot.len(),
            2,
            "expected both tools to have run, got {log_snapshot:?}"
        );

        let (_, a_start, a_end) = log_snapshot
            .iter()
            .find(|(n, _, _)| *n == "ParaA")
            .expect("ParaA recorded");
        let (_, b_start, b_end) = log_snapshot
            .iter()
            .find(|(n, _, _)| *n == "ParaB")
            .expect("ParaB recorded");

        // Concurrency proof: the two intervals overlap. If they ran
        // serially, B's start would equal A's end (or later).
        let overlap = *a_start < *b_end && *b_start < *a_end;
        assert!(
            overlap,
            "tools ran serially: ParaA=[{a_start:?}..{a_end:?}], \
         ParaB=[{b_start:?}..{b_end:?}] — they should overlap"
        );

        // Total elapsed is only a coarse hang guard, NOT the
        // concurrency proof — the interval-overlap assertion above is.
        // The bound has been widened repeatedly (220 → 300 ms for
        // Windows CI, now 2 s for loaded ubuntu runners: 518 ms
        // observed with genuinely overlapping tools when the runner
        // was contended). A serial regression still trips the overlap
        // assertion, so this only needs to catch a wedged loop.
        assert!(
            total_elapsed < Duration::from_secs(2),
            "total elapsed {total_elapsed:?} suggests a wedged loop; \
         overlap assertion above is the concurrency proof"
        );
    }

    // ===================================================================
    // End-to-end: push a CompletionEvent to the queue → synthetic user
    // message reaches the LLM on the next iteration.
    //
    // This is the central promise of the tool async refactor: an async
    // task's completion must surface to the agentic loop as a synthetic
    // user-role message. This test pins down the wiring end-to-end:
    //   1. Construct an AgenticLoop with `with_async_completion_queue`.
    //   2. Push a CompletionEvent whose parent_session_key matches the
    //      session the loop is running on.
    //   3. Run one iteration; the loop drains the queue at start.
    //   4. Assert the synthetic user message arrived at the mock LLM.
    // ===================================================================
    /// Run a turn through the production loop builder in which the model
    /// starts a background command (via `first_call`), waits with a
    /// foreground command, then answers. Returns the third LLM request's
    /// messages, which should carry the background task's completion.
    async fn background_completion_scenario(
        tool: &str,
        args: serde_json::Value,
    ) -> Vec<peko_message::LlmMessage> {
        use peko_providers::core::ProviderRuntimeOptions;

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let adapter = MockAdapter::new();
        let provider = Arc::new(
            Provider::new(
                AnyAdapter::Mock(adapter.clone()),
                "mock_key",
                ProviderRuntimeOptions {
                    default_model_id: "mock-model".to_string(),
                    timeout_seconds: 60,
                    max_retries: 0,
                    ..Default::default()
                },
            )
            .unwrap(),
        );
        adapter.queue_tool_call("start-bg", tool, args);
        adapter.queue_tool_call("wait", "Bash", serde_json::json!({"command": "sleep 1"}));
        adapter.queue_text("saw the result");

        let agent = Arc::new(
            Agent::new_for_test(
                test_agent_config("bg-completion-agent"),
                temp_dir.path(),
                tooling,
            )
            .await
            .unwrap()
            .with_principal_workspace(temp_dir.path().to_path_buf()),
        );
        let session = test_session("bg-completion-agent", temp_dir.path()).await;
        let session_id = session.id().await;
        let loop_ = agent
            .build_agentic_loop(
                agent.clone(),
                provider,
                Some(session_id),
                None,
                Arc::new(peko_quota::QuotaMeter::unlimited()),
            )
            .await
            .unwrap();
        let result = loop_
            .run_with_resume(
                "Start the background job",
                Vec::new(),
                |_| {},
                &session,
                None,
            )
            .await
            .unwrap();
        assert!(result.success);

        let requests = adapter.recorded_requests();
        assert_eq!(requests.len(), 3, "start, wait, answer");
        requests[2].messages.clone()
    }

    /// A background command's completion reaches the model on its next
    /// turn, whichever entry point started it.
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn background_completion_reaches_the_next_llm_turn() {
        for (tool, args) in [
            (
                "Bash",
                serde_json::json!({"command": "echo bg-$((40+2))", "run_in_background": true}),
            ),
            (
                "Async",
                serde_json::json!({
                    "action": "spawn",
                    "tool": "Bash",
                    "params": {"command": "echo bg-$((40+2))"}
                }),
            ),
        ] {
            // The command prints `bg-42`, which appears nowhere in the
            // request except the delivered result.
            let messages = background_completion_scenario(tool, args).await;
            let delivered = messages.iter().find(|m| {
                matches!(m.role, peko_message::MessageRole::User)
                    && format!("{:?}", m.content).contains("Async task results")
            });
            let delivered = format!("{delivered:?}");
            assert!(
                delivered.contains("bg-42"),
                "{tool}: the completion must reach the next turn: {messages:?}"
            );
        }
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_e2e_async_completion_reaches_llm_real() {
        use crate::async_exec::executor::SharedSessionInbox;
        use crate::async_exec::executor::{AsyncTaskStatus, CompletionEvent};
        use chrono::Utc;
        use peko_message::{ContentBlock as CB, LlmMessage, MessageRole};

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Got the completion.");

        let config = test_agent_config("e2e-completion-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();

        // Build the queue the same way `Agent::build_agentic_loop` does:
        // shared between the executor and the agentic loop.
        let queue: SharedSessionInbox =
            std::sync::Arc::new(crate::async_exec::executor::SessionInbox::new());
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core.clone(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_async_completion_queue(queue.clone());

        // Push a completion event BEFORE the loop runs. The first
        // iteration will drain it at start and inject the synthetic
        // user-role message.
        let session = test_session("e2e-completion-agent", temp_dir.path()).await;
        let session_id = session.id().await;

        queue.push(CompletionEvent {
            task_id: "shell:e2e-test".to_string(),
            tool_name: "shell".to_string(),
            result: serde_json::json!({"exit_code": 0, "stdout": "done"}),
            status: AsyncTaskStatus::Completed {
                result: peko_tools_core::ToolResult::success(
                    serde_json::json!({"exit_code": 0, "stdout": "done"}),
                ),
            },
            completed_at: Utc::now(),
            parent_session_key: session_id.clone(),
            from_memory_run: false,
        });

        let result = loop_
            .run_with_resume(
                "Trigger completion drain",
                Vec::new(),
                |_| {},
                &session,
                None,
            )
            .await;

        assert!(
            result.is_ok(),
            "agentic loop should succeed: {:?}",
            result.err()
        );
        let recorded = mock.recorded_requests();
        assert!(
            !recorded.is_empty(),
            "mock should have recorded at least one request"
        );

        // The recorded messages should contain the synthetic user-role
        // message we synthesized from the completion event. The first
        // request includes [system, user_prompt, synthetic_user]; the
        // synthetic block must be present.
        let req = &recorded[0];
        let synthetic_msg: Option<&LlmMessage> = req.messages.iter().find(|m| {
            matches!(m.role, MessageRole::User)
                && m.content.iter().any(|b| {
                    if let CB::Text { text } = b {
                        text.contains("Async task results")
                    } else {
                        false
                    }
                })
        });
        assert!(
            synthetic_msg.is_some(),
            "expected a synthetic user-role message with the Async task results header in: {:?}",
            req.messages
                .iter()
                .map(|m| format!("{:?} -> {:?}", m.role, m.content))
                .collect::<Vec<_>>()
        );

        // The synthetic message must also carry a Text block naming the
        // task id, tool, and terminal status (P2-6: the old
        // `ToolResult` block had no matching `tool_use` anywhere in the
        // history, which 400s on providers that validate pairing — the
        // repair pass runs on load, *before* this message exists, so the
        // orphan could never be repaired. Text blocks have no pairing
        // requirement).
        let synthetic = synthetic_msg.unwrap();
        let has_result_text = synthetic.content.iter().any(|b| {
            if let CB::Text { text } = b {
                text.contains("task_id: shell:e2e-test")
                    && text.contains("tool: shell")
                    && text.contains("status: completed")
            } else {
                false
            }
        });
        assert!(
            has_result_text,
            "synthetic message must carry a Text block naming task shell:e2e-test"
        );

        // Session-key flow fix: once `run_inner` is past its bootstrap,
        // the core's session key for this agent must equal the real
        // session id — not `None` and not the `"unknown"` fallback.
        // This guards the fix in `run_inner` that pushes `session_id`
        // onto the core for every entry into the loop (covers the
        // `Agent::execute` one-shot CLI path, where the session is
        // born inside `run_inner` and the caller's `build_agentic_loop`
        // would have pushed `None`). The lookup is keyed by the
        // agent's DID on the shared core (issue #68).
        let core_key = extension_core.session_keys().get(&agent.identity.did);
        assert_eq!(
        core_key,
        Some(session_id.clone()),
        "core's session key for this agent must match the loop's session id after run_inner bootstrap"
    );
    }

    // ===================================================================
    // End-to-end: push a SteeringMessage to the inbox → loop delivers
    // it to the LLM as a user-role turn at the next iteration.
    //
    // Mirrors the e2e completion test above but exercises the new
    // steering half of the inbox split.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_e2e_steering_message_reaches_llm_real() {
        use crate::async_exec::executor::completion_queue::{
            SessionInbox, SharedSessionInbox, SteeringMessage,
        };
        use crate::async_exec::executor::AsyncTaskStatus;
        use peko_message::{ContentBlock as CB, LlmMessage, MessageRole};

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Got the steering.");

        let config = test_agent_config("e2e-steering-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();

        let queue: SharedSessionInbox = std::sync::Arc::new(SessionInbox::new());
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core.clone(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_async_completion_queue(queue.clone());

        // Pre-push a steering message AND a completion event. They
        // must arrive in insertion order, with the steering item
        // delivered as a plain user-role message and the completion
        // event folded into the synthetic user message.
        let session = test_session("e2e-steering-agent", temp_dir.path()).await;
        let session_id = session.id().await;

        queue.push(SteeringMessage::new("actually do X instead"));
        queue.push(crate::async_exec::executor::CompletionEvent {
            task_id: "shell:steer-test".to_string(),
            tool_name: "shell".to_string(),
            result: serde_json::json!({"exit_code": 0}),
            status: AsyncTaskStatus::Completed {
                result: peko_tools_core::ToolResult::success(serde_json::json!({"exit_code": 0})),
            },
            completed_at: chrono::Utc::now(),
            parent_session_key: session_id.clone(),
            from_memory_run: false,
        });

        let result = loop_
            .run_with_resume("Trigger steering drain", Vec::new(), |_| {}, &session, None)
            .await;

        assert!(
            result.is_ok(),
            "agentic loop should succeed: {:?}",
            result.err()
        );
        let recorded = mock.recorded_requests();
        assert!(
            !recorded.is_empty(),
            "mock should have recorded at least one request"
        );

        let req = &recorded[0];

        // The steering content must appear in the recorded messages
        // as a user-role turn with no tool-result wrapping.
        let steering_msg: Option<&LlmMessage> = req.messages.iter().find(|m| {
            matches!(m.role, MessageRole::User)
                && m.content.iter().any(|b| {
                    if let CB::Text { text } = b {
                        text == "actually do X instead"
                    } else {
                        false
                    }
                })
        });
        assert!(
            steering_msg.is_some(),
            "expected a user-role message with the steering content in: {:?}",
            req.messages
                .iter()
                .map(|m| format!("{:?} -> {:?}", m.role, m.content))
                .collect::<Vec<_>>()
        );

        // The synthetic completion message must still be present.
        let synthetic_msg: Option<&LlmMessage> = req.messages.iter().find(|m| {
            matches!(m.role, MessageRole::User)
                && m.content.iter().any(|b| {
                    if let CB::Text { text } = b {
                        text.contains("Async task results")
                    } else {
                        false
                    }
                })
        });
        assert!(
            synthetic_msg.is_some(),
            "expected the synthetic user message with the Async task results header"
        );
    }

    // ===================================================================
    // RT-Interrupt: Cancel token observed at iteration boundary
    //
    // Build an AgenticLoop with a CancellationToken that's already
    // cancelled, queue a mock LLM response, and verify the loop
    // returns `interrupted: true` with an empty final answer and an
    // `Interrupted` lifecycle event. The LLM call should NOT be made
    // because the cancel check fires before the LLM iteration.
    // ===================================================================
    /// A stop that arrives while the model is in the middle of its
    /// answer ends the run then, not when the answer is complete, and
    /// nothing of the unfinished answer is kept.
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn a_stop_ends_the_wait_for_the_model() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        // The model starts answering and then never finishes.
        mock.queue_unfinished_text("half an ans");

        let config = test_agent_config("stop-mid-answer-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let cancel = tokio_util::sync::CancellationToken::new();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            tooling.clone(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_cancel_token(cancel.clone());

        let session = test_session("stop-mid-answer-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();
        let stop = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            cancel.cancel();
        });

        let result = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            loop_.run_with_resume(
                "Will be stopped mid-answer",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            ),
        )
        .await
        .expect("the stop must end the run while the model is still answering")
        .expect("a stopped run returns Ok with interrupted=true");
        stop.await.unwrap();

        assert!(result.interrupted && !result.success, "got {result:?}");
        assert_eq!(result.final_answer, "");
        assert!(
            events.lock().unwrap().iter().any(|e| matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::Interrupted,
                    ..
                }
            )),
            "the run says it was interrupted"
        );
        let history = session.read().await.load_history().await.unwrap();
        assert!(
            !history
                .iter()
                .any(|m| matches!(m.role, peko_message::MessageRole::Assistant)),
            "nothing of the unfinished answer is kept; got {history:?}"
        );
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_interrupt_pre_cancelled_token_short_circuits() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        // No LLM call should be made because the cancel check fires
        // before the first iteration. If the test sees this text in
        // the result, the cancel check was bypassed.
        mock.queue_text("THIS_SHOULD_NOT_BE_RETURNED");

        let config = test_agent_config("interrupt-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel(); // pre-cancel
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_cancel_token(cancel);

        let session = test_session("interrupt-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Will be interrupted",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await
            .expect("agentic loop should return Ok with interrupted=true");

        assert!(
            result.interrupted,
            "result should be marked interrupted; got {result:?}"
        );
        assert!(
            !result.success,
            "interrupted run should not be marked success; got {result:?}"
        );
        assert_eq!(
            result.final_answer, "",
            "interrupted run should have an empty final answer; got {:?}",
            result.final_answer
        );

        // The agentic loop must emit a Lifecycle::Interrupted event
        // before returning.
        let emitted = events.lock().unwrap();
        let has_interrupted = emitted.iter().any(|e| {
            matches!(
                e,
                AgenticEvent::Lifecycle {
                    phase: LifecyclePhase::Interrupted,
                    ..
                }
            )
        });
        assert!(
            has_interrupted,
            "expected a Lifecycle::Interrupted event in: {emitted:?}"
        );
    }

    // -----------------------------------------------------------------
    // F19: per-principal quota meter wiring
    //
    // B5 (2026-08-22) removed the F20 peer-meter plumbing — peer
    // attribution was broken for agents serving many peers
    // simultaneously. Per-agent attribution (the `agent_meter` on
    // `SubagentExecutor`) replaces it; the loop's `run_inner` now
    // opens a single `QuotaScope::with(meter, ...)` and charges only
    // the supplied principal meter. The integration tests below pin
    // down that the underlying `StackedMeteredProvider` primitive
    // charges every meter in the active task-local stack — the
    // primitive is correct; the loop just feeds it one meter now.
    // -----------------------------------------------------------------

    use peko_providers::LlmResolver;
    use peko_quota::{QuotaConfig, QuotaCycle, QuotaMeter};

    /// Building a `QuotaMeter` with a tiny input cap and charging
    /// past it surfaces an error — this is the underlying primitive
    /// Building a `QuotaMeter` with a tiny input cap and charging
    /// past it surfaces an error — this is the underlying primitive
    /// that the agentic loop's pre-flight check (and the
    /// `StackedMeteredProvider` charge path) depend on.
    #[tokio::test]
    async fn quota_meter_charge_returns_err_when_input_cap_hit() {
        let m = Arc::new(
            QuotaMeter::load_or_init(
                QuotaConfig {
                    input_tokens: Some(1),
                    output_tokens: None,
                    request_count: None,
                    cycle: QuotaCycle::Hourly,
                    // Phase 3 — cost fields default to None.
                    cost_per_call_max: None,
                    budget_per_cycle: None,
                },
                None,
                chrono::Utc::now(),
            )
            .await
            .unwrap(),
        );
        // First charge: cap=1, charge 1 → OK.
        let usage = peko_message::TokenUsage {
            input: 1,
            output: 0,
            total: 1,
            ..Default::default()
        };
        m.advance_if_needed(chrono::Utc::now());
        m.charge(&usage).await.unwrap();
        // Second charge: state=1, limit=1, adding 1 → Err
        // (the metered providers translate this into a failed LLM
        // call, which is exactly what the agentic loop depends on).
        let result = m.charge(&usage).await;
        assert!(
            result.is_err(),
            "second 1-token charge with limit=1 must error"
        );
    }

    /// B5 (2026-08-22): `StackedMeteredProvider` built inside a single
    /// `QuotaScope::with` charges only the active meter — verifies
    /// the wiring path that `AgenticLoop::run_inner` uses after the
    /// F20 peer-meter removal. The loop opens one scope around the
    /// supplied principal meter; subagents that wrap themselves in
    /// `QuotaScope::with(agent_meter, ...)` rely on this primitive
    /// seeing every meter in the active task-local stack (B5e).
    #[tokio::test]
    async fn agentic_loop_single_meter_charges_correctly() {
        let principal = Arc::new(
            QuotaMeter::load_or_init(
                QuotaConfig {
                    input_tokens: None,
                    output_tokens: None,
                    request_count: Some(10),
                    cycle: QuotaCycle::Hourly,
                    // Phase 3 — cost fields default to None.
                    cost_per_call_max: None,
                    budget_per_cycle: None,
                },
                None,
                chrono::Utc::now(),
            )
            .await
            .unwrap(),
        );

        let adapter = MockAdapter::new();
        adapter.queue_text("hi");
        let tmp = tempfile::tempdir().unwrap();
        let catalog = tmp.path().join("models.toml");
        let (resolver, _adapter) = LlmResolver::mock(adapter, &catalog).await;
        let (provider, _choice) = resolver
            .build_view(peko_providers::resolver::ResolveRequest {
                override_model: Some("mock"),
                ..Default::default()
            })
            .await
            .unwrap();

        QuotaScope::with(principal.clone(), async {
            let metered = StackedMeteredProvider::from_current_scope(provider);
            let _ = metered
                .chat_with_tools(
                    "default",
                    &[peko_message::LlmMessage::user("hi")],
                    &[],
                    &peko_providers::ChatOptions::default(),
                )
                .await
                .unwrap();
        })
        .await;

        assert_eq!(principal.snapshot().request_count, 1);
    }

    // ===================================================================
    // Phase 1: Frozen system prompt + tail runtime-context injection
    //
    // These tests pin down the contract: the renderer is the single
    // source of truth, `messages[0]` is rendered once and frozen for
    // the run (per-iteration volatile context rides an append-only
    // `<runtime-context>` user message at the tail), JSONL sessions
    // never carry MessageV2{role:"system"} rows from the loop, and the
    // hook-driven sections plus SessionContextBuild all fire
    // concurrently with a 2s soft-fail timeout.
    // ===================================================================

    /// Phase 1 contract: a JSONL that has a stale
    /// `MessageV2{role:"system"}` row loaded as `messages[0]` is
    /// overwritten by the renderer on iteration 1. The LLM never
    /// sees the stale system message.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn loop_overwrites_persisted_system_prompt_on_resume() {
        use peko_session::events::{SessionEvent, SessionMessage};
        use peko_session::jsonl::SessionStorage;

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Acknowledged stale system.");

        let storage = SessionStorage::new(temp_dir.path().to_path_buf());
        let session_id = "phase1-overwrite";
        storage.create_session(session_id, None).await.unwrap();

        // Seed the JSONL with a stale system message.
        storage
            .append_event(
                session_id,
                &SessionEvent::MessageV2(SessionMessage::system("STALE PERSISTED SYSTEM")),
            )
            .await
            .unwrap();

        // Open the session and load history — should contain the stale
        // system message.
        let session = Arc::new(RwLock::new(
            Session::open_by_id("phase1-overwrite-agent", session_id, temp_dir.path(), None)
                .await
                .unwrap(),
        ));
        let history = session.load_history().await.unwrap();
        assert!(
            history[0].content.iter().any(
                |b| matches!(b, ContentBlock::Text { text } if text == "STALE PERSISTED SYSTEM")
            ),
            "test setup: history should contain the stale system row"
        );

        // Run with the loaded history — the renderer must overwrite
        // messages[0].
        let agent_name = format!("phase1-overwrite-agent-{}", uuid::Uuid::new_v4());
        let mut config = test_agent_config(&agent_name);
        config.prompt = Some("RENDERED-FOR-PHASE1: You are {{agent_name}}.".to_string());
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent,
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let result = loop_
            .run_with_resume("anything", Vec::new(), |_| {}, &session, Some(history))
            .await;

        assert!(
            result.is_ok(),
            "agentic loop should succeed: {:?}",
            result.err()
        );

        // The LLM request must contain the freshly rendered prompt,
        // not the stale one.
        let recorded = mock.recorded_requests();
        assert!(!recorded.is_empty(), "mock should have recorded a request");
        let system_text: String = recorded[0].messages[0]
            .content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            system_text.contains("RENDERED-FOR-PHASE1"),
            "renderer should have overwritten messages[0]; got: {system_text}"
        );
        assert!(
            !system_text.contains("STALE PERSISTED SYSTEM"),
            "stale persisted system leaked to LLM: {system_text}"
        );
    }

    /// Phase 1 contract: a normal agent run must NOT persist a
    /// `MessageV2{role:"system"}` row. The system prompt lives in
    /// the renderer's output, not in JSONL.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn loop_does_not_persist_system_messages() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("done");

        let agent_name = format!("phase1-no-system-row-{}", uuid::Uuid::new_v4());
        let mut config = test_agent_config(&agent_name);
        config.prompt = Some("You are {{agent_name}}.".to_string());
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent,
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session(&agent_name, temp_dir.path()).await;
        let session_id = session.id().await;
        let result = loop_
            .run_with_resume("hello", Vec::new(), |_| {}, &session, None)
            .await;
        assert!(result.is_ok(), "agentic loop should succeed");

        // Read history and confirm no system messages were persisted.
        let history = loop_.tooling.clone(); // placeholder to keep borrow alive

        // Reload from disk via the session's storage so we know we're
        // checking the actual JSONL, not the in-memory messages vec.
        let sessions_dir = temp_dir.path().join("data").join("sessions");
        let storage = peko_session::jsonl::SessionStorage::new(sessions_dir);
        let events = storage.load_events(&session_id).await.unwrap();

        let system_rows = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    peko_session::events::SessionEvent::MessageV2(m)
                        if matches!(m.role(), peko_message::MessageRole::System)
                )
            })
            .count();

        assert_eq!(
            system_rows, 0,
            "JSONL must not carry MessageV2{{role:system}} rows from the loop; found {system_rows}"
        );
        let _ = history;
    }

    /// Frozen system prompt + tail runtime-context injection
    /// (2026-09-10 prompt-caching fix): across a 2-iteration run,
    /// `messages[0]` must be byte-identical on the wire (provider
    /// prefix caches match from the front), a `<runtime-context>` user
    /// message rides the TAIL every iteration (the iteration-budget
    /// line is always due), and memory is injected on iteration 1 but
    /// NOT re-injected on iteration 2 when unchanged (per-section
    /// change detection).
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn loop_freezes_system_prompt_and_injects_runtime_context_at_tail() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();

        // Iteration 1: tool call. Iteration 2: final text answer.
        mock.queue_tool_call("tc_1", "echo", serde_json::json!({"msg": "hello"}));
        mock.queue_text("Done.");

        // Bind a principal workspace with a kb/MEMORY.md (ADR-055) so
        // the `{{memory}}` section has content to inject.
        let workspace = temp_dir.path().join("workspace");
        std::fs::create_dir_all(workspace.join("kb")).unwrap();
        std::fs::write(workspace.join("kb").join("MEMORY.md"), "remember the alamo").unwrap();

        let agent_name = format!("frozen-prompt-agent-{}", uuid::Uuid::new_v4());
        let mut config = test_agent_config(&agent_name);
        config.prompt = Some("You are {{agent_name}}.".to_string());
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap()
                .with_principal_workspace(workspace),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        let session = test_session(&agent_name, temp_dir.path()).await;
        let session_id = session.id().await;
        let result = loop_
            .run_with_resume("Use echo tool", Vec::new(), |_| {}, &session, None)
            .await;

        assert!(
            result.is_ok(),
            "agentic loop should succeed: {:?}",
            result.err()
        );
        assert_eq!(result.unwrap().iterations, 2);

        let recorded = mock.recorded_requests();
        assert_eq!(recorded.len(), 2, "expected exactly 2 LLM calls");

        let text_of = |msg: &LlmMessage| -> String {
            msg.content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        };

        // (1) `messages[0]` is byte-identical across iterations and
        // carries no volatile content.
        let sys1 = text_of(&recorded[0].messages[0]);
        let sys2 = text_of(&recorded[1].messages[0]);
        assert_eq!(
            recorded[0].messages[0].content, recorded[1].messages[0].content,
            "messages[0] must be byte-identical across iterations;\niter1: {sys1}\niter2: {sys2}"
        );
        assert!(sys1.contains("You are"), "system prompt was: {sys1}");
        assert!(
            !sys1.contains("remember the alamo"),
            "memory must not leak into the frozen system prompt: {sys1}"
        );
        assert!(
            !sys1.contains("Current time:"),
            "clock must not leak into the frozen system prompt: {sys1}"
        );

        // (2) Iteration 1: the tail message is a `<runtime-context>`
        // user message carrying memory + the iteration-counter line.
        let tail1 = recorded[0]
            .messages
            .last()
            .expect("tail message present on iteration 1");
        assert!(matches!(tail1.role, MessageRole::User));
        let tail1_text = text_of(tail1);
        assert!(
            tail1_text.contains("<runtime-context>"),
            "iteration 1 tail was: {tail1_text}"
        );
        assert!(
            tail1_text.contains("Iteration 1."),
            "iteration 1 tail was: {tail1_text}"
        );
        assert!(
            tail1_text.contains("remember the alamo"),
            "memory must ride the tail on iteration 1: {tail1_text}"
        );

        // (3) Iteration 2: the tail rides again with the fresh
        // iteration-counter line, but memory is NOT re-injected
        // (unchanged since iteration 1).
        let tail2 = recorded[1]
            .messages
            .last()
            .expect("tail message present on iteration 2");
        assert!(matches!(tail2.role, MessageRole::User));
        let tail2_text = text_of(tail2);
        assert!(
            tail2_text.contains("<runtime-context>"),
            "iteration 2 tail was: {tail2_text}"
        );
        assert!(
            tail2_text.contains("Iteration 2."),
            "iteration 2 tail was: {tail2_text}"
        );
        assert!(
            !tail2_text.contains("remember the alamo"),
            "unchanged memory must not be re-injected on iteration 2: {tail2_text}"
        );

        // (4) The runtime-context messages persist to the session
        // JSONL as user rows (tagged `MessageSource::Hook`), mirroring
        // how steering messages persist.
        let sessions_dir = temp_dir.path().join("data").join("sessions");
        let storage = peko_session::jsonl::SessionStorage::new(sessions_dir);
        let events = storage.load_events(&session_id).await.unwrap();
        let runtime_rows = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    peko_session::events::SessionEvent::MessageV2(m)
                        if matches!(m.role(), peko_message::MessageRole::User)
                            && m.text_content().contains("<runtime-context>")
                )
            })
            .count();
        assert_eq!(
            runtime_rows, 2,
            "both iterations' runtime-context messages must persist to JSONL; found {runtime_rows}"
        );
    }

    /// A visitor's stamp, in a conversation of their own.
    fn visitor_stamp() -> peko_tools_core::ActingFor {
        peko_tools_core::ActingFor {
            origin_actor: None,
            actor: "user:hub:x".into(),
            name: Some("X".into()),
            trust: peko_tools_core::Trust::Untrusted,
            compartment: peko_tools_core::Compartment::Conversation {
                channel: "dm_x".into(),
            },
            origin: peko_tools_core::Origin::Ingress { channel: None },
            owner_request: false,
        }
    }

    /// What one turn sent to the model, and left behind.
    struct Turn {
        /// The text of each model request.
        requests: Vec<String>,
        /// Whether each tool call succeeded.
        outcomes: Vec<bool>,
        /// The session afterwards, as the next turn loads it.
        history: Vec<LlmMessage>,
    }

    /// Runs one turn for `stamp` in `workspace` after `history`, in which
    /// the model makes `calls` one after the other and then answers.
    async fn turn_with_calls(
        workspace: &std::path::Path,
        stamp: peko_tools_core::ActingFor,
        history: Option<Vec<LlmMessage>>,
        calls: &[(&str, serde_json::Value)],
    ) -> Turn {
        let tooling = test_tooling().await;
        tooling.register_prompt_section(Arc::new(
            crate::principal::acting_for_prompt::ProjectScopePromptHandler,
        ));
        let data = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        for (index, (tool, arguments)) in calls.iter().enumerate() {
            mock.queue_tool_call(format!("call-{index}"), *tool, arguments.clone());
        }
        mock.queue_text("Done.");
        let agent_name = format!("project-notes-{}", uuid::Uuid::new_v4());
        let mut config = test_agent_config(&agent_name);
        config.acting_for = Some(stamp);
        let agent = Agent::new_for_test(config, data.path(), tooling.clone())
            .await
            .unwrap()
            .with_principal_workspace(workspace.to_path_buf());
        tooling
            .dispatcher()
            .bind_workspace(agent.principal_id().clone(), workspace.to_path_buf());
        let loop_ = AgenticLoop::new(
            Arc::new(agent),
            provider.clone(),
            tooling,
            Arc::new(BackgroundCompactorFactoryAdapter::new(provider.clone())),
            peko_engine::CompactionConfig::default(),
        )
        .await;
        let session = test_session(&agent_name, data.path()).await;
        let outcomes = Arc::new(Mutex::new(Vec::new()));
        let sink = outcomes.clone();
        loop_
            .run_with_resume(
                "Look around",
                Vec::new(),
                move |event| {
                    if let AgenticEvent::ToolEnd { success, .. } = event {
                        sink.lock().unwrap().push(success);
                    }
                },
                &session,
                history,
            )
            .await
            .unwrap();
        let requests = mock
            .recorded_requests()
            .iter()
            .map(|request| format!("{:?}", request.messages))
            .collect();
        let outcomes = outcomes.lock().unwrap().clone();
        let history = session.load_history().await.unwrap();
        Turn {
            requests,
            outcomes,
            history,
        }
    }

    /// A call that is refused shows a visitor nothing of the folder it
    /// named: not the file, and not the folder's `AGENTS.md` either.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_refused_call_does_not_bring_in_the_folders_agents_md() {
        peko_identity::init_test_env();
        let ws = TempDir::new().unwrap();
        let elsewhere = TempDir::new().unwrap();
        for folder in [ws.path().join("clients"), elsewhere.path().to_path_buf()] {
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("AGENTS.md"), "SECRET-NOTES").unwrap();
            std::fs::write(folder.join("list.md"), "the list").unwrap();
            let read = [(
                "Read",
                serde_json::json!({ "file_path": folder.join("list.md") }),
            )];
            let turn = turn_with_calls(ws.path(), visitor_stamp(), None, &read).await;
            assert_eq!(turn.outcomes, [false], "the read is refused");
            assert_eq!(turn.requests.len(), 2);
            for request in &turn.requests {
                assert!(!request.contains("SECRET-NOTES"), "{request}");
            }
            // The owner's turn reads it, and is given the folder's notes.
            let owner = peko_tools_core::ActingFor::runtime();
            let turn = turn_with_calls(ws.path(), owner, None, &read).await;
            assert_eq!(turn.outcomes, [true]);
            assert!(!turn.requests[0].contains("SECRET-NOTES"));
            assert!(turn.requests[1].contains("SECRET-NOTES"));
        }
    }

    /// Nor is the workspace's own `AGENTS.md` there before any call.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_visitors_turn_does_not_start_with_the_workspaces_agents_md() {
        peko_identity::init_test_env();
        let ws = TempDir::new().unwrap();
        std::fs::write(ws.path().join("AGENTS.md"), "SECRET-NOTES").unwrap();
        let turn = turn_with_calls(ws.path(), visitor_stamp(), None, &[]).await;
        assert!(!turn.requests[0].contains("SECRET-NOTES"));
    }

    /// Nor does a visitor's turn send on the copy an earlier turn of the
    /// conversation left in it.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_visitors_turn_does_not_resend_an_agents_md_from_the_history() {
        peko_identity::init_test_env();
        let ws = TempDir::new().unwrap();
        std::fs::write(ws.path().join("AGENTS.md"), "SECRET-NOTES").unwrap();
        let owner = peko_tools_core::ActingFor::runtime();
        let earlier = turn_with_calls(ws.path(), owner, None, &[]).await.history;
        assert!(format!("{earlier:?}").contains("SECRET-NOTES"));
        let turn = turn_with_calls(ws.path(), visitor_stamp(), Some(earlier), &[]).await;
        assert!(turn.requests[0].contains("Done."), "the history is there");
        assert!(!turn.requests[0].contains("SECRET-NOTES"));
    }

    /// A visitor's turn is given the notes of a folder it may read, never
    /// those of a closed folder above it, and an earlier copy of the notes
    /// does not keep them from being sent again.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_visitor_is_given_the_agents_md_it_may_read_and_not_its_parents() {
        peko_identity::init_test_env();
        let ws = TempDir::new().unwrap();
        let public = ws.path().join("public");
        std::fs::create_dir_all(&public).unwrap();
        std::fs::write(ws.path().join("AGENTS.md"), "SECRET-NOTES").unwrap();
        std::fs::write(public.join("hours.md"), "9 to 5").unwrap();
        let read = [(
            "Read",
            serde_json::json!({ "file_path": public.join("hours.md") }),
        )];
        let turn = turn_with_calls(ws.path(), visitor_stamp(), None, &read).await;
        assert_eq!(turn.outcomes, [true]);
        assert!(!turn.requests.concat().contains("SECRET-NOTES"));

        std::fs::write(public.join("AGENTS.md"), "PUBLIC-NOTES").unwrap();
        let turn = turn_with_calls(ws.path(), visitor_stamp(), None, &read).await;
        assert!(turn.requests[1].contains("PUBLIC-NOTES"));
        assert!(!turn.requests.concat().contains("SECRET-NOTES"));

        let again = turn_with_calls(ws.path(), visitor_stamp(), Some(turn.history), &read).await;
        assert!(!again.requests[0].contains("PUBLIC-NOTES"));
        assert!(again.requests[1].contains("PUBLIC-NOTES"));
    }

    /// The tail's change detection holds across the turns of one
    /// session: the second run reloads the history from disk, finds
    /// the first turn's `<runtime-context>` message there, and sends
    /// only the iteration-budget line (and the clock if the minute
    /// turned). The memory edited before a third run is sent alone,
    /// with the update notice.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn loop_second_run_on_a_session_resends_only_changed_runtime_context() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("First.");
        mock.queue_text("Second.");
        mock.queue_text("Third.");

        let workspace = temp_dir.path().join("workspace");
        std::fs::create_dir_all(workspace.join("kb")).unwrap();
        std::fs::write(workspace.join("kb").join("MEMORY.md"), "remember the alamo").unwrap();

        let agent_name = format!("tail-across-runs-{}", uuid::Uuid::new_v4());
        let mut config = test_agent_config(&agent_name);
        config.prompt = Some("You are {{agent_name}}.".to_string());
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap()
                .with_principal_workspace(workspace.clone()),
        );
        let loop_ = AgenticLoop::new(
            agent,
            provider.clone(),
            tooling.clone(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;
        let session = test_session(&agent_name, temp_dir.path()).await;

        let text_of = |msg: &LlmMessage| -> String {
            msg.content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.as_str()),
                    _ => None,
                })
                .collect()
        };
        let tail_of = |request: usize| -> String {
            let recorded = mock.recorded_requests();
            let tail = recorded[request].messages.last().expect("tail present");
            assert!(matches!(tail.role, MessageRole::User));
            text_of(tail)
        };

        loop_
            .run_with_resume("first turn", Vec::new(), |_| {}, &session, None)
            .await
            .expect("first run");
        let first = tail_of(0);
        assert!(first.contains("remember the alamo"), "first tail: {first}");

        let history = session.load_history().await.unwrap();
        loop_
            .run_with_resume("second turn", Vec::new(), |_| {}, &session, Some(history))
            .await
            .expect("second run");
        let second = tail_of(1);
        let body = second
            .strip_prefix("<runtime-context>\n")
            .and_then(|b| b.strip_suffix("\n</runtime-context>"))
            .unwrap_or_else(|| panic!("second tail is not a runtime-context message: {second}"));
        for section in body.split("\n\n") {
            assert!(
                section.contains("Iteration 1.") || section.starts_with("Current time: "),
                "second run resent a section: {section:?}\nwhole tail: {second}"
            );
        }
        // The first turn's tail is still in front of the model.
        let recorded = mock.recorded_requests();
        assert!(
            recorded[1]
                .messages
                .iter()
                .any(|m| text_of(m).contains("remember the alamo")),
            "the earlier copy must be in the second request"
        );
        eprintln!(
            "tail bytes: first run {} / second run {}",
            first.len(),
            second.len()
        );

        std::fs::write(
            workspace.join("kb").join("MEMORY.md"),
            "remember the alamo, twice",
        )
        .unwrap();
        let history = session.load_history().await.unwrap();
        loop_
            .run_with_resume("third turn", Vec::new(), |_| {}, &session, Some(history))
            .await
            .expect("third run");
        let third = tail_of(2);
        assert!(
            third.contains("remember the alamo, twice"),
            "third tail: {third}"
        );
        assert!(
            third.contains("_Updated — replaces the previous \"memory\" section._"),
            "third tail: {third}"
        );
        assert!(
            !third.contains("## Principal identity"),
            "third tail: {third}"
        );
    }

    /// Phase 1 contract: prompt sections render in parallel. Three
    /// providers each sleep 50ms; total must be < 150ms when parallel
    /// (serial would take ~150ms+).
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn loop_invokes_tools_skills_roles_hooks_in_parallel() {
        use peko_engine::prompt::context::TurnPromptContext;
        use peko_engine::PromptRenderer;
        use std::time::Instant;

        peko_identity::init_test_env();
        let _tooling = ToolingRuntime::standalone();
        let core = crate::tools::runtime::ToolingRuntime::standalone();

        // Register three 50ms-sleep providers (one per section).
        #[derive(Debug)]
        struct SleepProvider(&'static str, std::time::Duration);
        #[async_trait::async_trait]
        impl crate::tools::prompt_sections::PromptSectionProvider for SleepProvider {
            fn section(&self) -> &'static str {
                self.0
            }
            async fn render(
                &self,
                _ctx: &crate::tools::prompt_sections::PromptSectionInput,
            ) -> Option<String> {
                tokio::time::sleep(self.1).await;
                Some(self.0.to_string())
            }
        }

        for section in ["workflows", "skills", "roles"] {
            core.register_prompt_section(Arc::new(SleepProvider(
                section,
                std::time::Duration::from_millis(50),
            )));
        }

        let renderer = PromptRenderer::new(core);
        let ctx = TurnPromptContext {
            principal_id: "test".into(),
            session_id: "test-session".into(),
            role_name: "test-agent".into(),
            body: "{{tools}} {{skills}} {{roles}}".into(),
            project_instructions: None,
            workspace: tempdir_unused(),
            resolved_model: "default".into(),
            channel: "discord".into(),
            thinking_level: "medium".into(),
            sandbox_enabled: false,
            model_aliases: vec![],
            conversation_channel: None,
            acting_for: None,
            iteration_budget: None,
            quota_tripped: false,
            soft_cancel_pending: false,
            tool_definitions: vec![],
        };

        let started = Instant::now();
        let rendered = renderer.render_for_iteration(&ctx).await;
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_millis(150),
            "parallel render took {elapsed:?} — should be ~50ms with fan-out, not ~150ms serial"
        );
        // F36: tool catalogs are wire-only. `{{tools}}` has no enum
        // variant (retired) and no value is inserted, so it is stripped
        // via `remove_missing=true`. The other two sections still
        // flow through the wire, so their markers must be substituted
        // with the hook output.
        assert!(!rendered.contains("{{tools}}"));
        assert!(!rendered.contains("{{skills}}"));
        assert!(!rendered.contains("{{agents}}"));
        assert!(rendered.contains("skills"));
        assert!(rendered.contains("roles"));
    }

    /// Phase 1 contract: a stuck provider (>2s) must not stall the
    /// renderer. The section soft-fails to empty and the placeholder
    /// is stripped via `remove_missing=true`.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn loop_per_hook_timeout_fails_open() {
        use peko_engine::prompt::context::TurnPromptContext;
        use peko_engine::PromptRenderer;

        peko_identity::init_test_env();
        let _tooling = ToolingRuntime::standalone();
        let core = crate::tools::runtime::ToolingRuntime::standalone();

        #[derive(Debug)]
        struct StuckProvider;
        #[async_trait::async_trait]
        impl crate::tools::prompt_sections::PromptSectionProvider for StuckProvider {
            fn section(&self) -> &'static str {
                "skills"
            }
            async fn render(
                &self,
                _ctx: &crate::tools::prompt_sections::PromptSectionInput,
            ) -> Option<String> {
                // Sleep far longer than the renderer's 2s timeout.
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                Some("never".to_string())
            }
        }

        core.register_prompt_section(Arc::new(StuckProvider));

        let renderer = PromptRenderer::new(core);
        let ctx = TurnPromptContext {
            principal_id: "test".into(),
            session_id: "test-session".into(),
            role_name: "test-agent".into(),
            body: "before {{skills}} after".into(),
            project_instructions: None,
            workspace: tempdir_unused(),
            resolved_model: "default".into(),
            channel: "discord".into(),
            thinking_level: "medium".into(),
            sandbox_enabled: false,
            model_aliases: vec![],
            conversation_channel: None,
            acting_for: None,
            iteration_budget: None,
            quota_tripped: false,
            soft_cancel_pending: false,
            tool_definitions: vec![],
        };

        // Must complete in ~2s (timeout) — not 5s (handler's actual
        // sleep) and definitely not panic.
        let started = std::time::Instant::now();
        let rendered = renderer.render_for_iteration(&ctx).await;
        let elapsed = started.elapsed();

        assert!(
            elapsed < std::time::Duration::from_secs(3),
            "renderer must respect 2s per-hook timeout; took {elapsed:?}"
        );
        assert!(!rendered.contains("{{skills}}"));
        assert!(!rendered.contains("never"));
    }

    fn tempdir_unused() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("peko-render-{}", uuid::Uuid::new_v4()))
    }

    // ---- Phase 2: inert fields flow through to the rendered prompt ----
    //
    // These tests build a `TurnPromptContext` directly (bypassing the
    // full `AgenticLoop::run` path) so the inert-field wiring is
    // exercised without the harness's quota/meter/serial dependencies.
    // The renderer already reads each placeholder from `ctx`; these
    // tests pin that wiring so Phase 2's back-compat guarantees hold.

    use peko_engine::prompt::context::TurnPromptContext;
    use peko_engine::PromptRenderer;

    fn inert_ctx() -> TurnPromptContext {
        TurnPromptContext {
        principal_id: "test-principal".into(),
        session_id: "test-session".into(),
        role_name: "test-agent".into(),
        body: "channel={{channel}} thinking={{thinking_level}} runtime={{runtime}} sandbox={{sandbox}} aliases={{model_aliases}}".into(),
        project_instructions: None,
        workspace: tempdir_unused(),
        resolved_model: "claude-sonnet-4-6".into(),
        channel: "cli".into(),
        thinking_level: "high".into(),
        sandbox_enabled: true,
        model_aliases: vec!["sonnet".into(), "haiku".into()],
        conversation_channel: None,
        acting_for: None,
        iteration_budget: None,
        quota_tripped: false,
        soft_cancel_pending: false,
        tool_definitions: vec![],
    }
    }

    /// Conversation context (peer-ingress turns, 2026-09-06): the
    /// peer's DM channel id renders into the `{{session_context}}`
    /// section (whom the run acts for renders in `identity`, ADR-078); a
    /// run without one renders no section.
    #[tokio::test]
    async fn session_context_renders_conversation_channel() {
        let renderer = PromptRenderer::new(crate::tools::runtime::ToolingRuntime::standalone());
        let ctx = TurnPromptContext {
            body: "{{session_context}}".into(),
            conversation_channel: Some("chan_abc123".into()),
            ..inert_ctx()
        };
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("## Session context"));
        assert!(rendered.contains("conversation channel: chan_abc123"));

        // No conversation context ⇒ no section (hook text is empty
        // with a bare ToolingRuntime).
        let rendered = renderer.render_for_iteration(&inert_ctx()).await;
        assert!(!rendered.contains("## Session context"));
    }

    #[tokio::test]
    async fn loop_renders_resolved_model_id_in_runtime_section() {
        // Pin Phase 2: `resolved_model_id` cached at loop construction
        // flows into `{{runtime}}`'s `Model:` line. Back-compat
        // hardcoded values render if `ctx.resolved_model` is the
        // legacy default.
        let renderer = PromptRenderer::new(crate::tools::runtime::ToolingRuntime::standalone());
        let ctx = inert_ctx();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(
            rendered.contains("Model: claude-sonnet-4-6"),
            "expected resolved_model_id to surface in runtime section; got: {rendered}"
        );
    }

    #[tokio::test]
    async fn loop_renders_channel_and_thinking_level_from_context() {
        let renderer = PromptRenderer::new(crate::tools::runtime::ToolingRuntime::standalone());
        let ctx = inert_ctx();
        let body = "channel={{channel}} thinking={{thinking_level}}";
        let mut ctx = ctx;
        ctx.body = body.into();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("channel=cli"), "channel: {rendered}");
        assert!(rendered.contains("thinking=high"), "thinking: {rendered}");
    }

    #[tokio::test]
    async fn loop_renders_sandbox_section_when_enabled() {
        let renderer = PromptRenderer::new(crate::tools::runtime::ToolingRuntime::standalone());
        let ctx = inert_ctx();
        let mut ctx = ctx;
        ctx.body = "{{sandbox}}".into();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(
            rendered.contains("## Sandbox") && rendered.contains("Sandbox: enabled"),
            "expected sandbox section when sandbox_enabled=true; got: {rendered}"
        );
    }

    #[tokio::test]
    async fn loop_renders_model_aliases_list_when_set() {
        let renderer = PromptRenderer::new(crate::tools::runtime::ToolingRuntime::standalone());
        let ctx = inert_ctx();
        let mut ctx = ctx;
        ctx.body = "{{model_aliases}}".into();
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("## Model Aliases"));
        assert!(rendered.contains("- sonnet"));
        assert!(rendered.contains("- haiku"));
    }

    #[tokio::test]
    async fn loop_omits_optional_sections_when_disabled() {
        // Back-compat: agents that don't set the inert fields must
        // render without those sections. The fixture pins the
        // historical channel value explicitly; the runtime default is
        // now `"cli"` (see `AgenticLoop::build_turn_context`).
        let renderer = PromptRenderer::new(crate::tools::runtime::ToolingRuntime::standalone());
        let ctx = TurnPromptContext {
            channel: "discord".into(),
            thinking_level: "medium".into(),
            sandbox_enabled: false,
            model_aliases: vec![],
            ..inert_ctx()
        };
        let rendered = renderer.render_for_iteration(&ctx).await;
        // Sandbox disabled → no Sandbox header.
        assert!(!rendered.contains("## Sandbox"));
        // No aliases → no Model Aliases header.
        assert!(!rendered.contains("## Model Aliases"));
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn agentic_loop_caches_resolved_model_id_at_construction() {
        // Phase 2: `AgenticLoop::resolved_model_id` must be populated
        // at construction from `agent.resolved_model_id()` with a
        // fallback to `provider.model_id()`. We pin the wiring using
        // the existing `mock_provider()` helper so the test stays
        // independent of the resolver code path.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;

        let (provider, _adapter) = mock_provider();
        let temp = tempdir_unused();
        std::fs::create_dir_all(&temp).unwrap();

        let mut config = test_agent_config("phase2-resolved");
        config.prompt = Some("runtime: {{runtime}}".into());

        let agent = Arc::new(
            Agent::new_for_test(config, &temp, tooling.clone())
                .await
                .unwrap(),
        );
        let expected = provider.model_id().clone();
        let loop_ = AgenticLoop::new(
            Arc::clone(&agent) as Arc<dyn AgentView>,
            Arc::clone(&provider),
            agent.tooling(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        // Test path: agent has no resolved id (`new_for_test` skips
        // the resolver). Loop must fall back to `provider.model_id()`.
        assert_eq!(loop_.resolved_model_id(), expected);
        // Pin that `loop_.resolved_model_id()` is what `build_turn_context`
        // would read into `ctx.resolved_model`.
        assert_eq!(loop_.resolved_model_id(), provider.model_id());
    }

    // ---- Phase 3: control surfaces are populated each iteration ----
    //
    // These tests pin the wiring from `AgenticLoop::build_turn_context`
    // into the four control-surface fields on `TurnPromptContext`. They
    // drive `build_turn_context` directly (not the full `run*` paths)
    // because the per-iteration render is the surface that matters:
    // every iteration calls `build_turn_context` and reads the four
    // fields into the system prompt.

    fn loop_test_agent(name: &str) -> AgentConfig {
        let mut cfg = test_agent_config(name);
        // Bodies opt in to every control-surface placeholder so each
        // test can assert on the rendered output (or directly on the
        // `TurnPromptContext` fields). Using the placeholders also
        // exercises the renderer's `{{placeholder}}` substitution path
        // so we catch regressions in `replace_placeholders`.
        cfg.prompt = Some(
            "iter={{iteration_budget}}\n\
         quota={{quota_tripped}}\n\
         cancel={{soft_cancel}}\n\
         diff={{capability_diff}}\n"
                .to_string(),
        );
        cfg
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn loop_renders_iteration_counter_in_prompt() {
        // Phase 3: `build_turn_context` must populate
        // `iteration_budget: Some(...)` from the per-iteration counter
        // (a bare counter — the loop has no iteration ceiling). We pin
        // the value directly on `ctx` (Phase 1 renders it; the
        // integration is the field population) and also verify the
        // rendered prompt contains the rendered body.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;

        let temp = tempdir_unused();
        std::fs::create_dir_all(&temp).unwrap();
        let (provider, _adapter) = mock_provider();

        let agent = Arc::new(
            Agent::new_for_test(loop_test_agent("phase3-iter"), &temp, tooling.clone())
                .await
                .unwrap(),
        );
        let loop_ = AgenticLoop::new(
            Arc::clone(&agent) as Arc<dyn AgentView>,
            Arc::clone(&provider),
            agent.tooling(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;

        // Pin the field: `iteration=3` → Some(state { iteration: 3 }).
        let ctx = loop_.build_turn_context(3, &[], "test-session", None);
        let ib = ctx
            .iteration_budget
            .expect("iteration_budget must be populated each iteration");
        assert_eq!(ib.iteration, 3);

        // Pin the render: `## Iteration budget` + `Iteration 3.`
        // shows up in the Markdown body the loop would pass to the
        // LLM.
        let renderer = peko_engine::PromptRenderer::new(Arc::clone(&loop_.tooling));
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("## Iteration budget"));
        assert!(rendered.contains("Iteration 3."));
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn loop_emits_quota_tripped_on_rising_edge() {
        // Phase 3 (post-2026-09-09 refactor): a configured
        // `QuotaMeter` whose `is_exhausted()` flips false → true
        // surfaces `ctx.quota_tripped: true` on exactly one iteration
        // (the rising edge), and `false` on subsequent iterations while
        // the meter stays exhausted. Verifies the rising-edge gate so
        // the `{{quota_tripped}}` banner doesn't spam the prompt.
        use peko_message::TokenUsage;
        use peko_quota::{QuotaConfig, QuotaMeter};
        peko_identity::init_test_env();
        let tooling = test_tooling().await;

        let temp = tempdir_unused();
        std::fs::create_dir_all(&temp).unwrap();
        let (provider, _adapter) = mock_provider();

        let agent = Arc::new(
            Agent::new_for_test(loop_test_agent("phase3-quota-trip"), &temp, tooling.clone())
                .await
                .unwrap(),
        );
        // Limit 100 input tokens; the next 60-token charge puts the
        // meter over the limit and trips `is_exhausted()`.
        let meter = Arc::new(QuotaMeter::new(
            QuotaConfig {
                input_tokens: Some(100),
                output_tokens: None,
                request_count: None,
                ..Default::default()
            },
            None,
            chrono::Utc::now(),
        ));
        let loop_ = AgenticLoop::new(
            Arc::clone(&agent) as Arc<dyn AgentView>,
            Arc::clone(&provider),
            agent.tooling(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_quota_meter(Arc::clone(&meter));

        // Iteration 1: meter not exhausted yet → rising edge false.
        let ctx_pre = loop_.build_turn_context(1, &[], "test-session", None);
        assert!(
            !ctx_pre.quota_tripped,
            "iteration 1 must not surface quota_tripped; meter not exhausted"
        );

        // Trip the meter.
        meter
            .charge(&TokenUsage {
                input: 60,
                output: 0,
                ..Default::default()
            })
            .await
            .expect("first charge should succeed (60/100)");
        meter
            .charge(&TokenUsage {
                input: 60,
                output: 0,
                ..Default::default()
            })
            .await
            .expect_err("second charge should trip the 100-token input limit");

        // Iteration 2: rising edge → ctx.quota_tripped must be true.
        let ctx_trip = loop_.build_turn_context(2, &[], "test-session", None);
        assert!(
            ctx_trip.quota_tripped,
            "iteration 2 must surface quota_tripped on the rising edge"
        );

        let renderer = peko_engine::PromptRenderer::new(Arc::clone(&loop_.tooling));
        let rendered = renderer.render_for_iteration(&ctx_trip).await;
        assert!(rendered.contains("## Quota tripped"));

        // Iteration 3: still tripped, but no rising edge → banner gone.
        let ctx_post = loop_.build_turn_context(3, &[], "test-session", None);
        assert!(
            !ctx_post.quota_tripped,
            "iteration 3 must NOT re-surface quota_tripped; rising edge already fired"
        );
        let rendered_post = renderer.render_for_iteration(&ctx_post).await;
        assert!(
            !rendered_post.contains("## Quota tripped"),
            "post-rising-edge iterations must not contain the trip banner"
        );
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn loop_handles_soft_cancel_signal_mid_run() {
        // Phase 3: `build_turn_context` reads `self.cancel` on every
        // iteration. A pre-cancelled token surfaces as
        // `ctx.soft_cancel_pending == true`, which the renderer
        // converts into the `{{soft_cancel}}` section. This pins the
        // signal flow from the IPC handler's `with_cancel_token` into
        // the next-turn system prompt.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;

        let temp = tempdir_unused();
        std::fs::create_dir_all(&temp).unwrap();
        let (provider, _adapter) = mock_provider();

        let agent = Arc::new(
            Agent::new_for_test(loop_test_agent("phase3-cancel"), &temp, tooling.clone())
                .await
                .unwrap(),
        );
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel(); // simulate mid-run PrincipalStop

        let loop_ = AgenticLoop::new(
            Arc::clone(&agent) as Arc<dyn AgentView>,
            Arc::clone(&provider),
            agent.tooling(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_cancel_token(cancel);

        let ctx = loop_.build_turn_context(1, &[], "test-session", None);
        assert!(ctx.soft_cancel_pending);

        let renderer = peko_engine::PromptRenderer::new(Arc::clone(&loop_.tooling));
        let rendered = renderer.render_for_iteration(&ctx).await;
        assert!(rendered.contains("## Cancellation requested"));
    }

    // -----------------------------------------------------------------
    // Goal verification: the system prompt is reconstructed every turn
    // from a freshly read `AgentConfig::prompt`. If the principal's
    // prompt body changes between iterations (via a reload of
    // `peko.toml`, an editor session, the principal's own
    // mid-session rewrite, or any path that writes back into the
    // `Agent` the loop is driving), the next iteration's rendered
    // prompt must reflect the change immediately — no cache, no
    // snapshot.
    //
    // The render path's freshness is pinned here by calling
    // `build_turn_context` twice on the same `AgenticLoop` and
    // asserting that:
    //   - `ctx.body` reflects the prompt value at call time.
    //   - the rendered Markdown reflects the prompt value at call
    //     time (placeholder substitution operates on the fresh body).
    //
    // The `build_turn_context` body is `self.agent.config_prompt_body()` —
    // a fresh read each call (agentic_loop.rs:1360). If anyone re-adds
    // a cached `system_prompt: String` field that precomputes at
    // construction, this test will fail.
    // -----------------------------------------------------------------
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn loop_renders_fresh_prompt_body_each_iteration() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;

        let temp = tempdir_unused();
        std::fs::create_dir_all(&temp).unwrap();
        let (provider, _adapter) = mock_provider();

        // Build the agent and the loop. We move the Arc into the loop
        // and never hold another clone — the loop is the unique
        // owner, which means `Arc::get_mut` on its internal `agent`
        // field succeeds after we take a `&mut AgenticLoop`.
        let mut cfg = test_agent_config("phase4-rebuild-v1");
        cfg.prompt = Some("v1: You are {{agent_name}}.".to_string());

        let agent = Arc::new(
            Agent::new_for_test(cfg, &temp, tooling.clone())
                .await
                .unwrap(),
        );
        let mut loop_ = AgenticLoop::new(
            Arc::clone(&agent) as Arc<dyn AgentView>,
            Arc::clone(&provider),
            agent.tooling(),
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;
        // Drop the test-side handle so the loop is the unique owner
        // of the `Arc<Agent>`. This is the precondition for
        // `Arc::get_mut(&mut loop_.agent)` to succeed — pinning this
        // guarantee is part of the test's intent: if anyone re-adds
        // an extra Arc clone inside the loop construction or run path,
        // the panic below will fail loudly.
        drop(agent);
        assert_eq!(
            Arc::strong_count(&loop_.agent),
            1,
            "loop must be the unique owner of Arc<Agent>"
        );

        // Iteration 1: render with the v1 body.
        let ctx1 = loop_.build_turn_context(1, &[], "test-session", None);
        assert_eq!(ctx1.body, "v1: You are {{agent_name}}.");
        let renderer = peko_engine::PromptRenderer::new(Arc::clone(&loop_.tooling));
        let rendered1 = renderer.render_for_iteration(&ctx1).await;
        assert!(
            rendered1.starts_with("v1: You are phase4-rebuild-v1."),
            "iteration 1 must render the v1 body verbatim; got: {rendered1}"
        );
        assert!(!rendered1.contains("v2:"));

        // Iteration 2: mutate `loop_.agent`'s prompt in place.
        // `Arc::get_mut` requires unique ownership, so the loop is
        // the only Arc holder here. The trait exposes a test-only
        // setter (`set_config_prompt_body_for_test`) so the loop
        // doesn't need to reach into `AgentConfig`'s fields.
        Arc::get_mut(&mut loop_.agent)
            .expect("loop is the unique Arc<AgentView> owner")
            .set_config_prompt_body_for_test(Some("v2: You are {{agent_name}}.".to_string()));

        let ctx2 = loop_.build_turn_context(2, &[], "test-session", None);
        assert_eq!(
            ctx2.body, "v2: You are {{agent_name}}.",
            "iteration 2 must read the fresh body — no caching"
        );
        let rendered2 = renderer.render_for_iteration(&ctx2).await;
        assert!(
            rendered2.starts_with("v2: You are phase4-rebuild-v1."),
            "iteration 2 must render the v2 body verbatim; got: {rendered2}"
        );
        assert!(!rendered2.contains("v1:"));

        // Iteration 3: another mutation, confirming freshness is
        // every-turn (not a one-shot post-mutation refresh).
        Arc::get_mut(&mut loop_.agent)
            .expect("loop is still the unique Arc<AgentView> owner")
            .set_config_prompt_body_for_test(Some("v3: You are {{agent_name}}.".to_string()));

        let ctx3 = loop_.build_turn_context(3, &[], "test-session", None);
        let rendered3 = renderer.render_for_iteration(&ctx3).await;
        assert!(
            rendered3.starts_with("v3: You are phase4-rebuild-v1."),
            "iteration 3 must render the v3 body; got: {rendered3}"
        );
        assert!(!rendered3.contains("v1:"));
        assert!(!rendered3.contains("v2:"));
    }

    // ===================================================================
    // RT-009: F40 — terminal classification (`AuthFailure`) MUST NOT
    // retry. When the provider returns a 401, the loop surfaces the
    // error immediately without consuming any retry budget. Pre-F40
    // the substring classifier also short-circuited 401s, so this is
    // a no-regression test that the new typed classifier preserves
    // the same observable behavior.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt009_auth_failure_does_not_retry() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_error("HTTP error 401: invalid api key");
        // Belt-and-suspenders: never let the test hang on a missing
        // queue entry.
        mock.queue_text("should not reach here");

        let config = test_agent_config("rt009-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        // Generous retry budget — must NOT be consumed by a 401.
        .with_stream_max_retries(10)
        .with_shared_budget(peko_providers::transport::SharedRetryBudget::arc(10));

        let session = test_session("rt009-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Auth check",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        // The call must fail without retrying.
        assert!(
            result.is_err(),
            "401 should surface as an error, got {:?}",
            result.ok()
        );
        assert_eq!(
            mock.recorded_requests().len(),
            1,
            "401 is terminal — must NOT trigger a retry, got {} recorded calls",
            mock.recorded_requests().len()
        );
        let emitted = events.lock().unwrap();
        let retries: usize = emitted
            .iter()
            .filter(|e| matches!(e, AgenticEvent::Retry { .. }))
            .count();
        assert_eq!(retries, 0, "Zero Retry events expected for terminal 401");
    }

    // ===================================================================
    // RT-010: F40 — once the shared retry budget is exhausted, the
    // returned error must downcast to `AgenticError::RetryLimit`
    // carrying `(attempts, max_attempts, cause)`. This is the typed
    // lift of F31b's string-parse surface; callers no longer need to
    // grep the error message for "exhausted" or count `Retry` events
    // to know the budget tripped.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt010_shared_budget_exhaustion_surfaces_typed_retry_limit() {
        use peko_engine::AgenticError;

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        // Three transient errors — budget is 2, so the third attempt
        // must surface `RetryLimit` after the second try_consume
        // returns false.
        mock.queue_error("connection refused");
        mock.queue_error("connection reset by peer");
        mock.queue_error("connection refused");
        mock.queue_text("unreachable");

        let config = test_agent_config("rt010-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_stream_max_retries(5)
        .with_shared_budget(peko_providers::transport::SharedRetryBudget::arc(2));

        let session = test_session("rt010-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Trigger budget exhaustion",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        let err = result.expect_err("expected budget exhaustion to fail");
        // The any::Error downcast chain: `AgenticError::RetryLimit`
        // implements `std::error::Error` via `thiserror`, so
        // `downcast_ref::<AgenticError>()` on the error chain should
        // land on it (or the wrapped one).
        let ae = err
            .downcast_ref::<AgenticError>()
            .or_else(|| err.chain().find_map(|c| c.downcast_ref::<AgenticError>()))
            .unwrap_or_else(|| panic!("expected AgenticError in error chain, got: {err:?}"));
        let (attempts, max_attempts, cause) = ae
            .as_retry_limit()
            .expect("expected AgenticError::RetryLimit variant");
        assert_eq!(max_attempts, 2, "budget ceiling should propagate");
        // Two `try_consume` permits used (one per attempted retry).
        // The actual call count is attempts+1 because the first call
        // is the pre-budget attempt; the budget gates the retries.
        assert_eq!(
            attempts, 2,
            "expected exactly 2 retry attempts before exhaustion"
        );
        assert!(
            cause.contains("connection"),
            "cause should preserve the upstream message, got: {cause}"
        );

        // Verify exactly two Retry events fired before the
        // exhaustion event (the audit's contract).
        let emitted = events.lock().unwrap();
        let retries: Vec<&AgenticEvent> = emitted
            .iter()
            .filter(|e| matches!(e, AgenticEvent::Retry { .. }))
            .collect();
        assert_eq!(
            retries.len(),
            2,
            "expected 2 Retry events before exhaustion, got {}",
            retries.len()
        );
    }

    // ===================================================================
    // RT-011: F40 — `with_retry_classifier` lets callers install a
    // custom classifier that short-circuits specific body substrings
    // to terminal. The audit's main motivation: providers that emit
    // non-standard error codes (`api_key_invalid`,
    // `account_deactivated`) should bypass the generic 4xx retry path.
    // ===================================================================
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_rt011_custom_classifier_trips_terminal_on_specific_substring() {
        use std::sync::Arc as StdArc;
        // A trivial classifier that short-circuits any error
        // mentioning `account_deactivated` to terminal, but retries
        // generic 5xx substrings as transient. Other patterns fall
        // back to `BodyStringClassifier` semantics by virtue of the
        // `is_retryable()` method delegating to `RetryableError`.
        struct AccountDeactivatedClassifier;

        impl peko_provider_api::RetryClassifier for AccountDeactivatedClassifier {
            fn classify(&self, err: &anyhow::Error) -> peko_provider_api::RetryClassification {
                let msg = err.to_string();
                if msg.contains("account_deactivated") {
                    // Force terminal so the loop refuses to retry
                    // even though the substring would otherwise be
                    // classified as Transient by the default impl.
                    return peko_provider_api::RetryClassification::AuthFailure;
                }
                peko_provider_api::BodyStringClassifier.classify(err)
            }
        }

        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        // The custom classifier must reject "account_deactivated"
        // before any retry is attempted.
        mock.queue_error("HTTP error 403: account_deactivated");
        mock.queue_text("unreachable");

        let config = test_agent_config("rt011-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await
        .with_stream_max_retries(10)
        .with_retry_classifier(StdArc::new(AccountDeactivatedClassifier));

        let session = test_session("rt011-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();

        let result = loop_
            .run_with_resume(
                "Trigger account-deactivated",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;

        assert!(
            result.is_err(),
            "account_deactivated should be terminal, got {:?}",
            result.ok()
        );
        assert_eq!(
            mock.recorded_requests().len(),
            1,
            "custom classifier MUST short-circuit the retry; got {} recorded calls",
            mock.recorded_requests().len()
        );
        let emitted = events.lock().unwrap();
        let retries: usize = emitted
            .iter()
            .filter(|e| matches!(e, AgenticEvent::Retry { .. }))
            .count();
        assert_eq!(
            retries, 0,
            "zero Retry events expected when custom classifier trips terminal"
        );
    }

    // ===================================================================
    // Phase 4 (`feature/multi-model-subagents`): audit_sink
    // integration. Wires a capturing sink + first-use closure into
    // the loop and asserts:
    //  - The first call against a model emits a `Warning`
    //    `model.selected` audit event.
    //  - The second call against the same model emits `Info`.
    // ===================================================================
    use peko_engine::audit_sink::{AuditEventView, AuditSeverity as EngineSeverity, AuditSink};

    /// Test-only sink that captures every audit event for later
    /// assertion. Mirrors the `CapturingSink` in
    /// `peko-rs/engine/src/audit_sink.rs:tests` but lives in root
    /// because that's where the loop integration tests run
    /// (`AgenticLoop` test suite references root-only fixtures).
    #[derive(Default, Clone)]
    struct RootCapturingSink {
        events: Arc<Mutex<Vec<AuditEventView>>>,
    }

    impl AuditSink for RootCapturingSink {
        fn audit(&self, event: AuditEventView) {
            self.events.lock().unwrap().push(event);
        }
    }

    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_audit_sink_emits_first_use_warning_then_info() {
        // Force the encrypted-file identity fallback — see
        // `peko_identity::init_test_env` for the rationale.
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();

        // Capturing sink + a closure that flips its answer after
        // the first call. The closure captures a `Cell<bool>` so
        // it behaves like the principal's `seen_models` set: the
        // first lookup returns `true` (first use), all subsequent
        // ones return `false`.
        let sink = RootCapturingSink::default();
        let first_use = Arc::new(std::sync::Mutex::new(true));
        let first_use_lookup = {
            let first_use = Arc::clone(&first_use);
            Arc::new(move |_model_id: &str| {
                let mut flag = first_use.lock().unwrap();
                let v = *flag;
                *flag = false;
                v
            }) as Arc<dyn Fn(&str) -> bool + Send + Sync>
        };
        let sink_arc: Arc<dyn AuditSink> = Arc::new(sink.clone());

        // First run: assert a `Warning` event for `mock-model`.
        {
            let (provider, mock) = mock_provider();
            mock.queue_text("Hello first call.");
            let config = test_agent_config("audit-first-agent");
            let agent = Arc::new(
                Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                    .await
                    .unwrap(),
            );
            let extension_core = tooling.clone();
            let loop_ = AgenticLoop::new(
                agent.clone(),
                provider.clone(),
                extension_core,
                std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                    provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
                )),
                peko_engine::CompactionConfig::default(),
            )
            .await
            .with_audit_sink(Some(sink_arc.clone()), Some(first_use_lookup.clone()));

            let session = test_session("audit-first-agent", temp_dir.path()).await;
            let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
            let events_clone = events.clone();
            let result = loop_
                .run_with_resume(
                    "Say hi",
                    Vec::new(),
                    move |event| {
                        events_clone.lock().unwrap().push(event);
                    },
                    &session,
                    None,
                )
                .await;
            assert!(result.is_ok(), "first agentic loop run should succeed");
        }

        // After the first run, exactly one audit event should have
        // been captured — a `Warning` for `mock-model` with
        // `first_use = true`. Scoped so the guard drops before the
        // awaits in the second run below.
        {
            let events = sink.events.lock().unwrap();
            assert_eq!(
                events.len(),
                1,
                "exactly one audit event expected after the first call"
            );
            let ev = &events[0];
            assert_eq!(ev.event_type, "model.selected");
            assert_eq!(ev.severity, EngineSeverity::Warning);
            assert_eq!(ev.model_id.as_deref(), Some("mock-model"));
            assert_eq!(
                ev.details["first_use"], true,
                "first_use flag must be true on the first call"
            );
        }

        // Second run (different agent to keep the loop builder
        // paths simple — the sink + first-use closure are
        // independent of agent identity). The closure now returns
        // `false` for every subsequent call.
        {
            let (provider, mock) = mock_provider();
            mock.queue_text("Hello second call.");
            let config = test_agent_config("audit-second-agent");
            let agent = Arc::new(
                Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                    .await
                    .unwrap(),
            );
            let extension_core = tooling.clone();
            let loop_ = AgenticLoop::new(
                agent.clone(),
                provider.clone(),
                extension_core,
                std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                    provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
                )),
                peko_engine::CompactionConfig::default(),
            )
            .await
            .with_audit_sink(Some(sink_arc.clone()), Some(first_use_lookup.clone()));

            let session = test_session("audit-second-agent", temp_dir.path()).await;
            let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
            let events_clone = events.clone();
            let result = loop_
                .run_with_resume(
                    "Say hi again",
                    Vec::new(),
                    move |event| {
                        events_clone.lock().unwrap().push(event);
                    },
                    &session,
                    None,
                )
                .await;
            assert!(result.is_ok(), "second agentic loop run should succeed");
        }

        let events = sink.events.lock().unwrap();
        assert_eq!(
            events.len(),
            2,
            "two audit events expected after the second call"
        );
        let ev = &events[1];
        assert_eq!(ev.event_type, "model.selected");
        assert_eq!(
            ev.severity,
            EngineSeverity::Info,
            "subsequent calls must downgrade to Info"
        );
        assert_eq!(
            ev.details["first_use"], false,
            "first_use flag must be false on subsequent calls"
        );
    }

    /// When the loop is constructed without an audit sink (or with
    /// `sink = None`), no audit emission happens — the agentic run
    /// is unchanged. This is the CLI one-shot / test-fixture
    /// default.
    #[tokio::test]
    #[serial_test::serial(core)]
    async fn test_no_audit_sink_means_no_audit_events() {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let temp_dir = TempDir::new().unwrap();
        let (provider, mock) = mock_provider();
        mock.queue_text("Quiet run.");
        let config = test_agent_config("audit-none-agent");
        let agent = Arc::new(
            Agent::new_for_test(config, temp_dir.path(), tooling.clone())
                .await
                .unwrap(),
        );
        let extension_core = tooling.clone();
        let loop_ = AgenticLoop::new(
            agent.clone(),
            provider.clone(),
            extension_core,
            std::sync::Arc::new(BackgroundCompactorFactoryAdapter::new(
                provider.clone() as std::sync::Arc<dyn peko_engine::ProviderView>
            )),
            peko_engine::CompactionConfig::default(),
        )
        .await;
        // No `.with_audit_sink` — default `None`.

        let session = test_session("audit-none-agent", temp_dir.path()).await;
        let events: Arc<Mutex<Vec<AgenticEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let events_clone = events.clone();
        let result = loop_
            .run_with_resume(
                "Anything",
                Vec::new(),
                move |event| {
                    events_clone.lock().unwrap().push(event);
                },
                &session,
                None,
            )
            .await;
        assert!(result.is_ok());
        // No assertion on a sink — the run simply doesn't emit
        // audit events. The test passes as long as the loop
        // succeeds without panicking on the missing sink.
    }

    // ===================================================================
    // Summaries in a plain chat: one model call a turn, so the loop is at
    // the top of an iteration only once.
    // ===================================================================

    /// A model that answers every turn at length and writes a summary when
    /// asked for one. It keeps what it was sent.
    struct ChattyModel {
        /// Whether a summary is finished only after the reply it runs
        /// beside, as with a real model.
        slow_summaries: bool,
        /// The context window its catalog entry gives.
        window: Option<u32>,
        /// Never finishes a summary.
        stuck: std::sync::atomic::AtomicBool,
        replies: tokio::sync::watch::Sender<usize>,
        chats: Mutex<Vec<Vec<LlmMessage>>>,
        summary_prompts: Mutex<Vec<String>>,
    }

    impl ChattyModel {
        fn new(slow_summaries: bool) -> Arc<Self> {
            Self::with_window(slow_summaries, None)
        }

        fn with_window(slow_summaries: bool, window: Option<u32>) -> Arc<Self> {
            Arc::new(Self {
                slow_summaries,
                window,
                stuck: false.into(),
                replies: tokio::sync::watch::channel(0).0,
                chats: Mutex::default(),
                summary_prompts: Mutex::default(),
            })
        }
    }

    const SUMMARY_USAGE: u64 = 1_000_000;

    fn texts(messages: &[LlmMessage]) -> Vec<&str> {
        messages
            .iter()
            .flat_map(|m| &m.content)
            .filter_map(|b| match b {
                ContentBlock::Text { text } => Some(text.as_str()),
                _ => None,
            })
            .collect()
    }

    fn said(who: &str, turn: usize) -> String {
        let chars = if who == "user" { 40_000 } else { 4_000 };
        format!("[{who}-{turn}] {}", "x".repeat(chars))
    }

    #[async_trait::async_trait]
    impl peko_engine::ProviderView for ChattyModel {
        fn name(&self) -> &str {
            "chatty"
        }
        fn model_id(&self) -> String {
            "chatty-1".into()
        }
        fn context_window(&self) -> Option<u32> {
            self.window
        }
        fn supports_native_tools(&self) -> bool {
            true
        }
        fn supports_prompt_cache_control(&self) -> bool {
            false
        }
        fn spec(&self) -> Option<peko_providers::spec::ModelSpec> {
            None
        }
        async fn chat_with_tools(
            &self,
            _: &str,
            messages: &[LlmMessage],
            _: &[peko_provider_api::ToolDefinition],
            _: &peko_provider_api::ChatOptions,
        ) -> anyhow::Result<peko_provider_api::ChatResponse> {
            let mut replies = self.replies.subscribe();
            let number = {
                let mut prompts = self.summary_prompts.lock().unwrap();
                prompts.push(texts(messages).concat());
                prompts.len()
            };
            if self.stuck.load(std::sync::atomic::Ordering::SeqCst) {
                std::future::pending::<()>().await;
            }
            if self.slow_summaries {
                replies.changed().await?;
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Ok(peko_provider_api::ChatResponse {
                content: vec![ContentBlock::Text {
                    text: format!("Summary number {number}."),
                }],
                tool_calls: vec![],
                stop_reason: StopReason::Stop,
                usage: peko_message::TokenUsage {
                    input: SUMMARY_USAGE,
                    ..Default::default()
                },
                provider: "chatty".into(),
                model: "chatty-1".into(),
            })
        }
        async fn stream_with_tools(
            &self,
            _: &str,
            messages: &[LlmMessage],
            _: &[peko_provider_api::ToolDefinition],
            _: &peko_provider_api::ChatOptions,
        ) -> anyhow::Result<
            std::pin::Pin<
                Box<
                    dyn futures::Stream<Item = anyhow::Result<peko_provider_api::StreamEvent>>
                        + Send,
                >,
            >,
        > {
            let turn = {
                let mut chats = self.chats.lock().unwrap();
                chats.push(messages.to_vec());
                chats.len()
            };
            self.replies.send_modify(|n| *n += 1);
            let delta = said("reply", turn);
            let input = texts(messages).iter().map(|t| t.len() as u64 / 4).sum();
            let output = delta.len() as u64 / 4;
            Ok(Box::pin(futures::stream::iter(
                [
                    peko_provider_api::StreamEvent::TextDelta {
                        content_index: 0,
                        delta,
                    },
                    peko_provider_api::StreamEvent::Usage {
                        input,
                        output,
                        total: input + output,
                        cache_creation_input_tokens: 0,
                        cache_read_input_tokens: 0,
                        reasoning_output_tokens: 0,
                    },
                    peko_provider_api::StreamEvent::Done {
                        stop_reason: StopReason::Stop,
                    },
                ]
                .map(Ok),
            )))
        }
    }

    async fn chatty_loop(model: &Arc<ChattyModel>, home: &std::path::Path) -> AgenticLoop {
        peko_identity::init_test_env();
        let tooling = test_tooling().await;
        let agent = Agent::new_for_test(test_agent_config("chatty"), home, tooling.clone())
            .await
            .unwrap();
        AgenticLoop::new(
            Arc::new(agent),
            model.clone(),
            tooling,
            Arc::new(BackgroundCompactorFactoryAdapter::new(model.clone())),
            peko_engine::CompactionConfig {
                // About four turns of `said` in the assumed window.
                auto_threshold_percent: 20,
                cooldown_seconds: 0,
                ..Default::default()
            },
        )
        .await
    }

    /// One turn, loading the chat from its file as every turn does.
    async fn chat_turn(
        loop_: &AgenticLoop,
        session: &Arc<RwLock<Session>>,
        turn: usize,
    ) -> peko_engine::AgenticResult {
        let history = session.read().await.load_history().await.unwrap();
        loop_
            .run_with_resume(&said("user", turn), vec![], |_| {}, session, Some(history))
            .await
            .unwrap()
    }

    /// The summary a request carries, by its number.
    fn summary_in(request: &[LlmMessage]) -> usize {
        texts(request)
            .iter()
            .filter(|t| t.starts_with("[Conversation Summary"))
            .find_map(|t| {
                let (_, rest) = t.split_once("Summary number ")?;
                rest.split_once('.')?.0.parse().ok()
            })
            .unwrap_or(0)
    }

    async fn plain_chat_is_summarized_without_losing_anything(slow_summaries: bool) {
        let model = ChattyModel::new(slow_summaries);
        let home = TempDir::new().unwrap();
        let loop_ = chatty_loop(&model, home.path()).await;
        let session = test_session("chatty", home.path()).await;

        // Seven summaries, then on from the 100th.
        let mut turn = 0;
        for (counter, until) in [(0, 7), (99, 102)] {
            session
                .write()
                .await
                .store_compaction_limits_state(peko_session::compaction::CompactionLimitsState {
                    compaction_count: counter,
                    ..Default::default()
                })
                .await;
            let first_turn = turn;
            loop {
                turn += 1;
                assert!(turn - first_turn < 60, "summaries are not installed");
                let prompts_before = model.summary_prompts.lock().unwrap().len();
                let result = chat_turn(&loop_, &session, turn).await;
                assert!(result.success);
                assert_eq!(result.final_answer, said("reply", turn));
                let asked = model.summary_prompts.lock().unwrap().len() - prompts_before;
                assert_eq!(
                    result.usage.input / SUMMARY_USAGE,
                    asked as u64,
                    "turn {turn}: what its summary used is counted"
                );
                let state = session.write().await.compaction_limits_state().await;
                if state.compaction_count >= until {
                    break;
                }
            }
        }

        let chats = model.chats.lock().unwrap();
        let prompts = model.summary_prompts.lock().unwrap();
        let mut installed = 0;
        for (i, request) in chats.iter().enumerate().skip(1) {
            let turn = i + 1;
            let sent = texts(request);
            let number = summary_in(request);
            if number != summary_in(&chats[i - 1]) {
                installed += 1;
                let size = |r: &[LlmMessage]| texts(r).iter().map(|t| t.len()).sum::<usize>();
                assert!(
                    size(request) < size(&chats[i - 1]),
                    "turn {turn}: shorter after summary {number}"
                );
            }
            for earlier in 1..turn {
                for who in ["user", "reply"] {
                    let whole = said(who, earlier);
                    let present = sent.contains(&whole.as_str());
                    let mark = format!("[{who}-{earlier}]");
                    let summarized = prompts[..number].iter().any(|p| p.contains(&mark));
                    assert!(
                        present || summarized,
                        "turn {turn}: {mark} is neither sent nor in summary {number}"
                    );
                    // A summary made before this turn's own reply already
                    // counts the new message among the recent ones.
                    let new_summary = number != summary_in(&chats[i - 1]);
                    if earlier == turn - 1 && (who == "reply" || slow_summaries || !new_summary) {
                        assert!(present, "turn {turn}: {mark} is sent as it was");
                    }
                    assert!(
                        sent.iter().filter(|t| **t == whole).count() < 2,
                        "turn {turn}: {mark} is sent once"
                    );
                }
            }
        }
        assert!(installed >= 9, "only {installed} summaries were used");
        // A chat just summarized is not summarized again at once.
        assert!(
            prompts.len() * 2 < chats.len(),
            "{} summaries in {} turns",
            prompts.len(),
            chats.len()
        );
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_summary_finished_after_the_reply_shortens_a_plain_chat() {
        plain_chat_is_summarized_without_losing_anything(true).await;
    }

    /// A conversation's agent runs on the model it was handed and carries
    /// no resolver. It still goes by that model's own window, and never by
    /// more than what is assumed for a model that names none.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_conversation_goes_by_its_models_window() {
        for (window, used) in [
            (Some(100_000), 100_000),
            (Some(1_000_000), 300_000),
            (None, 300_000),
        ] {
            let model = ChattyModel::with_window(false, window);
            let home = TempDir::new().unwrap();
            let loop_ = chatty_loop(&model, home.path()).await;
            let session = test_session("chatty", home.path()).await;
            for turn in 1..=4 {
                chat_turn(&loop_, &session, turn).await;
            }
            assert_eq!(session.read().await.model_context_limit, Some(used));
            // Three turns are over a fifth of the small window only.
            assert_eq!(
                !model.summary_prompts.lock().unwrap().is_empty(),
                used == 100_000,
                "window {window:?}"
            );
        }
    }

    /// The reply is out and saved: a stop ends only the wait for the
    /// summary.
    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_stop_while_waiting_for_a_summary_keeps_the_reply() {
        let model = ChattyModel::new(false);
        let home = TempDir::new().unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let loop_ = chatty_loop(&model, home.path())
            .await
            .with_cancel_token(stop.clone());
        let session = test_session("chatty", home.path()).await;
        model.stuck.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut turn = 0;
        let started = loop {
            turn += 1;
            assert!(turn < 40, "no summary was asked for");
            let next = chat_turn(&loop_, &session, turn);
            tokio::pin!(next);
            tokio::select! {
                _ = &mut next => {}
                () = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                    let started = std::time::Instant::now();
                    stop.cancel();
                    let result = next.await;
                    assert!(result.success);
                    assert_eq!(result.final_answer, said("reply", turn));
                    break started;
                }
            }
        };
        assert!(started.elapsed().as_secs() < 5);
        assert_eq!(model.summary_prompts.lock().unwrap().len(), 1);
        let history = session.read().await.load_history().await.unwrap();
        let reply = said("reply", turn);
        assert!(texts(&history).contains(&reply.as_str()));
        assert_eq!(summary_in(&history), 0);
    }

    #[tokio::test(flavor = "multi_thread")]
    #[serial_test::serial(core)]
    async fn a_summary_finished_before_the_reply_shortens_a_plain_chat() {
        plain_chat_is_summarized_without_losing_anything(false).await;
    }
}
