//! Deterministic context budgeting, safe-boundary compaction, and overflow recovery helpers.
//!
//! This module contains no HTTP, filesystem, terminal or process code. Token estimates use a
//! conservative byte heuristic (`ceil(len / 4)` plus fixed per-message overhead) so they are
//! identical across operating systems.

use tokio_util::sync::CancellationToken;

use crate::agent::ChatProvider;
use crate::clip::clip;
use crate::types::{ChatRequest, Message, ProviderError, Role, StreamDelta, ToolSchema};

/// Header marking the user message that carries a compaction summary. Matches
/// `xlr-runtime::session::SUMMARY_HEADER`.
pub const SUMMARY_HEADER: &str = "[Context summary from earlier turns]";

/// Fixed token overhead charged for every message (role/framing metadata).
pub const PER_MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Default output-token reserve cap when a model does not declare `max_output_tokens`.
pub const DEFAULT_OUTPUT_RESERVE_TOKENS: u64 = 8_192;

/// Default context window used when no budget is configured.
pub const DEFAULT_CONTEXT_WINDOW: u64 = 128_000;

/// Default upper bound for a generated or deterministic summary.
pub const MAX_SUMMARY_CHARS: usize = 8_000;

const MIN_TOOL_RESULT_CHARS: usize = 32;
const TRANSCRIPT_MESSAGE_CHARS: usize = 4_000;

const OVERFLOW_ERROR_NEEDLES: [&str; 9] = [
    "maximum context length",
    "context_length_exceeded",
    "context window",
    "prompt is too long",
    "input is too long",
    "too many tokens",
    "token count exceeds",
    "exceeds the maximum number of tokens",
    "request too large",
];

/// Conservative deterministic token estimate for a piece of text.
pub fn estimate_text_tokens(text: &str) -> u64 {
    ((text.len() as u64).saturating_add(3)) / 4
}

/// Conservative deterministic token estimate for one message, including tool call arguments.
pub fn estimate_message_tokens(message: &Message) -> u64 {
    let mut total = PER_MESSAGE_OVERHEAD_TOKENS;
    total = total.saturating_add(estimate_text_tokens(message.content_text()));
    if let Some(calls) = &message.tool_calls {
        for call in calls {
            total = total.saturating_add(PER_MESSAGE_OVERHEAD_TOKENS);
            total = total.saturating_add(estimate_text_tokens(&call.id));
            total = total.saturating_add(estimate_text_tokens(&call.function.name));
            total = total.saturating_add(estimate_text_tokens(&call.function.arguments));
        }
    }
    if let Some(id) = &message.tool_call_id {
        total = total.saturating_add(estimate_text_tokens(id));
    }
    total
}

/// Estimate the full request size including the system prompt, conversation, and tool schemas.
pub fn estimate_request_tokens(
    system: Option<&str>,
    messages: &[Message],
    tools: &[ToolSchema],
) -> u64 {
    let mut total = system
        .map(|text| estimate_text_tokens(text).saturating_add(PER_MESSAGE_OVERHEAD_TOKENS))
        .unwrap_or(0);
    for message in messages {
        total = total.saturating_add(estimate_message_tokens(message));
    }
    for tool in tools {
        total = total.saturating_add(PER_MESSAGE_OVERHEAD_TOKENS);
        total = total.saturating_add(estimate_text_tokens(&tool.name));
        total = total.saturating_add(estimate_text_tokens(&tool.description));
        total = total.saturating_add(estimate_text_tokens(&tool.parameters.to_string()));
    }
    total
}

/// Context-window budget derived from resolved model metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextBudget {
    pub context_window: u64,
    pub max_output_tokens: Option<u64>,
}

impl Default for ContextBudget {
    fn default() -> Self {
        Self {
            context_window: DEFAULT_CONTEXT_WINDOW,
            max_output_tokens: None,
        }
    }
}

impl ContextBudget {
    pub fn new(context_window: u64, max_output_tokens: Option<u64>) -> Self {
        Self {
            context_window,
            max_output_tokens,
        }
    }

