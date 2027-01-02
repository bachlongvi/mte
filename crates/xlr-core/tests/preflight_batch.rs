//! Regression tests for preflight on every batched read-only tool call.

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use xlr_core::{
    Agent, AgentConfig, AgentEvent, ChatProvider, ChatRequest, FinishReason, Message, ModelReply,
    ProviderError, StreamDelta, ToolCall, ToolExecutor, ToolOutcome, ToolSchema, validate_pairing,
};

struct FakeProvider {
    replies: Mutex<VecDeque<Result<ModelReply, ProviderError>>>,
    requests: Mutex<Vec<ChatRequest>>,
}

impl FakeProvider {
    fn new(replies: Vec<ModelReply>) -> Self {
        Self {
            replies: Mutex::new(replies.into_iter().map(Ok).collect()),
            requests: Mutex::new(Vec::new()),
        }
    }
}

impl ChatProvider for FakeProvider {
    fn complete_turn<'a>(
        &'a self,
        request: &'a ChatRequest,
        _cancel: &'a CancellationToken,
        on_delta: &'a mut dyn FnMut(StreamDelta),
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply, ProviderError>> + 'a>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(request.clone());
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or_else(|| Err(ProviderError::failed("no more replies")))?;
            if let Some(content) = reply.message.content.as_deref()
                && !content.is_empty()
            {
                on_delta(StreamDelta::Text(content.to_string()));
            }
            Ok(reply)
        })
    }
}

fn reply(calls: Vec<ToolCall>) -> ModelReply {
    let has_calls = !calls.is_empty();
    ModelReply {
        message: Message {
            role: xlr_core::Role::Assistant,
            content: None,
            tool_calls: if has_calls { Some(calls) } else { None },
            tool_call_id: None,
            reasoning_content: None,
            native_reasoning: None,
        },
        finish_reason: Some(if has_calls {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        }),
        usage: None,
    }
}

fn final_reply() -> ModelReply {
    ModelReply {
        message: Message::assistant(Some("done".to_string()), Vec::new()),
        finish_reason: Some(FinishReason::Stop),
        usage: None,
    }
}

struct RecordingTools {
    deny: HashMap<String, String>,
    preflight_calls: Mutex<Vec<String>>,
    executed: Mutex<Vec<String>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
}

impl RecordingTools {
    fn new(deny: &[&str]) -> Self {
        Self {
            deny: deny
                .iter()
                .map(|id| ((*id).to_string(), format!("preflight blocked {id}")))
                .collect(),
            preflight_calls: Mutex::new(Vec::new()),
            executed: Mutex::new(Vec::new()),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
        }
    }
}

struct ActiveGuard<'a>(&'a AtomicUsize);
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

struct YieldN(usize);
impl Future for YieldN {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 == 0 {
            Poll::Ready(())
        } else {
            self.0 -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

impl ToolExecutor for RecordingTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        ["read", "search", "glob", "shell"]
            .into_iter()
            .map(|name| ToolSchema {
                name: name.to_string(),
                description: name.to_string(),
                parameters: json!({"type": "object"}),
            })
            .collect()
    }

    fn has_tool(&self, name: &str) -> bool {
        matches!(name, "read" | "search" | "glob" | "shell")
    }

    fn is_mutating(&self, name: &str) -> bool {
        name == "shell"
    }

    fn is_read_only_parallel(&self, name: &str) -> bool {
        matches!(name, "read" | "search" | "glob")
    }

