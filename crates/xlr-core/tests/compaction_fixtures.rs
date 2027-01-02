//! Offline regression tests driven by committed JSON fixtures (zero network calls).

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::task::{Context, Poll};

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use xlr_core::{
    Agent, AgentConfig, AgentEvent, ChatProvider, ChatRequest, ContextBudget, FinishReason,
    Message, ModelReply, ProviderError, Role, SUMMARY_HEADER, StreamDelta, ToolCall, ToolExecutor,
    ToolOutcome, ToolSchema, compact_conversation, compact_conversation_deterministic,
    estimate_request_tokens, find_compaction_split, validate_pairing,
};

fn fixture(name: &str) -> Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name);
    let text = std::fs::read_to_string(&path)
        .unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()));
    serde_json::from_str(&text).unwrap_or_else(|err| panic!("invalid fixture {name}: {err}"))
}

fn fixture_messages(name: &str) -> Vec<Message> {
    let value = fixture(name);
    serde_json::from_value(value["messages"].clone()).unwrap()
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut context = Context::from_waker(waker);
    let mut future = Box::pin(future);
    loop {
        match future.as_mut().poll(&mut context) {
            Poll::Ready(value) => return value,
            Poll::Pending => std::thread::yield_now(),
        }
    }
}

fn assistant_reply(content: &str) -> ModelReply {
    ModelReply {
        message: Message::assistant(Some(content.to_string()), Vec::new()),
        finish_reason: Some(FinishReason::Stop),
        usage: None,
    }
}

struct ScriptedProvider {
    turn_replies: Mutex<VecDeque<Result<ModelReply, ProviderError>>>,
    compaction_replies: Mutex<VecDeque<Result<ModelReply, ProviderError>>>,
    turn_requests: Mutex<Vec<ChatRequest>>,
    compaction_requests: Mutex<Vec<ChatRequest>>,
}

impl ScriptedProvider {
    fn new(
        turn_replies: Vec<Result<ModelReply, ProviderError>>,
        compaction_replies: Vec<Result<ModelReply, ProviderError>>,
    ) -> Self {
        Self {
            turn_replies: Mutex::new(turn_replies.into()),
            compaction_replies: Mutex::new(compaction_replies.into()),
            turn_requests: Mutex::new(Vec::new()),
            compaction_requests: Mutex::new(Vec::new()),
        }
    }
}

impl ChatProvider for ScriptedProvider {
    fn complete_turn<'a>(
        &'a self,
        request: &'a ChatRequest,
        _cancel: &'a CancellationToken,
        on_delta: &'a mut dyn FnMut(StreamDelta),
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply, ProviderError>> + 'a>> {
        Box::pin(async move {
            self.turn_requests.lock().unwrap().push(request.clone());
            let reply = self
                .turn_replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(ProviderError::failed("no scripted turn reply")))?;
            if let Some(content) = reply.message.content.as_deref() {
                on_delta(StreamDelta::Text(content.to_string()));
            }
            Ok(reply)
        })
    }

    fn complete_compaction<'a>(
        &'a self,
        request: &'a ChatRequest,
        _cancel: &'a CancellationToken,
        _on_delta: &'a mut dyn FnMut(StreamDelta),
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply, ProviderError>> + 'a>> {
        Box::pin(async move {
            self.compaction_requests
                .lock()
                .unwrap()
                .push(request.clone());
            self.compaction_replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(ProviderError::failed("no scripted compaction reply")))
        })
    }
}

struct FixtureTools;

impl ToolExecutor for FixtureTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        vec![ToolSchema {
            name: "read".to_string(),
            description: "Read a file".to_string(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }),
        }]
    }

    fn has_tool(&self, name: &str) -> bool {
        name == "read"
    }

    fn execute<'a>(
        &'a self,
        _call: &'a ToolCall,
        _args: &'a Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = ToolOutcome> + 'a>> {
        Box::pin(async move { ToolOutcome::ok("fixture tool body") })
    }
}

#[test]
fn fixtures_parse_and_estimate_deterministically() {
    let long = fixture_messages("long_tool_conversation.json");
    let boundary = fixture_messages("tool_boundary_compaction.json");
    let overflow = fixture_messages("overflow_recovery_session.json");
    assert!(long.len() >= 8);
    assert!(boundary.len() >= 8);
    assert!(overflow.len() >= 6);
    let first = estimate_request_tokens(Some("system"), &long, &[]);
    let second = estimate_request_tokens(Some("system"), &long, &[]);
    assert_eq!(first, second);
    assert!(
        first > 1_000,
        "fixture should exceed a small budget: {first}"
    );
    assert!(validate_pairing(&long).is_ok());
    assert!(validate_pairing(&boundary).is_ok());
    assert!(validate_pairing(&overflow).is_ok());
}

