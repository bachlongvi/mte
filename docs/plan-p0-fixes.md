# P0 fixes: session integrity, output limits, and tool approval

**Status:** Implemented on `fix/p0-fixes` (pending final merge gate and owner sign-off). Baseline: `478165e`. Follow the [review workflow](review-workflow.md) and [architecture](architecture.md). Keep all five fixes on one branch, `fix/p0-fixes`, for one PR. Each numbered item remains independently testable. Start with 1 → 2, then 3 and 4 → 5. Keep one binary, the existing seven tools, and the existing session format.

## 1. Resume safely after an interrupted JSONL append

**Observed:** With a valid v2 session followed by an unfinished JSON object, the first `-c` succeeds and the next reports no saved session. `xlr-runtime/src/session.rs` ignores the bad tail on load (`parse_session_text`, around line 909), but `append_line` (571) appends directly to it. Listing then skips the damaged file.

**Contract:** Listing, inspecting, and loading never modify files. Before the first permitted v2 append, check the actual file tail under exclusive writer access. Preserve every complete record byte-for-byte. Add a missing newline after a complete valid record. Remove only a demonstrably incomplete, unterminated last record following a valid prefix, including a split UTF-8 character. Never discard a complete record, a bad header, or interior corruption. Revalidate the file against the loaded state under the same lock; refuse stale or ambiguous writes rather than guessing. No repair of v1 originals or writes when persistence is disabled or frozen. If safe append is impossible, report `SESSION_APPEND_UNSAFE` through item 2.

**Tests:** Runtime fixtures for clean EOF, missing newline, torn JSON/UTF-8, malformed interior, changed file, and read-only inspection. CLI `tests/e2e.rs`: create → interrupt final append → continue twice → reopen by ID. Verify all complete turns appear exactly once, every line parses, and legacy/frozen files are unchanged.

## 2. Make session write failures visible and stop unsafe follow-up writes

**Observed:** With `sessions-v2` blocked by a regular file, print mode returns the answer and exits 0 without a warning or saved session. `xlr-cli/src/sessions.rs` (147–220, 232–357) conflates skipped writes and I/O failures, and ignores errors from `append_privacy`.

**Contract:** Return distinct saved, deliberately skipped, and failed outcomes for create, import, metadata, message, and compaction writes. Stop on the first failure, especially before writing content if privacy metadata failed. Do not advance the persisted cursor past confirmed writes or retry a partially written batch blindly. Suspend saving on that handle until a fresh `/clear` or successful `/resume`. Do not rerun tools or provider requests.

In `xlr-cli/src/main.rs` and `tui.rs`, report `SESSION_SAVE_FAILED` (or `SESSION_APPEND_UNSAFE`) with the failed operation and a recovery hint, without prompt contents or secrets. Keep the answer and original turn exit code: a save warning is not a failed execution that automation should retry. Plain print warns on stderr; `-p --json` emits one structured `warning` before the single final `result`; interactive mode warns and `/status` shows saving suspended. No false warnings for `--no-session`, privacy denial, or an unanswered turn. Update `commands.rs` and document the event in the CLI docs.

**Tests:** Block directory creation portably; inject failures on privacy metadata, the second message, and compaction. Assert output channels, event order, one request, no later content after a failed metadata write, no duplication on recovery, and no warnings for intentional skips.

## 3. Honor configured output token limits on the wire

**Observed:** A profile with `maxOutputTokens: 1024` produced `max_tokens: 64000` against a loopback Chat Completions server. All four adapter builders currently default to the shared `MAX_TOKENS` constant. Metadata already reaches context budgeting, not the outgoing limit.

**Contract:** Resolve the output limit once: per-model profile override → profile default → offline catalog → existing 64,000 wire fallback when unknown. Preserve the existing 8,192 fallback for context reservation when metadata is unknown and its quarter-window ceiling; reservation is not a generation cap. `--context-window` changes context budgeting only. Keep the existing validation for positive integers. When a resolved limit exists, provider extras must not silently remove, duplicate, or override it; reject conflicting limit settings before HTTP with `OUTPUT_LIMIT_CONFLICT`. Preserve currently supported extras when no limit is resolved. Document this precedence and any compatibility change.

