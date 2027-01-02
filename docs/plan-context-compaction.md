# Long-Conversation Bounding, Compaction & Overflow Recovery

Coordinator sign-off: approved

## Goal

Enforce the resolved `context_window` budget on long conversations in `xlr-core` and `xlr-cli`
via deterministic token estimation, safe-boundary pre-turn compaction, reactive context-overflow
recovery, manual `/compact`, v2 session compaction persistence (`CompactionData`), privacy
`SendPurpose::Compact` enforcement, and offline regression fixtures.

## Core Compaction & Budgeting Module (`crates/xlr-core/src/compact.rs`)

`crates/xlr-core/src/compact.rs` (re-exported from `xlr-core`) exports:

- `SUMMARY_HEADER` (`"[Context summary from earlier turns]"`, matching
  `xlr-runtime::session::SUMMARY_HEADER`).
- Deterministic, zero-dependency token estimation (`estimate_text_tokens`,
  `estimate_message_tokens`, `estimate_request_tokens(system, messages, tools)`): conservative
  byte/char heuristic (`ceil(len / 4)` + fixed per-message overhead) so results are 100%
  deterministic across OSes.
- `ContextBudget`:
  - `context_window: u64` (wired from `ResolvedModelMetadata.context_window`, default `128_000`;
    `AgentConfig.context_window: Option<u64>` defaults to `None` for existing unit tests, while
    CLI sets `Some(metadata.context_window)` and updates it whenever `/model` or `/provider`
    changes).
  - `max_output_tokens: Option<u64>` (optional reserve cap).
  - `reserve_output_tokens()`: `min(max_output_tokens.unwrap_or(8_192), context_window / 4)`.
  - `input_budget()`: `context_window.saturating_sub(reserve_output_tokens())`.
  - `compact_trigger_tokens()`: `input_budget() * 80 / 100` (80% threshold).
  - `keep_recent_tokens()`: `input_budget() * 30 / 100` (keep newest ~30% verbatim).

### Atomic Tool-Call Boundary Grouping (`find_compaction_split`)

- Group messages into indivisible units: standalone `User`, standalone `Assistant` (no tool
  calls), or `Assistant(tool_calls)` + all immediately following `Tool` results.
- NEVER split inside an `Assistant(tool_calls)` + `Tool` results group.
- Never drop the newest active unit; return `None` if there is nothing older to compact.

### Two-Stage Compaction

- Default trait method `ChatProvider::complete_compaction` delegates to `complete_turn` by
  default; `xlr-cli`'s `PrivacyProvider` overrides it to enforce
  `privacy.check_before_send(dest, SendPurpose::Compact)` BEFORE any HTTP request.
- Model-assisted compaction calls `provider.complete_compaction` with `tools: vec![]` and a
  concise summarization prompt over the dropped prefix.
- Privacy rule: if `complete_compaction` returns a privacy denial (`PRIVACY_*`) or cancellation,
  propagate that error immediately with 0 HTTP requests (never silently bypass privacy).
- Deterministic fallback: if `complete_compaction` returns a non-privacy/non-cancel provider
  error or empty text, fall back to `build_deterministic_summary(dropped, max_chars)` (pure
  offline extractive digest of dropped user prompts, assistant conclusions, and tool
  calls/outcomes).
- Reconstruct compacted messages as
  `[Message::user("[Context summary from earlier turns]\n\n<summary>"), ...kept]`; if
  `kept.first()` is `Role::User`, merge with `\n\n` so strict chat templates (Anthropic/Gemini)
  never receive two consecutive `user` messages, matching `session.rs::sanitize_messages`.
- `CompactionOutcome { summary, tokens_before, tokens_after, dropped_count, kept_count,
  used_fallback }`.

### Overflow Error Detection (`is_context_overflow_error(message: &str) -> bool`)

Match common provider overflow errors (case-insensitive): `maximum context length`,
`context_length_exceeded`, `context window`, `prompt is too long`, `input is too long`,
`too many tokens`, `token count exceeds`, `exceeds the maximum number of tokens`,
`request too large`.

## `Agent` Integration (`crates/xlr-core/src/agent.rs`)

- Additive `AgentEvent::Compaction { tokens_before, tokens_after, summary, fallback }`,
  serialized as `{"type":"compaction","tokens_before":...,"tokens_after":...,"summary":...,
  "fallback":...}` in `-p --json`.
- `Agent::with_context_budget(Option<ContextBudget>)` / `set_context_budget(Option<ContextBudget>)`
  and `Agent::compact_now(&mut self, provider, cancel, emit)` (used by `/compact`).