    fn preflight(&self, call: &ToolCall, _args: &Value) -> Result<(), String> {
        self.preflight_calls.lock().unwrap().push(call.id.clone());
        if let Some(message) = self.deny.get(&call.id) {
            Err(message.clone())
        } else {
            Ok(())
        }
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
        _args: &'a Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = ToolOutcome> + 'a>> {
        Box::pin(async move {
            let id = call.id.clone();
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            let mut max = self.max_active.load(Ordering::SeqCst);
            while active > max {
                match self.max_active.compare_exchange(
                    max,
                    active,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                ) {
                    Ok(_) => break,
                    Err(current) => max = current,
                }
            }
            let _guard = ActiveGuard(&self.active);
            self.executed.lock().unwrap().push(id.clone());
            YieldN(2).await;
            ToolOutcome::ok(format!("ok-{id}"))
        })
    }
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

fn read_calls(count: usize) -> Vec<ToolCall> {
    (0..count)
        .map(|index| {
            let name = ["read", "search", "glob"][index % 3];
            ToolCall::new(format!("c{index}"), name, format!(r#"{{"id":"c{index}"}}"#))
        })
        .collect()
}

fn run_with_denied(
    denied: &[&str],
    count: usize,
) -> (Vec<AgentEvent>, Vec<String>, Vec<String>, usize, Agent) {
    block_on(async {
        let provider = FakeProvider::new(vec![reply(read_calls(count)), final_reply()]);
        let tools = RecordingTools::new(denied);
        let cancel = CancellationToken::new();
        let mut agent = Agent::new(None, AgentConfig::default());
        let mut events = Vec::new();
        let outcome = agent
            .run("go", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error);
        assert!(validate_pairing(agent.messages()).is_ok());
        (
            events,
            tools.preflight_calls.lock().unwrap().clone(),
            tools.executed.lock().unwrap().clone(),
            tools.max_active.load(Ordering::SeqCst),
            agent,
        )
    })
}

#[test]
fn preflight_runs_once_and_middle_denial_keeps_neighbors_runnable_in_order() {
    let (events, preflight, executed, max_active, agent) = run_with_denied(&["c2"], 6);
    assert_eq!(
        preflight,
        vec!["c0", "c1", "c2", "c3", "c4", "c5"],
        "every eligible batched call is preflighted exactly once"
    );
    assert_eq!(
        executed,
        vec!["c0", "c1", "c3", "c4", "c5"],
        "denied call must not execute while neighbors do"
    );
    assert!((2..=4).contains(&max_active), "max_active={max_active}");
    let starts: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolStart { call } => Some(call.id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(starts, vec!["c0", "c1", "c3", "c4", "c5"]);
    let ends: Vec<(&str, &str, bool)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolEnd {
                call,
                result,
                error,
            } => Some((call.id.as_str(), result.as_str(), *error)),
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 6);
    assert_eq!(
        ends.iter().map(|(id, _, _)| *id).collect::<Vec<_>>(),
        vec!["c0", "c1", "c2", "c3", "c4", "c5"]
    );
    assert!(ends[2].2, "{ends:?}");
    assert_eq!(ends[2].1, "Error: preflight blocked c2");
    assert!(
        !ends
            .iter()
            .any(|(id, result, error)| *id != "c2" && (*error || result.starts_with("Error:")))
    );
    let results: Vec<String> = agent
        .messages()
        .iter()
        .filter(|message| message.role == xlr_core::Role::Tool)
        .map(|message| {
            format!(
                "{}:{}",
                message.tool_call_id.as_deref().unwrap(),
                message.content_text()
            )
        })
        .collect();
    assert_eq!(
        results,
        vec![
            "c0:ok-c0",
            "c1:ok-c1",
            "c2:Error: preflight blocked c2",
            "c3:ok-c3",
            "c4:ok-c4",
            "c5:ok-c5"
        ]
    );
}

#[test]
fn preflight_denies_final_call_and_bounds_more_than_four_reads() {
    let (events, preflight, executed, max_active, _agent) = run_with_denied(&["c5"], 6);
    assert_eq!(preflight, vec!["c0", "c1", "c2", "c3", "c4", "c5"]);
    assert_eq!(executed, vec!["c0", "c1", "c2", "c3", "c4"]);
    assert!((2..=4).contains(&max_active), "max_active={max_active}");
    let ends: Vec<(&str, bool)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolEnd { call, error, .. } => Some((call.id.as_str(), *error)),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        vec![
            ("c0", false),
            ("c1", false),
            ("c2", false),
            ("c3", false),
            ("c4", false),
            ("c5", true),
        ]
    );
    assert!(
        !events
            .iter()
            .any(|event| matches!(event, AgentEvent::ToolStart { call } if call.id == "c5"))
    );
}

#[test]
fn malformed_arguments_and_following_mutation_remain_barriers() {
    block_on(async {
        let calls = vec![
            ToolCall::new("c0", "read", r#"{"id":"c0"}"#),
            ToolCall::new("c1", "read", "{bad json"),
            ToolCall::new("c2", "read", r#"{"id":"c2"}"#),
            ToolCall::new("c3", "shell", r#"{"command":"echo hi"}"#),
            ToolCall::new("c4", "read", r#"{"id":"c4"}"#),
        ];
        let provider = FakeProvider::new(vec![reply(calls), final_reply()]);
        let tools = RecordingTools::new(&[]);
        let cancel = CancellationToken::new();
        let mut agent = Agent::new(None, AgentConfig::default());
        let mut events = Vec::new();
        let outcome = agent
            .run("go", &provider, &tools, &cancel, &mut |event| {
                events.push(event)
            })
            .await;
        assert!(!outcome.had_error);
        assert!(validate_pairing(agent.messages()).is_ok());
        assert_eq!(
            tools.preflight_calls.lock().unwrap().as_slice(),
            &["c0", "c2", "c3", "c4"]
        );
        assert_eq!(
            tools.executed.lock().unwrap().as_slice(),
            &["c0", "c2", "c3", "c4"]
        );
        let ends: Vec<(&str, bool)> = events
            .iter()
            .filter_map(|event| match event {
                AgentEvent::ToolEnd { call, error, .. } => Some((call.id.as_str(), *error)),
                _ => None,
            })
            .collect();
        assert_eq!(
            ends,
            vec![
                ("c0", false),
                ("c1", true),
                ("c2", false),
                ("c3", false),
                ("c4", false),
            ]
        );
    });
}
