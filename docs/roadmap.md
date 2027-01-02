# Rust roadmap

This roadmap tracks the shipped Rust binary separately from library code. A feature is complete here only when its normal entry point works and is testable. Follow the [feature and review workflow](review-workflow.md) for new work.

## Shipped in v0.2.0

- [x] Root Cargo workspace (`xlr-core`, `xlr-providers`, `xlr-runtime`, `xlr-cli`) with a single `xlr` executable.
- [x] `--config` and read-only provider profiles; native streaming Chat Completions, Responses, Anthropic, and Gemini adapters; bounded retries and credential redaction.
- [x] Seven built-in tools, guarded file access, supervised subprocesses, `/plan`, approvals, and zero tool execution on cut-off replies.
- [x] Interactive inline TUI and piped line mode; plain and NDJSON print mode; incremental Markdown and live shell output in the TUI.
- [x] Global/project instructions, read-only memory indexes, and file-based skill discovery in the prompt.
- [x] Locked Cargo checks, release builds and binary smoke tests on Linux, macOS, and Windows.

## Available on `main` after v0.2.0

- [x] Enforce privacy policies before tool access, provider requests, and session writes in both CLI modes.
- [x] Save append-only v2 sessions and resume by ID or latest session. Keep legacy v1 files read-only.
- [x] Activate stdio MCP servers on demand with project trust, approval, cancellation, and cleanup.
- [x] Switch profiles and models with `/provider` and `/model`. Resolve context windows from offline metadata and explicit overrides.
- [x] Compact history automatically or with `/compact`, preserve tool/result pairs, and retry once after context overflow.

## Proposed priorities

Keep one native binary and seven built-in tools. Prioritize changes that make everyday edits safer or reduce waiting and token use.

- [x] **P0 — Review before approval.** Show the full shell command and preview `edit` and `write` diffs before applying changes. Ask again if the target changes after preview.
- [ ] **P1 — Safe undo.** Revert the agent's latest file edits without overwriting subsequent user changes. Respect privacy rules for any stored content.
- [ ] **P1 — Detect stalled turns.** Stop repeated calls that return the same error without progress. Cover legitimate retries in tests.
- [ ] **P1 — Measure performance.** Track release size, startup time, peak memory, and read/search latency on a representative repository. Verify that independent reads can overlap without delaying cancellation.
- [ ] **P2 — Improve terminal navigation.** Explore slash-command completion, `@file` references, and offline configuration diagnostics.
- [ ] **P2 — Simplify maintenance.** Separate terminal rendering from session control and split MCP and privacy code by responsibility as those modules change.

See the [Rust architecture](architecture.md) for current behavior. Each proposed item needs a scoped plan before implementation.