- Pre-turn automatic compaction: before each `complete_turn` call inside `Agent::run`, if
  `context_budget` is set and `estimate_request_tokens(...) > budget.compact_trigger_tokens()`,
  compact older turns, emit `AgentEvent::Compaction`, and proceed. If a single oversized message
  still keeps the request above `input_budget()`, deterministically clip older oversized tool
  results (preserving tool-call pairing and never dropping the current user prompt).
- Reactive overflow recovery: if `complete_turn` returns `ProviderError::Failed(msg)` where
  `is_context_overflow_error(&msg)` is true and `overflow_retries < 1` (at most 1 automatic
  recovery per turn to prevent infinite loops):
  - Attempt more aggressive compaction (e.g. half `keep_recent_tokens`, keeping at least the
    latest turn unit) and emit `AgentEvent::Compaction`.
  - If tokens were reduced, retry `complete_turn` once; otherwise surface the error cleanly
    without retrying forever.

## CLI, Session Persistence & Interactive `/compact` (`crates/xlr-cli`)

- Wire `ContextBudget` from `ResolvedModelMetadata` into `Agent` in both `run_print` and
  `tui::run_interactive`, and update `agent.set_context_budget(...)` whenever `/provider` or
  `/model` changes.
- Persist compaction events to v2 `SessionStore` via
  `store.append_compaction(CompactionData { summary, first_kept_entry_id, tokens_before,
  tokens_after, chunks: Some(1) })` ONLY when `!no_session &&
  privacy.can_persist(PersistKind::Session) && privacy.can_persist(PersistKind::Summary)`.
- Critical `persisted_len` invariant: when compaction replaces `agent.messages()`, keep
  `persisted_len` and `SessionStore` cleanly synchronized so:
  - New post-compaction messages append after the `Compaction` entry without duplicating kept
    messages and without dropping the user prompt.
  - Resuming the compacted v2 session via `--resume` / `--continue` / `/resume` reconstructs
    the summary + kept/new messages via `session.rs::build_session_context` cleanly.
- Interactive REPL commands (`commands.rs` & `tui.rs`):
  - `/compact`: calls `agent.compact_now(...)`; prints `nothing to compact` if too short, or
    `compacted context: <before> → <after> tokens` (with `(local fallback)` if fallback used);
    persists `CompactionData` if allowed; enforces `PrivacyProvider` `SendPurpose::Compact`
    (fails closed with `PRIVACY_DISCLOSURE_DENIED` and 0 HTTP requests if tainted without
    disclosure grant).
  - `/status`: displays estimated context usage alongside window (e.g.
    `context:  ~<used> / <window> tokens (<pct>%, <source>)`).
  - `/help`: documents `/compact`.
- `-p --json` emits `compaction` NDJSON events when compaction triggers; plain `-p` does not
  pollute stdout prose (prints nothing or brief stderr notice only on error, keeping stdout clean
  for piping).

## Offline Regression Fixtures & L1–L4 Tests

- Commit real offline JSON fixtures under `crates/xlr-core/tests/fixtures/` (e.g.
  `long_tool_conversation.json`, `tool_boundary_compaction.json`,
  `overflow_recovery_session.json`) and test them in
  `crates/xlr-core/tests/compaction_fixtures.rs` (zero network calls).
- Add L1–L4 tests across `xlr-core` and `xlr-cli` (`tests/e2e.rs`, `tests/tui.rs`,
  `commands.rs`):
  - L1: Fixture-driven pre-turn auto-compaction triggers when `--context-window` is small, emits
    `compaction` event in `-p --json`, preserves tool-call/tool-result pairing (no orphaned
    `tool` messages), and keeps final answer clean.
  - L2: Interactive `/compact`, `/status` showing `~<used> / <window>`, persisting
    `CompactionData` to v2 JSONL, and `--continue` / `--resume` loading the compacted context
    without duplicating messages.
  - L3: Reactive overflow recovery — fake server returns HTTP 400 `"maximum context length
    exceeded"` on request 1 -> agent compacts automatically and succeeds on request 2; also test
    non-compactable single prompt fails cleanly after at most 1 retry (no infinite loop);
    model-summary HTTP 500 falls back to deterministic local summary.
  - L4 (Privacy + Compaction): tainted session without disclosure grant running `/compact` fails
    closed with `PRIVACY_DISCLOSURE_DENIED` and 0 HTTP requests; tainted session with frozen
    persistence writes 0 compaction bytes to disk; after `/privacy grant disclosure`, `/compact`
    succeeds cleanly.
- Update `docs/architecture.md` and tick the final follow-up item in `docs/roadmap.md`.
- Never hardcode `sk-...` literals in tests. Keep `#[cfg(unix)]`/`#[cfg(windows)]` clean for
  3-OS CI.