Pass the resolved limit through both CLI modes, including `/model`, `/provider`, and summary requests. Apply it to Chat Completions and Anthropic `max_tokens`, Responses `max_output_tokens`, and Gemini `generationConfig.maxOutputTokens` without dropping sibling options. Check `xlr-runtime/src/{config,models}.rs`, `xlr-cli/src/{main,tui}.rs`, and `xlr-providers/src/{dispatch,chat_completions,responses,anthropic,gemini}.rs`. Keep wire names out of core.

**Tests:** Inspect actual local HTTP request bodies for all four protocols, not just `/status`. Cover 1,024, override precedence, unknown models, switching providers/models, compaction, and a conflicting extra with zero requests. Preserve unrelated reasoning and streaming settings.

## 4. Run preflight for every batched read-only call

**Trace:** `xlr-core/src/agent.rs` checks the first call around line 695, but adds subsequent parsed calls at 769–781 without the same hook. This is a gap in the executor contract, not evidence of a bypass in every built-in tool.

**Contract:** Apply the same validation and `preflight` exactly once to each eligible call before `ToolStart` or execution, including calls after the first. A denied call gets one ordered `ToolEnd` error with the existing denial text and no start, approval, or execution. Keep valid neighbors runnable, result pairing in request order, the four-read bound, mutation barriers, cancellation, and zero execution on truncated responses. Do not add a second preflight when a batch ends. No change to the I/O scheduler.

**Tests:** In core use a recording executor denying only the middle or final call. Assert hook counts, exact events, result order, and no execution for denied IDs. Include >4 calls, malformed arguments, cancellation, and a following mutation. Verify runtime privacy checks remain in place.

## 5. Show the exact operation before interactive approval

**Trace:** `xlr-cli/src/tui.rs` (`format_approval_prompt`, 1938; `tool_arg_text`, 2185) collapses whitespace and clips at 60 characters; `edit` and `write` show a path only. `xlr-runtime/src/tools/edit.rs` computes the diff after replacement.

**Contract:** Run policy, path, privacy, and plan checks before loading preview content. For TTY approvals show the full shell command, preserving line boundaries and significant whitespace while escaping terminal controls. For `edit` and `write`, show the target, create/overwrite status, and unified diff against the exact proposed bytes. Reuse the edit planner and diff renderer; keep the UI in the CLI. Large previews must be reviewable in full, not silently clipped. If a safe preview cannot be produced, deny with `PREVIEW_UNAVAILABLE` and write nothing.

Bind approval to the reviewed target and contents. Before applying, revalidate the target, original bytes or absence, and permissions; if changed, invalidate approval and require a fresh preview and decision (`TARGET_CHANGED`). No filesystem changes on denial, cancellation, or stale approval. Preserve atomic multi-edit, BOM/CRLF, `/plan`, non-TTY denial, explicit `--yes`, and existing remembered approvals. Keep preview data out of provider messages, logs, and session files. Affected boundaries: `xlr-core/src/agent.rs`, `xlr-runtime/src/{guard,tools/mod,tools/edit,tools/write}.rs`, `xlr-cli/src/tui.rs`.

**Tests:** Real PTY tests in `xlr-cli/tests/tui.rs` for a distinguishing command suffix after character 60, multiline/control characters, new files, overwrite, distant multi-edit hunks, long previews, denial, Ctrl-C, and a file changed while awaiting approval. Check both displayed text and final disk bytes. Restricted paths and `/plan` must yield no preview or writes.

## Delivery and acceptance

- Coordinator signs off before implementation. Keep the documentation and plan together on `fix/p0-fixes`, then use focused commits for each fix and its tests on that same branch. Review the combined head in an isolated worktree. Update relevant docs with each behavior change, subject to owner approval where required.
- Coordinator writes independent L1 contract, L2 framing, L3 recovery, and L4 edge tests plus private holdouts. Capture the failing baseline first. Use disposable homes/projects and loopback fake providers only.
- For the combined PR head: isolated diff review, release-binary terminal/PTY success and denial or failure evidence, three consecutive locked workspace test runs, mutation checks, metadata, fmt, strict Clippy, release build, and required cross-platform CI per the [merge gate](review-workflow.md#merge-gate).
- Out of scope: undo, new tools, parallel I/O redesign, model discovery, and broad refactors.
