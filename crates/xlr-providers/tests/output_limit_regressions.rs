//! Regression tests for honoring configured output token limits on all four wire protocols.

mod common;

use common::{FakeServer, ResponseSpec, sse_data, sse_done, sse_event};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use xlr_core::{ChatProvider, ChatRequest, Message, Protocol};
use xlr_providers::{ProviderConfig, UnifiedProvider};

fn body_for(config: &ProviderConfig, request: &ChatRequest) -> Value {
    match config.protocol {
        Protocol::ChatCompletions => xlr_providers::chat_completions::build_body(config, request),
        Protocol::Anthropic => xlr_providers::anthropic::build_body(config, request),
        Protocol::Responses => xlr_providers::responses::build_body(config, request),
        Protocol::Gemini => xlr_providers::gemini::build_body(config, request),
    }
}

const KEY: &str = "local-test-key";

fn request() -> ChatRequest {
    ChatRequest {
        model: String::new(),
        messages: vec![Message::user("hi")],
        tools: Vec::new(),
    }
}

fn config(protocol: Protocol, limit: Option<u64>) -> ProviderConfig {
    let mut config = ProviderConfig::new("http://127.0.0.1:9/v1", KEY, "test-model");
    config.protocol = protocol;
    config.max_output_tokens = limit;
    config.max_retries = 0;
    config
}