    /// Tokens reserved for model output: `min(max_output_tokens or 8192, context_window / 4)`.
    pub fn reserve_output_tokens(&self) -> u64 {
        let cap = self
            .max_output_tokens
            .unwrap_or(DEFAULT_OUTPUT_RESERVE_TOKENS);
        cap.min(self.context_window / 4)
    }

    /// Tokens available for input after reserving output space.
    pub fn input_budget(&self) -> u64 {
        self.context_window
            .saturating_sub(self.reserve_output_tokens())
    }

    /// Pre-turn compaction trigger: 80% of the input budget.
    pub fn compact_trigger_tokens(&self) -> u64 {
        self.input_budget().saturating_mul(80) / 100
    }

    /// Newest messages kept verbatim during compaction: ~30% of the input budget.
    pub fn keep_recent_tokens(&self) -> u64 {
        self.input_budget().saturating_mul(30) / 100
    }
}

/// Result of one compaction pass over the conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompactionOutcome {
    pub summary: String,
    pub tokens_before: u64,
    pub tokens_after: u64,
    pub dropped_count: usize,
    pub kept_count: usize,
    pub used_fallback: bool,
}

/// True when a provider error message looks like a context-window overflow.
pub fn is_context_overflow_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    OVERFLOW_ERROR_NEEDLES
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Group messages into indivisible units: standalone messages, or an assistant tool-call message
/// together with all immediately following tool results.
fn message_units(messages: &[Message]) -> Vec<(usize, usize)> {
    let mut units = Vec::new();
    let mut index = 0usize;
    while index < messages.len() {
        let start = index;
        let mut end = index + 1;
        if messages[index].role == Role::Assistant && !messages[index].tool_calls().is_empty() {
            while end < messages.len() && messages[end].role == Role::Tool {
                end += 1;
            }
        }
        units.push((start, end));
        index = end;
    }
    units
}