#[test]
fn fixture_pre_turn_compaction_triggers_and_emits_event() {
    block_on(async {
        let mut messages = fixture_messages("long_tool_conversation.json");
        // Keep only the pre-existing conversation; the new prompt is appended by `run`.
        let original_len = messages.len();
        let provider = ScriptedProvider::new(
            vec![Ok(assistant_reply("FINAL ANSWER"))],
            vec![Ok(assistant_reply("Model summary of earlier tool work."))],
        );
        let tools = FixtureTools;
        let cancel = CancellationToken::new();
        let mut agent = Agent::new(
            Some("system prompt".to_string()),
            AgentConfig {
                max_turns: 10,
                recover_on_length: true,
                context_window: Some(3_000),
            },
        )
        .with_context_budget(Some(ContextBudget::new(3_000, None)));
        agent.set_messages(std::mem::take(&mut messages));
        let mut events = Vec::new();
        let outcome = agent
            .run("final question", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error, "{events:?}");
        assert!(!outcome.aborted);
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::Compaction {
                fallback: false,
                ..
            }
        )));
        assert!(validate_pairing(agent.messages()).is_ok());
        assert!(
            agent
                .messages()
                .first()
                .unwrap()
                .content_text()
                .starts_with(SUMMARY_HEADER),
            "compacted history must start with the summary header"
        );
        assert!(
            agent.messages().len() < original_len + 1,
            "compaction must reduce message count"
        );
        let compaction_requests = provider.compaction_requests.lock().unwrap();
        assert_eq!(compaction_requests.len(), 1);
        assert!(compaction_requests[0].tools.is_empty());
        assert!(
            compaction_requests[0].messages[0]
                .content_text()
                .contains("Summarize")
        );
        let turn_requests = provider.turn_requests.lock().unwrap();
        assert_eq!(turn_requests.len(), 1);
        assert!(validate_pairing(&turn_requests[0].messages).is_ok());
        assert_eq!(turn_requests[0].messages[0].role, Role::System);
        assert!(
            turn_requests[0]
                .messages
                .iter()
                .any(|message| message.content_text().starts_with(SUMMARY_HEADER))
        );
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::Text { delta } if delta == "FINAL ANSWER"
        )));
    });
}

#[test]
fn tool_boundary_fixture_never_splits_tool_groups() {
    let value = fixture("tool_boundary_compaction.json");
    let messages: Vec<Message> = serde_json::from_value(value["messages"].clone()).unwrap();
    let keep_recent = value["keep_recent_tokens"].as_u64().unwrap();
    let split = find_compaction_split(&messages, keep_recent).expect("fixture must be compactable");
    assert_eq!(
        messages[split].role,
        Role::Assistant,
        "split must land on an assistant tool-call unit start"
    );
    assert!(
        !messages[split].tool_calls().is_empty(),
        "fixture split must exercise an assistant+tool group"
    );
    assert!(
        split > 0 && messages[split - 1].role != Role::Assistant,
        "split must not cut inside a tool group"
    );
    assert!(validate_pairing(&messages[split..]).is_ok());
    let mut compacted = messages.clone();
    let outcome =
        compact_conversation_deterministic(Some("system"), &[], &mut compacted, keep_recent, 1_000)
            .unwrap();
    assert_eq!(outcome.dropped_count, split);
    assert_eq!(outcome.dropped_count + outcome.kept_count, messages.len());
    assert!(outcome.used_fallback);
    assert!(validate_pairing(&compacted).is_ok());
    assert!(
        compacted[0]
            .content_text()
            .starts_with(&format!("{SUMMARY_HEADER}\n\n"))
    );
    assert!(
        outcome.summary.contains("User asked"),
        "{}",
        outcome.summary
    );
    assert!(
        outcome.summary.contains("Tool calls"),
        "{}",
        outcome.summary
    );
}