#[test]
fn build_body_honors_resolved_limit_and_preserves_unrelated_settings() {
    let mut chat = config(Protocol::ChatCompletions, Some(1_024));
    chat.extra_body.insert("temperature".into(), json!(0.3));
    chat.extra_body.insert("stream_options".into(), Value::Null);
    let body = body_for(&chat, &request());
    assert_eq!(body["max_tokens"], 1_024);
    assert_eq!(body["stream"], true);
    assert_eq!(body["temperature"], 0.3);
    assert!(body.get("stream_options").is_none());

    let mut anthropic = config(Protocol::Anthropic, Some(1_024));
    anthropic.reasoning_effort = Some("high".into());
    anthropic
        .extra_body
        .insert("temperature".into(), json!(0.2));
    let body = body_for(&anthropic, &request());
    assert_eq!(body["max_tokens"], 1_024);
    assert_eq!(body["stream"], true);
    assert_eq!(body["temperature"], 0.2);
    assert_eq!(body["thinking"]["type"], "adaptive");
    assert_eq!(body["output_config"]["effort"], "high");

    let mut responses = config(Protocol::Responses, Some(1_024));
    responses.reasoning_effort = Some("high".into());
    responses.prompt_cache_key = Some("cache-1".into());
    responses
        .extra_body
        .insert("temperature".into(), json!(0.1));
    let body = body_for(&responses, &request());
    assert_eq!(body["max_output_tokens"], 1_024);
    assert_eq!(body["stream"], true);
    assert_eq!(body["store"], false);
    assert_eq!(body["temperature"], 0.1);
    assert_eq!(body["reasoning"]["effort"], "high");
    assert_eq!(body["prompt_cache_key"], "cache-1");

    let mut gemini = config(Protocol::Gemini, Some(1_024));
    gemini.reasoning_effort = Some("high".into());
    gemini
        .extra_body
        .insert("generationConfig".into(), json!({"temperature": 0.4}));
    let body = body_for(&gemini, &request());
    assert_eq!(body["generationConfig"]["maxOutputTokens"], 1_024);
    assert_eq!(body["generationConfig"]["temperature"], 0.4);
    assert_eq!(
        body["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "HIGH"
    );
}

#[test]
fn unknown_limit_keeps_wire_fallback_and_legacy_extras() {
    for (protocol, key, expected) in [
        (Protocol::ChatCompletions, "max_tokens", 64_000),
        (Protocol::Anthropic, "max_tokens", 64_000),
        (Protocol::Responses, "max_output_tokens", 64_000),
    ] {
        let config = config(protocol, None);
        let body = body_for(&config, &request());
        assert_eq!(body[key], expected, "{protocol:?}");
    }
    let gemini_config = config(Protocol::Gemini, None);
    let gemini = body_for(&gemini_config, &request());
    assert_eq!(gemini["generationConfig"]["maxOutputTokens"], 64_000);

    // With no resolved limit, existing override/removal extras stay supported.
    let mut chat = config(Protocol::ChatCompletions, None);
    chat.extra_body.insert("max_tokens".into(), json!(777));
    assert_eq!(body_for(&chat, &request())["max_tokens"], 777);
    let mut responses = config(Protocol::Responses, None);
    responses
        .extra_body
        .insert("max_output_tokens".into(), json!(888));
    assert_eq!(body_for(&responses, &request())["max_output_tokens"], 888);
    let mut gemini = config(Protocol::Gemini, None);
    gemini
        .extra_body
        .insert("generationConfig".into(), json!({"maxOutputTokens": 999}));
    assert_eq!(
        body_for(&gemini, &request())["generationConfig"]["maxOutputTokens"],
        999
    );
}

#[test]
fn conflicting_limit_extras_are_rejected_before_http() {
    let cases: Vec<(Protocol, &str, Value)> = vec![
        (Protocol::ChatCompletions, "max_tokens", json!(2_048)),
        (Protocol::ChatCompletions, "max_tokens", Value::Null),
        (
            Protocol::ChatCompletions,
            "max_completion_tokens",
            json!(2_048),
        ),
        (Protocol::Anthropic, "max_tokens", json!(2_048)),
        (Protocol::Anthropic, "max_tokens", Value::Null),
        (Protocol::Responses, "max_output_tokens", json!(2_048)),
        (Protocol::Responses, "max_output_tokens", Value::Null),
        (
            Protocol::Gemini,
            "generationConfig",
            json!({"maxOutputTokens": 2_048}),
        ),
        (
            Protocol::Gemini,
            "generationConfig",
            json!({"maxOutputTokens": null}),
        ),
        (Protocol::Gemini, "generationConfig", Value::Null),
        (
            Protocol::Gemini,
            "generation_config",
            json!({"max_output_tokens": 2_048}),
        ),
        (
            Protocol::Gemini,
            "generation_config",
            json!({"maxOutputTokens": 2_048}),
        ),
        (
            Protocol::Gemini,
            "generation_config",
            json!({"max_output_tokens": null}),
        ),
        (Protocol::Gemini, "generation_config", Value::Null),
        (Protocol::Gemini, "generation_config", json!("invalid")),
        (Protocol::Gemini, "generation_config", json!([2_048])),
    ];
    for (protocol, key, value) in cases {
        let mut config = config(protocol, Some(1_024));
        config.extra_body.insert(key.into(), value.clone());
        let err = match UnifiedProvider::new(config) {
            Ok(_) => panic!("{protocol:?} {key} {value} should conflict"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("OUTPUT_LIMIT_CONFLICT"), "{err}");
    }
    // Sibling generationConfig options do not conflict and keep the resolved limit.
    let mut gemini = config(Protocol::Gemini, Some(1_024));
    gemini
        .extra_body
        .insert("generationConfig".into(), json!({"temperature": 0.2}));
    assert!(UnifiedProvider::new(gemini).is_ok());
    // Snake-case generation_config duplicates generationConfig on the wire even with sibling keys.
    let mut gemini = config(Protocol::Gemini, Some(1_024));
    gemini
        .extra_body
        .insert("generation_config".into(), json!({"temperature": 0.2}));
    let err = match UnifiedProvider::new(gemini) {
        Ok(_) => panic!("snake-case generation_config should conflict"),
        Err(err) => err.to_string(),
    };
    assert!(err.contains("OUTPUT_LIMIT_CONFLICT"), "{err}");
}

#[test]
fn zero_resolved_output_limit_is_rejected() {
    for protocol in [
        Protocol::ChatCompletions,
        Protocol::Anthropic,
        Protocol::Responses,
        Protocol::Gemini,
    ] {
        let config = config(protocol, Some(0));
        let err = match UnifiedProvider::new(config) {
            Ok(_) => panic!("{protocol:?} zero output limit should be rejected"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("positive integer"), "{err}");
    }
}

#[test]
fn snake_case_generation_config_conflicts_make_zero_http_requests() {
    let server = FakeServer::start(Box::new(|_, _| ResponseSpec::sse(Vec::new())));
    let cases = [
        json!({"max_output_tokens": 500}),
        json!({"maxOutputTokens": 500}),
        json!({"max_output_tokens": null}),
        Value::Null,
        json!("invalid"),
    ];
    for value in cases {
        let mut cfg = ProviderConfig::new(server.base_url(), KEY, "test-model");
        cfg.protocol = Protocol::Gemini;
        cfg.max_output_tokens = Some(1_024);
        cfg.max_retries = 0;
        cfg.extra_body
            .insert("generation_config".into(), value.clone());
        let err = match UnifiedProvider::new(cfg) {
            Ok(_) => panic!("generation_config {value} should conflict"),
            Err(err) => err.to_string(),
        };
        assert!(err.contains("OUTPUT_LIMIT_CONFLICT"), "{err}");
    }
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn all_four_protocols_send_the_resolved_limit_over_http() {
    let cases = [
        (
            Protocol::ChatCompletions,
            1_024u64,
            vec![
                sse_data(&json!({"choices":[{"index":0,"delta":{"content":"ok"}}]})),
                sse_data(&json!({"choices":[{"index":0,"delta":{},"finish_reason":"stop"}]})),
                sse_done(),
            ],
            "max_tokens",
        ),
        (
            Protocol::Anthropic,
            2_048u64,
            vec![
                sse_event(
                    "content_block_start",
                    &json!({
                        "type": "content_block_start",
                        "index": 0,
                        "content_block": {"type": "text", "text": ""}
                    }),
                ),
                sse_data(&json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": "ok"}
                })),
                sse_event(
                    "content_block_stop",
                    &json!({"type": "content_block_stop", "index": 0}),
                ),
                sse_event(
                    "message_delta",
                    &json!({"type": "message_delta", "delta": {"stop_reason": "end_turn"}}),
                ),
                sse_event("message_stop", &json!({"type": "message_stop"})),
            ],
            "max_tokens",
        ),
        (
            Protocol::Responses,
            3_072u64,
            vec![
                sse_event(
                    "response.output_text.delta",
                    &json!({
                        "type": "response.output_text.delta",
                        "output_index": 0,
                        "item_id": "msg_1",
                        "delta": "ok"
                    }),
                ),
                sse_event(
                    "response.completed",
                    &json!({"type": "response.completed", "response": {"status": "completed"}}),
                ),
            ],
            "max_output_tokens",
        ),
        (
            Protocol::Gemini,
            4_096u64,
            vec![sse_data(&json!({
                "candidates": [{"content": {"parts": [{"text": "ok"}]}, "finishReason": "STOP"}]
            }))],
            "max_output_tokens",
        ),
    ];
    for (protocol, limit, parts, _) in cases {
        let server = FakeServer::start(Box::new(move |_req, _| ResponseSpec::sse(parts.clone())));
        let mut cfg = ProviderConfig::new(server.base_url(), KEY, "test-model");
        cfg.protocol = protocol;
        cfg.max_output_tokens = Some(limit);
        cfg.max_retries = 0;
        let provider = UnifiedProvider::new(cfg).unwrap();
        let cancel = CancellationToken::new();
        let mut deltas = Vec::new();
        provider
            .complete_turn(&request(), &cancel, &mut |delta| deltas.push(delta))
            .await
            .unwrap_or_else(|err| panic!("{protocol:?}: {err}"));
        let requests = server.requests();
        assert_eq!(requests.len(), 1, "{protocol:?}");
        let sent = &requests[0].body;
        match protocol {
            Protocol::ChatCompletions | Protocol::Anthropic => {
                assert_eq!(sent["max_tokens"], limit, "{protocol:?} {sent}");
            }
            Protocol::Responses => {
                assert_eq!(sent["max_output_tokens"], limit, "{protocol:?} {sent}");
            }
            Protocol::Gemini => {
                assert_eq!(
                    sent["generationConfig"]["maxOutputTokens"], limit,
                    "{protocol:?} {sent}"
                );
            }
        }
        if protocol != Protocol::Gemini {
            assert_eq!(sent["stream"], true, "{protocol:?}");
        }
    }
}