/// Return the message index where the compacted suffix starts, or `None` when there is nothing
/// older than the newest unit to compact.
///
/// The split is always on an atomic unit boundary and never inside an
/// `Assistant(tool_calls) + Tool results` group. The newest active unit is never dropped.
pub fn find_compaction_split(messages: &[Message], keep_recent_tokens: u64) -> Option<usize> {
    let units = message_units(messages);
    if units.len() < 2 {
        return None;
    }
    let unit_tokens: Vec<u64> = units
        .iter()
        .map(|(start, end)| {
            messages[*start..*end]
                .iter()
                .map(estimate_message_tokens)
                .fold(0u64, u64::saturating_add)
        })
        .collect();
    let total_tokens = unit_tokens
        .iter()
        .fold(0u64, |total, tokens| total.saturating_add(*tokens));
    if total_tokens <= keep_recent_tokens {
        // Everything fits the verbatim budget: still summarize every older unit and keep only the
        // newest active unit.
        return Some(units[units.len() - 1].0);
    }
    let mut start = units.len() - 1;
    let mut suffix_tokens = unit_tokens[start];
    while start > 1 {
        let previous = unit_tokens[start - 1];
        if suffix_tokens.saturating_add(previous) <= keep_recent_tokens {
            start -= 1;
            suffix_tokens = suffix_tokens.saturating_add(previous);
        } else {
            break;
        }
    }
    Some(units[start].0)
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Pure offline extractive digest of dropped messages: user prompts, assistant conclusions, and
/// tool calls/outcomes. Deterministic for identical input.
pub fn build_deterministic_summary(dropped: &[Message], max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for message in dropped {
        match message.role {
            Role::System => continue,
            Role::User => {
                let text = collapse_whitespace(message.content_text());
                if text.is_empty() {
                    continue;
                }
                if let Some(rest) = text.strip_prefix(SUMMARY_HEADER) {
                    let rest = rest.trim();
                    if rest.is_empty() {
                        continue;
                    }
                    lines.push(format!("- Earlier summary: {}", truncate_chars(rest, 400)));
                } else {
                    lines.push(format!("- User asked: {}", truncate_chars(&text, 400)));
                }
            }
            Role::Assistant => {
                let text = collapse_whitespace(message.content_text());
                if !text.is_empty() {
                    lines.push(format!(
                        "- Assistant concluded: {}",
                        truncate_chars(&text, 400)
                    ));
                }
                let calls = message.tool_calls();
                if !calls.is_empty() {
                    let rendered: Vec<String> = calls
                        .iter()
                        .map(|call| {
                            let args = collapse_whitespace(&call.function.arguments);
                            format!("{}({})", call.function.name, truncate_chars(&args, 120))
                        })
                        .collect();
                    lines.push(format!("- Tool calls: {}", rendered.join(", ")));
                }
            }
            Role::Tool => {
                let text = collapse_whitespace(message.content_text());
                if text.is_empty() {
                    continue;
                }
                let id = message.tool_call_id.as_deref().unwrap_or("").trim();
                if id.is_empty() {
                    lines.push(format!("- Tool result: {}", truncate_chars(&text, 240)));
                } else {
                    lines.push(format!(
                        "- Tool result ({id}): {}",
                        truncate_chars(&text, 240)
                    ));
                }
            }
        }
    }
    if lines.is_empty() {
        return truncate_chars("No earlier conversation details were retained.", max_chars);
    }
    let mut out = String::new();
    for line in lines {
        let separator = if out.is_empty() { 0 } else { 1 };
        let used = out.chars().count();
        let remaining = max_chars.saturating_sub(used + separator);
        if remaining == 0 {
            break;
        }
        let line_len = line.chars().count();
        if line_len <= remaining {
            if separator == 1 {
                out.push('\n');
            }
            out.push_str(&line);
        } else {
            if separator == 1 {
                out.push('\n');
            }
            out.push_str(&truncate_chars(&line, remaining));
            break;
        }
    }
    out
}

fn render_transcript(dropped: &[Message], max_chars: usize) -> String {
    let mut parts: Vec<String> = Vec::new();
    for message in dropped {
        match message.role {
            Role::System => continue,
            Role::User => {
                let text = truncate_chars(message.content_text().trim(), TRANSCRIPT_MESSAGE_CHARS);
                if !text.is_empty() {
                    parts.push(format!("User:\n{text}"));
                }
            }
            Role::Assistant => {
                let text = truncate_chars(message.content_text().trim(), TRANSCRIPT_MESSAGE_CHARS);
                if !text.is_empty() {
                    parts.push(format!("Assistant:\n{text}"));
                }
                let calls = message.tool_calls();
                if !calls.is_empty() {
                    let rendered: Vec<String> = calls
                        .iter()
                        .map(|call| {
                            format!(
                                "{}({})",
                                call.function.name,
                                truncate_chars(&call.function.arguments, 500)
                            )
                        })
                        .collect();
                    parts.push(format!("Assistant tool calls:\n{}", rendered.join("\n")));
                }
            }
            Role::Tool => {
                let text = truncate_chars(message.content_text().trim(), TRANSCRIPT_MESSAGE_CHARS);
                if !text.is_empty() {
                    let id = message.tool_call_id.as_deref().unwrap_or("").trim();
                    if id.is_empty() {
                        parts.push(format!("Tool result:\n{text}"));
                    } else {
                        parts.push(format!("Tool result ({id}):\n{text}"));
                    }
                }
            }
        }
    }
    let joined = parts.join("\n\n");
    if max_chars == 0 {
        String::new()
    } else if joined.chars().count() <= max_chars {
        joined
    } else {
        clip(&joined, max_chars)
    }
}

fn build_compaction_request(dropped: &[Message], max_transcript_chars: usize) -> ChatRequest {
    let transcript = render_transcript(dropped, max_transcript_chars);
    let prompt = format!(
        "Summarize the earlier conversation turns below into a concise factual context summary. \
         Preserve key facts, decisions, file paths, tool outcomes, and open tasks. Do not add new \
         instructions. Output only the summary.\n\n{transcript}"
    );
    ChatRequest {
        model: String::new(),
        messages: vec![Message::user(prompt)],
        tools: Vec::new(),
    }
}

fn reconstruct_messages(summary: &str, kept: &[Message]) -> Vec<Message> {
    let header = format!("{SUMMARY_HEADER}\n\n{}", summary.trim());
    let mut out = Vec::with_capacity(kept.len() + 1);
    if let Some(first) = kept.first()
        && first.role == Role::User
    {
        let mut merged = first.clone();
        let content = first.content_text();
        merged.content = Some(if content.is_empty() {
            header
        } else {
            format!("{header}\n\n{content}")
        });
        out.push(merged);
        out.extend_from_slice(&kept[1..]);
    } else {
        out.push(Message::user(header));
        out.extend_from_slice(kept);
    }
    out
}

/// Two-stage compaction: try the model-assisted summary first, then fall back to the deterministic
/// offline digest on non-privacy errors or empty output. Privacy denials (`PRIVACY_*`) and
/// cancellation propagate immediately and leave `messages` unchanged.
#[allow(clippy::too_many_arguments)]
pub async fn compact_conversation<P: ChatProvider>(
    provider: &P,
    cancel: &CancellationToken,
    system: Option<&str>,
    tools: &[ToolSchema],
    messages: &mut Vec<Message>,
    keep_recent_tokens: u64,
    max_summary_chars: usize,
) -> Result<Option<CompactionOutcome>, ProviderError> {
    let Some(split) = find_compaction_split(messages, keep_recent_tokens) else {
        return Ok(None);
    };
    let tokens_before = estimate_request_tokens(system, messages, tools);
    let dropped: Vec<Message> = messages[..split].to_vec();
    let kept: Vec<Message> = messages[split..].to_vec();
    let transcript_max_chars = (keep_recent_tokens.saturating_mul(8)).clamp(1_000, 48_000) as usize;
    let request = build_compaction_request(&dropped, transcript_max_chars);
    let mut on_delta = |_delta: StreamDelta| {};
    let reply = provider
        .complete_compaction(&request, cancel, &mut on_delta)
        .await;
    if cancel.is_cancelled() {
        return Err(ProviderError::Cancelled);
    }
    let model_summary = match reply {
        Ok(reply) => reply
            .message
            .content
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty()),
        Err(ProviderError::Cancelled) => return Err(ProviderError::Cancelled),
        Err(ProviderError::Failed(message)) => {
            if message.contains("PRIVACY_") {
                return Err(ProviderError::Failed(message));
            }
            None
        }
    };
    let (summary, used_fallback) = match model_summary {
        Some(text) => (truncate_chars(&text, max_summary_chars.max(1)), false),
        None => (
            build_deterministic_summary(&dropped, max_summary_chars),
            true,
        ),
    };
    let summary = if summary.trim().is_empty() {
        "Earlier conversation was compacted.".to_string()
    } else {
        summary.trim().to_string()
    };
    *messages = reconstruct_messages(&summary, &kept);
    let tokens_after = estimate_request_tokens(system, messages, tools);
    Ok(Some(CompactionOutcome {
        summary,
        tokens_before,
        tokens_after,
        dropped_count: split,
        kept_count: kept.len(),
        used_fallback,
    }))
}