#[test]
fn overflow_recovery_fixture_compacts_and_retries_once() {
    block_on(async {
        let messages = fixture_messages("overflow_recovery_session.json");
        let provider = ScriptedProvider::new(
            vec![
                Err(ProviderError::failed(
                    "HTTP 400: maximum context length exceeded",
                )),
                Ok(assistant_reply("recovered answer")),
            ],
            vec![],
        );
        let tools = FixtureTools;
        let cancel = CancellationToken::new();
        let mut agent = Agent::new(
            Some("system".to_string()),
            AgentConfig {
                max_turns: 10,
                recover_on_length: true,
                context_window: Some(128_000),
            },
        )
        .with_context_budget(Some(ContextBudget::new(128_000, None)));
        agent.set_messages(messages);
        let mut events = Vec::new();
        let outcome = agent
            .run("finish now", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error, "{events:?}");
        assert_eq!(outcome.turns, 1);
        let requests = provider.turn_requests.lock().unwrap();
        assert_eq!(requests.len(), 2, "request 1 fails, request 2 retries");
        assert_eq!(provider.compaction_requests.lock().unwrap().len(), 0);
        assert!(validate_pairing(agent.messages()).is_ok());
        assert!(validate_pairing(&requests[1].messages).is_ok());
        let compaction: Vec<&AgentEvent> = events
            .iter()
            .filter(|event| matches!(event, AgentEvent::Compaction { .. }))
            .collect();
        assert_eq!(compaction.len(), 1, "{events:?}");
        match compaction[0] {
            AgentEvent::Compaction {
                tokens_before,
                tokens_after,
                fallback,
                ..
            } => {
                assert!(tokens_after < tokens_before);
                assert!(*fallback);
            }
            _ => unreachable!(),
        }
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::Text { delta } if delta == "recovered answer"
        )));
    });
}

#[test]
fn non_compactable_single_prompt_fails_cleanly_without_retry_loop() {
    block_on(async {
        let provider = ScriptedProvider::new(
            vec![
                Err(ProviderError::failed(
                    "HTTP 400: maximum context length exceeded",
                )),
                Ok(assistant_reply("must not be retried")),
            ],
            vec![],
        );
        let tools = FixtureTools;
        let cancel = CancellationToken::new();
        let mut agent = Agent::new(
            None,
            AgentConfig {
                max_turns: 10,
                recover_on_length: true,
                context_window: Some(128_000),
            },
        )
        .with_context_budget(Some(ContextBudget::new(128_000, None)));
        let mut events = Vec::new();
        let outcome = agent
            .run(
                "single oversized prompt that cannot be compacted",
                &provider,
                &tools,
                &cancel,
                &mut |event| events.push(event),
            )
            .await;
        assert!(outcome.had_error);
        assert_eq!(provider.turn_requests.lock().unwrap().len(), 1);
        assert!(validate_pairing(agent.messages()).is_ok());
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::Error { message } if message.contains("maximum context length")
        )));
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::Compaction { .. }))
        );
    });
}

#[test]
fn model_summary_error_falls_back_to_deterministic_summary() {
    block_on(async {
        let provider = ScriptedProvider::new(
            vec![Ok(assistant_reply("answer after fallback"))],
            vec![Err(ProviderError::failed(
                "HTTP 500: summary backend error",
            ))],
        );
        let tools = FixtureTools;
        let cancel = CancellationToken::new();
        let mut agent = Agent::new(
            Some("system".to_string()),
            AgentConfig {
                max_turns: 10,
                recover_on_length: true,
                context_window: Some(3_000),
            },
        )
        .with_context_budget(Some(ContextBudget::new(3_000, None)));
        agent.set_messages(fixture_messages("long_tool_conversation.json"));
        let mut events = Vec::new();
        let outcome = agent
            .run("after failure", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error, "{events:?}");
        let compaction = events
            .iter()
            .find_map(|event| match event {
                AgentEvent::Compaction {
                    summary, fallback, ..
                } => Some((summary.clone(), *fallback)),
                _ => None,
            })
            .expect("compaction event");
        assert!(compaction.1, "must use deterministic fallback");
        assert!(
            compaction.0.contains("User asked") || compaction.0.contains("Tool calls"),
            "{}",
            compaction.0
        );
        assert_eq!(provider.compaction_requests.lock().unwrap().len(), 1);
        assert_eq!(provider.turn_requests.lock().unwrap().len(), 1);
    });
}

#[test]
fn privacy_denial_and_cancellation_propagate_without_fallback() {
    block_on(async {
        let cancel = CancellationToken::new();
        let mut messages = vec![
            Message::user("old prompt"),
            Message::assistant(Some("old answer".to_string()), Vec::new()),
            Message::user("newest"),
        ];
        let original = messages.clone();
        let provider = ScriptedProvider::new(
            vec![],
            vec![Err(ProviderError::failed(
                "PRIVACY_DISCLOSURE_DENIED: disclosure grant is required before sending restricted data",
            ))],
        );
        let err = compact_conversation(&provider, &cancel, None, &[], &mut messages, 10, 500)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("PRIVACY_DISCLOSURE_DENIED"));
        assert_eq!(messages, original);

        let provider = ScriptedProvider::new(vec![], vec![Ok(assistant_reply("must not be used"))]);
        cancel.cancel();
        let err = compact_conversation(&provider, &cancel, None, &[], &mut messages, 10, 500)
            .await
            .unwrap_err();
        assert!(matches!(err, ProviderError::Cancelled));
        assert_eq!(messages, original);
    });
}

