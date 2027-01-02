//! XLR core domain types, clipping, prompt builder and turn loop.
//!
//! This crate has zero HTTP, filesystem, terminal or process dependencies.

pub mod agent;
pub mod clip;
pub mod compact;
pub mod prompt;
pub mod types;

pub use agent::{
    Agent, AgentConfig, AgentEvent, ApprovalGrant, ApprovalPreview, ApproveFn, ChatProvider,
    PreparedApproval, PreviewApprover, RunOutcome, ToolExecutor, ToolOutcome, parse_tool_arguments,
    validate_pairing,
};
pub use clip::{MAX_RESULT, clip, clip_with_tail_status};
pub use compact::{
    CompactionOutcome, ContextBudget, DEFAULT_CONTEXT_WINDOW, DEFAULT_OUTPUT_RESERVE_TOKENS,
    MAX_SUMMARY_CHARS, PER_MESSAGE_OVERHEAD_TOKENS, SUMMARY_HEADER, build_deterministic_summary,
    clip_oversized_tool_results, compact_conversation, compact_conversation_deterministic,
    estimate_message_tokens, estimate_request_tokens, estimate_text_tokens, find_compaction_split,
    is_context_overflow_error,
};
pub use prompt::{FIXED_SYSTEM_PROMPT, SystemPromptContext, build_system_prompt};
pub use types::{
    ChatRequest, FinishReason, FunctionCall, Message, ModelReply, Protocol, ProviderError, Role,
    StreamDelta, ToolCall, ToolResult, ToolSchema, Usage,
};