/// Deterministic-only compaction used for reactive overflow recovery. Callers that require a
/// strict token reduction should compare `tokens_before` and `tokens_after`.
pub fn compact_conversation_deterministic(
    system: Option<&str>,
    tools: &[ToolSchema],
    messages: &mut Vec<Message>,
    keep_recent_tokens: u64,
    max_summary_chars: usize,
) -> Option<CompactionOutcome> {
    let split = find_compaction_split(messages, keep_recent_tokens)?;
    let tokens_before = estimate_request_tokens(system, messages, tools);
    let dropped: Vec<Message> = messages[..split].to_vec();
    let kept: Vec<Message> = messages[split..].to_vec();
    let summary = build_deterministic_summary(&dropped, max_summary_chars);
    let summary = if summary.trim().is_empty() {
        "Earlier conversation was compacted.".to_string()
    } else {
        summary.trim().to_string()
    };
    *messages = reconstruct_messages(&summary, &kept);
    let tokens_after = estimate_request_tokens(system, messages, tools);
    Some(CompactionOutcome {
        summary,
        tokens_before,
        tokens_after,
        dropped_count: split,
        kept_count: kept.len(),
        used_fallback: true,
    })
}

/// Deterministically shrink older tool results until the request fits `target_tokens` (or no
/// tool result can be shrunk further). Tool-call pairing is preserved because messages are never
/// removed; only tool result content is clipped.
pub fn clip_oversized_tool_results(
    system: Option<&str>,
    tools: &[ToolSchema],
    messages: &mut [Message],
    target_tokens: u64,
) -> bool {
    let mut changed = false;
    loop {
        let current = estimate_request_tokens(system, messages, tools);
        if current <= target_tokens {
            break;
        }
        let excess_tokens = current - target_tokens;
        let mut shrunk = false;
        for message in messages.iter_mut() {
            if message.role != Role::Tool {
                continue;
            }
            let content = message.content_text().to_string();
            let char_count = content.chars().count();
            if char_count <= MIN_TOOL_RESULT_CHARS {
                continue;
            }
            let excess_chars = excess_tokens.saturating_mul(4).max(64) as usize;
            let trim = excess_chars.max(char_count / 4);
            let new_limit = char_count.saturating_sub(trim).max(MIN_TOOL_RESULT_CHARS);
            if new_limit >= char_count {
                continue;
            }
            let clipped = clip(&content, new_limit);
            if clipped != content {
                message.content = Some(clipped);
                changed = true;
                shrunk = true;
                break;
            }
        }
        if !shrunk {
            break;
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{FunctionCall, ToolCall};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    struct CompactionProvider {
        reply: Mutex<Option<Result<String, ProviderError>>>,
        calls: Mutex<usize>,
    }

    impl CompactionProvider {
        fn new(reply: Result<String, ProviderError>) -> Self {
            Self {
                reply: Mutex::new(Some(reply)),
                calls: Mutex::new(0),
            }
        }
    }

    impl ChatProvider for CompactionProvider {
        fn complete_turn<'a>(
            &'a self,
            _request: &'a ChatRequest,
            _cancel: &'a CancellationToken,
            _on_delta: &'a mut dyn FnMut(StreamDelta),
        ) -> Pin<Box<dyn Future<Output = Result<crate::types::ModelReply, ProviderError>> + 'a>>
        {
            Box::pin(async move { Err(ProviderError::failed("unused")) })
        }

        fn complete_compaction<'a>(
            &'a self,
            _request: &'a ChatRequest,
            _cancel: &'a CancellationToken,
            _on_delta: &'a mut dyn FnMut(StreamDelta),
        ) -> Pin<Box<dyn Future<Output = Result<crate::types::ModelReply, ProviderError>> + 'a>>
        {
            Box::pin(async move {
                *self.calls.lock().unwrap() += 1;
                let next =
                    self.reply.lock().unwrap().take().unwrap_or_else(|| {
                        Err(ProviderError::failed("no compaction reply scripted"))
                    });
                let content = next?;
                Ok(crate::types::ModelReply {
                    message: Message::assistant(Some(content), Vec::new()),
                    finish_reason: Some(crate::types::FinishReason::Stop),
                    usage: None,
                })
            })
        }
    }

    fn block_on<F: Future>(future: F) -> F::Output {
        use std::task::{Context, Poll};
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

    fn tool_call_message(call_id: &str, content: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: Some(content.to_string()),
            tool_calls: Some(vec![ToolCall {
                id: call_id.to_string(),
                kind: "function".to_string(),
                function: FunctionCall {
                    name: "read".to_string(),
                    arguments: format!(r#"{{"path":"{call_id}.txt"}}"#),
                },
                extra_content: None,
            }]),
            tool_call_id: None,
            reasoning_content: None,
            native_reasoning: None,
        }
    }

    #[test]
    fn budget_arithmetic_uses_documented_thresholds() {
        let budget = ContextBudget::new(128_000, None);
        assert_eq!(budget.reserve_output_tokens(), 8_192);
        assert_eq!(budget.input_budget(), 119_808);
        assert_eq!(budget.compact_trigger_tokens(), 95_846);
        assert_eq!(budget.keep_recent_tokens(), 35_942);

        let capped = ContextBudget::new(10_000, Some(16_384));
        assert_eq!(capped.reserve_output_tokens(), 2_500);
        let capped_small = ContextBudget::new(10_000, Some(1_000));
        assert_eq!(capped_small.reserve_output_tokens(), 1_000);
    }

    #[test]
    fn token_estimation_is_deterministic_and_conservative() {
        assert_eq!(estimate_text_tokens(""), 0);
        assert_eq!(estimate_text_tokens("abcd"), 1);
        assert_eq!(estimate_text_tokens("abcde"), 2);
        let message = Message::user("hello");
        assert_eq!(estimate_message_tokens(&message), 6);
        let request = estimate_request_tokens(
            Some("system"),
            &[message],
            &[ToolSchema {
                name: "read".to_string(),
                description: "Read a file".to_string(),
                parameters: serde_json::json!({"type": "object"}),
            }],
        );
        assert!(request > 6);
    }

    #[test]
    fn split_never_breaks_tool_call_result_groups() {
        let messages = vec![
            Message::user("first"),
            tool_call_message("call_1", "calling"),
            Message::tool("call_1", "a".repeat(4_000)),
            Message::user("second"),
            tool_call_message("call_2", "calling"),
            Message::tool("call_2", "b".repeat(4_000)),
        ];
        // A naive token budget would split inside the second tool group.
        let split = find_compaction_split(&messages, 10).unwrap();
        assert_eq!(split, 4, "split must start at the second unit boundary");
        assert_eq!(messages[split].role, Role::Assistant);
        assert!(!messages[split].tool_calls().is_empty());
        // A budget that fits the last group plus the preceding user starts on that user unit.
        let split = find_compaction_split(&messages, 1_200).unwrap();
        assert_eq!(split, 3, "split lands on the standalone user unit");
        assert_eq!(messages[split].role, Role::User);
        let split = find_compaction_split(&messages, u64::MAX).unwrap();
        assert_eq!(split, 4);
        assert_eq!(
            find_compaction_split(&messages[..1], 10),
            None,
            "single unit has nothing older to compact"
        );
    }

    #[test]
    fn deterministic_summary_includes_prompts_tools_and_outcomes() {
        let messages = vec![
            Message::user("fix the parser bug"),
            tool_call_message("call_1", "inspecting"),
            Message::tool("call_1", "parser.rs line 42"),
            Message::assistant(Some("patched parser".to_string()), Vec::new()),
        ];
        let summary = build_deterministic_summary(&messages, 2_000);
        assert!(summary.contains("fix the parser bug"), "{summary}");
        assert!(summary.contains("read("), "{summary}");
        assert!(summary.contains("parser.rs line 42"), "{summary}");
        assert!(summary.contains("patched parser"), "{summary}");
        assert!(build_deterministic_summary(&messages, 120).chars().count() <= 120);
    }

    #[test]
    fn compaction_merges_adjacent_user_messages_and_reports_outcome() {
        block_on(async {
            let provider = CompactionProvider::new(Ok("model summary".to_string()));
            let cancel = CancellationToken::new();
            let mut messages = vec![
                Message::user("old prompt"),
                Message::assistant(Some("old answer".to_string()), Vec::new()),
                Message::user("kept prompt"),
                Message::assistant(Some("kept answer".to_string()), Vec::new()),
            ];
            let outcome =
                compact_conversation(&provider, &cancel, None, &[], &mut messages, 15, 500)
                    .await
                    .unwrap()
                    .unwrap();
            assert_eq!(outcome.summary, "model summary");
            assert!(!outcome.used_fallback);
            assert_eq!(*provider.calls.lock().unwrap(), 1);
            assert_eq!(outcome.kept_count, 2);
            assert_eq!(messages.len(), 2);
            assert_eq!(messages[0].role, Role::User);
            assert!(messages[0].content_text().starts_with(
                "[Context summary from earlier turns]\n\nmodel summary\n\nkept prompt"
            ));
            assert_eq!(messages[1].content_text(), "kept answer");
        });
    }

    #[test]
    fn compaction_falls_back_on_provider_error_but_propagates_privacy_and_cancel() {
        block_on(async {
            let cancel = CancellationToken::new();
            let original = vec![
                Message::user("old prompt"),
                Message::assistant(Some("old answer".to_string()), Vec::new()),
                Message::user("kept"),
            ];
            let mut messages = original.clone();
            let provider = CompactionProvider::new(Err(ProviderError::failed("HTTP 500")));
            let outcome =
                compact_conversation(&provider, &cancel, None, &[], &mut messages, 2, 500)
                    .await
                    .unwrap()
                    .unwrap();
            assert!(outcome.used_fallback);
            assert!(
                outcome.summary.contains("old prompt"),
                "{}",
                outcome.summary
            );

            messages = original.clone();
            let before = messages.clone();
            let provider = CompactionProvider::new(Err(ProviderError::failed(
                "PRIVACY_DISCLOSURE_DENIED: disclosure grant is required",
            )));
            let err = compact_conversation(&provider, &cancel, None, &[], &mut messages, 2, 500)
                .await
                .unwrap_err();
            assert!(err.to_string().contains("PRIVACY_DISCLOSURE_DENIED"));
            assert_eq!(
                messages, before,
                "denied compaction must not mutate history"
            );

            messages = original;
            let provider = CompactionProvider::new(Ok(String::new()));
            let outcome =
                compact_conversation(&provider, &cancel, None, &[], &mut messages, 2, 500)
                    .await
                    .unwrap()
                    .unwrap();
            assert!(outcome.used_fallback, "empty model summary falls back");
        });
    }

    #[test]
    fn overflow_error_detection_matches_common_messages() {
        for message in [
            "HTTP 400: maximum context length exceeded",
            "error code CONTEXT_LENGTH_EXCEEDED",
            "This model's maximum context window is 128000",
            "prompt is too long for the model",
            "Input is too long",
            "too many tokens in request",
            "token count exceeds limit",
            "request exceeds the maximum number of tokens",
            "Request too large",
        ] {
            assert!(is_context_overflow_error(message), "{message}");
        }
        assert!(!is_context_overflow_error("connection reset by peer"));
        assert!(!is_context_overflow_error("invalid API key"));
    }

    #[test]
    fn clipping_oversized_tools_preserves_pairing_and_bounds_request() {
        let system = Some("system");
        let tools = Vec::new();
        let mut messages = vec![
            tool_call_message("call_1", "calling"),
            Message::tool("call_1", "x".repeat(20_000)),
            Message::user("current prompt"),
        ];
        let before = estimate_request_tokens(system, &messages, &tools);
        assert!(before > 1_000);
        let changed = clip_oversized_tool_results(system, &tools, &mut messages, 1_000);
        assert!(changed);
        let after = estimate_request_tokens(system, &messages, &tools);
        assert!(after < before);
        assert_eq!(messages.len(), 3);
        assert_eq!(messages[1].role, Role::Tool);
        assert_eq!(messages[1].tool_call_id.as_deref(), Some("call_1"));
        assert_eq!(messages[2].content_text(), "current prompt");
    }

    #[test]
    fn deterministic_compaction_does_not_drop_newest_unit() {
        let mut messages = vec![
            Message::user("old"),
            Message::assistant(Some("reply".to_string()), Vec::new()),
            Message::user("newest"),
        ];
        let outcome = compact_conversation_deterministic(None, &[], &mut messages, 0, 500).unwrap();
        assert_eq!(outcome.kept_count, 1);
        assert_eq!(outcome.dropped_count, 2);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].role, Role::User);
        assert!(
            messages[0].content_text().contains("old"),
            "{:?}",
            messages[0]
        );
        assert!(
            messages[0].content_text().ends_with("\n\nnewest"),
            "{:?}",
            messages[0]
        );
        assert!(
            messages[0]
                .content_text()
                .starts_with("[Context summary from earlier turns]\n\n")
        );
    }
}