#[test]
fn compact_now_reports_nothing_for_short_history_and_compacts_long_history() {
    block_on(async {
        let cancel = CancellationToken::new();
        let provider = ScriptedProvider::new(
            vec![],
            vec![
                Ok(assistant_reply("summary 1")),
                Ok(assistant_reply("summary 2")),
            ],
        );
        let mut agent = Agent::new(Some("system".to_string()), AgentConfig::default())
            .with_context_budget(Some(ContextBudget::new(128_000, None)));
        let mut events = Vec::new();
        let none = agent
            .compact_now(&provider, &cancel, &mut |event| events.push(event))
            .await
            .unwrap();
        assert!(none.is_none());
        assert!(events.is_empty());

        agent.set_messages(fixture_messages("long_tool_conversation.json"));
        let before = agent.messages().len();
        let outcome = agent
            .compact_now(&provider, &cancel, &mut |event| events.push(event))
            .await
            .unwrap()
            .expect("long fixture compacts");
        assert!(outcome.tokens_after < outcome.tokens_before);
        assert!(outcome.dropped_count > 0);
        assert!(outcome.kept_count > 0);
        assert!(agent.messages().len() < before);
        assert!(validate_pairing(agent.messages()).is_ok());
        assert!(events.iter().any(|event| matches!(
            event,
            AgentEvent::Compaction {
                fallback: false,
                ..
            }
        )));
    });
}

struct HugeSchemaTools;

impl ToolExecutor for HugeSchemaTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        vec![ToolSchema {
            name: "read".to_string(),
            description: "x".repeat(4_000),
            parameters: serde_json::json!({"type": "object"}),
        }]
    }

    fn has_tool(&self, name: &str) -> bool {
        name == "read"
    }

    fn execute<'a>(
        &'a self,
        _call: &'a ToolCall,
        _args: &Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = ToolOutcome> + 'a>> {
        Box::pin(async move { ToolOutcome::ok("unused") })
    }
}

#[test]
fn automatic_compaction_keeps_history_when_tokens_do_not_shrink_but_manual_still_compacts() {
    block_on(async {
        let cancel = CancellationToken::new();
        let provider = ScriptedProvider::new(
            vec![
                Ok(assistant_reply("first answer")),
                Ok(assistant_reply("second answer")),
            ],
            vec![
                Ok(assistant_reply(&"long summary ".repeat(80))),
                Ok(assistant_reply(&"summary ".repeat(80))),
            ],
        );
        let tools = HugeSchemaTools;
        let mut agent = Agent::new(
            Some("system".to_string()),
            AgentConfig {
                max_turns: 10,
                recover_on_length: true,
                context_window: Some(1_000),
            },
        )
        .with_context_budget(Some(ContextBudget::new(1_000, None)));
        agent.set_messages(vec![
            Message::user("old question"),
            Message::assistant(Some("old answer".to_string()), Vec::new()),
        ]);
        let mut events = Vec::new();
        let outcome = agent
            .run("new prompt", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error, "{events:?}");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::Compaction { .. })),
            "non-reducing auto compaction must not emit or replace history: {events:?}"
        );
        let texts: Vec<String> = agent
            .messages()
            .iter()
            .map(|message| message.content_text().to_string())
            .collect();
        assert!(texts.iter().any(|text| text == "old question"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "new prompt"), "{texts:?}");

        // A second turn must also not churn the history.
        events.clear();
        let outcome = agent
            .run("third prompt", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error, "{events:?}");
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, AgentEvent::Compaction { .. })),
            "{events:?}"
        );

        // Manual /compact still compacts whenever there are compactable turns.
        events.clear();
        let manual = agent
            .compact_now(&provider, &cancel, &mut |event| events.push(event))
            .await
            .unwrap()
            .expect("manual compaction must not be gated on token reduction");
        assert!(manual.dropped_count > 0);
        assert!(manual.kept_count > 0);
        assert!(
            events
                .iter()
                .any(|event| matches!(event, AgentEvent::Compaction { .. }))
        );
    });
}
