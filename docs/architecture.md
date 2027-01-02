# XLR architecture

XLR 0.2 is a terminal coding agent built as a Cargo workspace and shipped as one native `xlr` executable. See the [README](../README.md) for setup and the [roadmap](roadmap.md) for current status and planned follow-ups.

## Workspace and turn flow

| Crate | Responsibility |
| --- | --- |
| [`xlr-core`](../crates/xlr-core) | Provider-neutral messages and events, the `Agent` turn loop, policy checks, prompt assembly, deterministic context budgeting and safe-boundary compaction, clipping, and overflow detection. No terminal rendering or filesystem access. |
| [`xlr-providers`](../crates/xlr-providers) | HTTP/SSE adapters, protocol dispatch, credential redaction, and retry policy. |
| [`xlr-runtime`](../crates/xlr-runtime) | Config and prompt-context loading, path guards, subprocess supervision, built-in tool execution, the fail-closed privacy policy engine enforced by the tools, persistent sessions, and the lazy stdio MCP client with project trust. |
| [`xlr-cli`](../crates/xlr-cli) | The `xlr` binary: flags, config-to-runtime wiring, privacy startup and disclosure gate, session persistence and resume, lazy MCP activation and trust commands, `-p` plain/NDJSON output, and the interactive terminal UI. |

1. [`main.rs`](../crates/xlr-cli/src/main.rs) parses flags. Help/version exit before config loading. Print mode runs one agent invocation (which can make several model requests); the REPL keeps conversation state in memory across prompts. Both modes load and validate the privacy policy before any turn or input loop.
2. The runtime loads config and builds context from cwd, OS, UTC date, Git presence, global/project `AGENTS.md`, and optional memory/skill indexes. [`prompt.rs`](../crates/xlr-core/src/prompt.rs) puts the fixed instructions first, then environment, instructions, and indexes. Restricted `AGENTS.md`, memory index, and skill files matched by `restrictedPaths` are omitted from the prompt. Memory and skills are Markdown files, not extra model tools: project/global memory lives under `<xlr-dir>/memory/`, and skills in `<xlr-dir>/skills/` and `<cwd>/.xlr/skills/`.
3. [`agent.rs`](../crates/xlr-core/src/agent.rs) calls `UnifiedProvider`, emits `AgentEvent`s, and settles each tool call with exactly one ordered result, including rejected, invalid, and cancelled calls. Every eligible tool call in a batched read-only run is preflighted exactly once before any `ToolStart` or execution; a denied call settles in request order without blocking valid neighbors or mutation barriers. A reply cut off by `length` or `content_filter` runs **no** tools. A length-truncated tool call can get a recovery turn; a content-filtered reply stops. The default model-turn limit is 50 (`--max-turns` in print mode). When a resolved `ContextBudget` is configured, deterministic token estimates from [`compact.rs`](../crates/xlr-core/src/compact.rs) trigger pre-turn compaction at 80% of the input budget, grouping `Assistant(tool_calls)` with all following `Tool` results as indivisible units and keeping the newest ~30% verbatim. Model-assisted summarization uses `ChatProvider::complete_compaction` with empty tool schemas and falls back to a deterministic extractive summary on non-privacy provider errors or empty output; privacy denials (`PRIVACY_*`) and cancellation propagate immediately without mutating history. Oversized older tool results are clipped deterministically while preserving pairing and the current user prompt. A provider context-overflow error triggers at most one automatic deterministic compaction retry per turn; if tokens cannot be reduced the original error is surfaced. Compaction emits an additive `compaction` event (NDJSON in `-p --json`).
4. [`tui.rs`](../crates/xlr-cli/src/tui.rs) renders events inline without an alternate screen. [`md.rs`](../crates/xlr-cli/src/md.rs) emits stable prose before a newline and filters untrusted terminal controls before adding styling. Piped interactive input uses line mode; `-p --json` emits one JSON event per line and a final `result` event. Interactive TTY approvals run after policy/path/privacy and `/plan` checks and before execution: shell approvals show the full command with line boundaries and significant whitespace preserved and terminal controls escaped; `edit`/`write` approvals show the target, create/overwrite status, and a full (never silently clipped) unified diff against the exact proposed bytes. Approval is bound to the reviewed target state and bytes; revalidation before applying invalidates stale approval and requires a fresh preview and decision (`TARGET_CHANGED`), and an unavailable safe preview denies with `PREVIEW_UNAVAILABLE` without writing. Preview data never enters provider messages, logs, or session files. A session save failure emits one `warning` event (`code` `SESSION_SAVE_FAILED` or `SESSION_APPEND_UNSAFE`, `operation`, `message`, `hint`) before the final `result` in `-p --json`; plain print warns on stderr. Save warnings keep the turn's answer and exit code, never include prompt contents or secrets, and are suppressed for `--no-session`, privacy denials, and unanswered turns. Interactive mode warns and `/status` shows `saving suspended` until `/clear` or a successful resume.
5. [`sessions.rs`](../crates/xlr-cli/src/sessions.rs) persists completed turns as v2 JSONL under `<xlr-dir>/sessions-v2/<encoded-cwd>/`. Files are created lazily on the first turn with answered messages, `--resume <id>` and `--continue`/`-c` hydrate prior history (legacy v1 sessions are read-only and imported into a fresh v2 file on the first new turn), and `--no-session` disables all session writes in both print and interactive modes. Session persistence checks `can_persist(Session)` before any create/import/append, freezes persistence with zero writes when denied, records safe privacy metadata when tainted with a persistence grant, and marks restricted resumed sessions tainted/frozen with destination binding. Each create/import/metadata/message/compaction write has distinct saved, intentionally skipped, and failed outcomes; the first failure stops the batch, keeps confirmed progress, and suspends saving on that handle until `/clear` or a successful `/resume`. Before appending, the runtime locks the v2 file, revalidates it against the loaded state, preserves every complete record, restores a missing newline after a complete record, and removes only a demonstrably incomplete unterminated tail (including split UTF-8); unsafe or stale appends fail with `SESSION_APPEND_UNSAFE`. Listing, inspecting, and loading are always read-only, and legacy/frozen files are never repaired. Compactions are persisted as v2 `compaction` entries (summary, token counts, `chunks: 1`, and `firstKeptEntryId`) only when session and summary persistence are both allowed; the kept prefix stays referenced by existing entries and only post-compaction messages append after the entry, so `/resume` and `--continue` reconstruct the summary plus kept/new messages once via `build_session_context` without duplication.
6. Both print and interactive modes load MCP server definitions lazily at startup (`McpManager::load`, zero subprocesses). Trusted, enabled, privacy-permitted servers are summarized in the system prompt; servers start only when the `mcp` tool or `/mcp activate <server>` explicitly activates them, and both modes call `shutdown_all()` before returning so no MCP subprocess survives exit.

## Configuration and provider boundaries

[`config.rs`](../crates/xlr-runtime/src/config.rs) resolves config in this order:

1. An explicitly selected `--config <file>` bypasses the profile store. Combining `--config` with `--profile` exits `2`.
2. Otherwise, `--profile <name>` selects a named profile from `<xlr-dir>/providers.json` (schema version 1). Unknown profiles or a missing `providers.json` fail closed with exit `1` and zero HTTP requests. Without `--profile`, read the `active` profile. The profile supplies endpoint, protocol, key, model, optional `contextWindow`, `maxOutputTokens`, and `models` overrides, plus request extras. If there is an installation `.env`, it supplies runtime settings such as retries, `SHOW_REASONING`, and `CONTEXT_WINDOW`, not the profile's endpoint or extras.
3. Without an active profile, use the installation `.env` beside the executable or in its parent directory. Automatic discovery rejects files inside the target workspace, including symlink targets. The target project's `.env` is never loaded implicitly.

`<xlr-dir>` defaults to `~/.xlr` (`USERPROFILE` is supported on Windows); `XLR_HOME` can redirect it. Config and `providers.json` are strictly read-only. Use `--model` to override `MODEL` or the profile's `model` for one invocation.

[`models.rs`](../crates/xlr-runtime/src/models.rs) resolves deterministic offline model metadata (`DEFAULT_CONTEXT_WINDOW = 128_000`). Context-window precedence, highest to lowest: `--context-window <n>` (`cli-flag`), active profile per-model `models.<model>.contextWindow` (`profile-model`), profile-level `contextWindow` (`profile`), env config `CONTEXT_WINDOW` from `--config` or installation `.env` (`env`), the offline builtin catalog (`builtin-catalog`), then the `128_000` default (`default`). In `--config` mode the profile steps are absent. The generation output limit resolves once with precedence: profile per-model `models.<model>.maxOutputTokens`, profile-wide `maxOutputTokens`, the offline catalog, then the legacy 64,000 wire fallback when unknown. `--context-window` changes context budgeting only. When metadata is unknown, context reservation keeps its separate 8,192 fallback capped at a quarter of the context window; reservation is not a wire generation cap. Invalid metadata fields in `providers.json` (non-positive numbers, wrong types, or multi-line model IDs) fail closed before any HTTP request. Interactive `/provider [list|<name>]` and `/model [list|<name>]` switch the live provider profile or model without writing `providers.json`; `/status` shows the real provider source, context metadata, and deterministic request-context estimate (`context:  ~<used> / <window> tokens (<pct>%, <source>)`). Switching destinations in a tainted session is refused with `PRIVACY_REPLAY_BLOCKED` until `/clear`. The resolved `ContextBudget` (`context_window`, optional `max_output_tokens`, output reserve `min(maxOutputTokens or 8192, window/4)`, input budget, 80% trigger, 30% verbatim retention) is wired into the agent loop in both print and interactive modes and refreshed on every `/model` or `/provider` switch. Interactive `/compact` compacts earlier turns on demand (`nothing to compact` when there is no older unit), persists a compaction entry when permitted, and prints `compacted context: <before> → <after> tokens` (with `(local fallback)` when the deterministic summary was used); `/help` documents it. There is no setup wizard or network model discovery.

[`UnifiedProvider`](../crates/xlr-providers/src/dispatch.rs) selects `chat-completions`, `responses`, `anthropic`, or `gemini` from the configured protocol (default `chat-completions`), never from the model name. Each adapter owns its request shape and keeps native reasoning replay protocol-scoped. Validated extras are merged at the top level: `null` removes a default key, but adapter-owned fields cannot be overridden. When a resolved output limit exists (from profile metadata or catalog), extras that set, duplicate, or remove that limit (`max_tokens`, `max_completion_tokens`, `max_output_tokens`, Gemini `generationConfig.maxOutputTokens`/null, or snake_case `generation_config`) fail closed before HTTP with `OUTPUT_LIMIT_CONFLICT`; sibling Gemini `generationConfig` options are preserved alongside the limit. When no limit is resolved, the legacy 64,000 fallback and existing extra overrides remain compatible. The limit is carried through both CLI modes, `/model` and `/provider` switches, and compaction summary requests. The CLI does not set the library's `reasoning_effort` or `prompt_cache_key` options. `SHOW_REASONING` controls `reasoning` events in `-p --json` only; the interactive UI and plain print mode omit them.

Before streaming starts, the adapters retry non-timeout send failures and HTTP `408`, `429`, `502`, `503`, `504`, and `529`. Connection timeouts, `500`, and mid-stream failures are not retried. The default is three retries (maximum 16), a 500 ms base delay and a 30 s cap; `Retry-After` is bounded by that cap. The idle timeout defaults to 120 s, and the header timeout defaults to the idle setting. Known provider credentials are redacted before diagnostics are clipped.

### Provider profile example

For a local OpenAI-compatible server, save this as `<xlr-dir>/providers.json` and replace the model name with the server's model ID. Use a private file and provide an `apiKey` if the endpoint requires authentication. `reasoningFormat` is required by the v1 schema but does not select the protocol.

```json
{
  "version": 1,
  "active": "local",
  "providers": [
    {
      "name": "local",
      "baseUrl": "http://127.0.0.1:20128/v1",
      "apiKey": "",
      "model": "local-model",
      "protocol": "chat-completions",
      "reasoningFormat": "openai"
    }
  ]
}
```

## Tools and safety boundaries

[`ToolRuntime`](../crates/xlr-runtime/src/tools/mod.rs) exposes seven built-in tools plus on-demand MCP tools:

| Tools | Behavior |
| --- | --- |
| `read`, `search`, `glob` | Read-only; consecutive calls in this group can run in parallel (up to four at a time). `read` pages text and can access approved memory and skill roots; `search` and `glob` honor ignore rules by default. |
| `edit`, `write` | Guarded writes inside the working directory; multi-edit applies all replacements or none. |
| `shell` | Approved commands run with bash (sh fallback) on POSIX or PowerShell on Windows. Timeout/cancellation uses process groups on POSIX and Job Objects on Windows. |
| `web` | Fetch public HTTP(S) URLs as text, with bounded bodies, DNS pinning and per-hop redirect checks. No search provider. This read-only tool still makes outbound network requests. |
| `mcp` | Mutating activation tool exposed only when configured or untrusted MCP servers exist. Lazily starts one trusted stdio server and returns its discovered `mcp__<server>__<tool>` tools. |
| `mcp__<server>__<tool>` | Mutating discovered tools exposed after a server is activated; calls run through `tools/call` with approval, `/plan`, privacy, and cancellation checks. |

Plan mode blocks `edit`, `write`, `shell`, `mcp`, and `mcp__*` before approval, even with `--yes`. Mutating calls require a TTY approval or explicit `--yes`; non-TTY input otherwise denies them with zero side effects (including zero MCP process spawns). The interactive `a` option remembers approval for that tool until `/clear` or exit. **`/clear` also resets plan mode to off**; use `/plan on` again after clearing. Canonical path checks, filtered subprocess environments, and process cleanup are not OS sandboxing. See [security and trust boundaries](threat-model-safeguards.md) for what these controls do and do not enforce.

## Privacy policy and enforcement

[`privacy.rs`](../crates/xlr-runtime/src/privacy.rs) loads global (`<xlr-dir>/privacy.json`) and project (`<cwd>/.xlr/privacy.json`) v1 policies before any turn. Missing files yield a permissive default; any invalid policy (corrupt JSON, unsupported version, symlink, unreadable file, unknown/invalid field, or malformed `restrictedPaths` glob) fails closed with exit code `1` before any HTTP request, including an `error` + `result` (`exitCode: 1`) pair in `-p --json`. `--privacy` forces privacy mode on.

Tools share one in-memory `PrivacySessionState`:

- `read`, `search`, `glob`, `edit`, and `write` classify canonical paths (including symlinks resolving into restricted paths). Restricted paths require a `processing` grant and then taint the session and freeze persistence. `search` and `glob` skip restricted files without a grant so names and contents never leak.
- `edit` and `write` check `can_persist(WorkspaceWrite)` before writing any bytes; a tainted/frozen session denies writes unless safe persistence was granted.
- `shell` checks `can_use_shell()` before approval and execution (`PRIVACY_BASH_BLOCKED`, even with `--yes`); `web` checks `can_use_web()` before DNS/HTTP (`PRIVACY_WEB_BLOCKED`).
- The CLI wraps the provider in a destination-bound disclosure gate that calls `check_before_send` before any turn (`SendPurpose::Turn`) or model-assisted compaction summary (`SendPurpose::Compact`), so tainted sessions deny outbound requests (`PRIVACY_DISCLOSURE_DENIED`, `PRIVACY_DESTINATION_UNKNOWN`, `PRIVACY_DESTINATION_MISMATCH`) without issuing HTTP. Compaction privacy denials propagate immediately and are never bypassed by the deterministic fallback.
- Interactive `/privacy [status|on|off]`, `/privacy grant <processing|persistence|disclosure>`, and `/privacy revoke [...|all]` manage ephemeral IAM-style grants; disclosure binds to the computed destination fingerprint. Grants are never persisted or auto-granted by `--yes`. `/clear` calls `reset_for_clean_session()` (clears taint, grants, aliases, freeze; keeps policy `privacyMode`) and detaches the active session store so the next turn starts a fresh v2 session.

## Sessions and resume

Session files are append-only JSONL. New sessions are written strictly under `<xlr-dir>/sessions-v2/<encoded-cwd>/` (private directories/files); legacy v1 sessions under `<xlr-dir>/sessions/<encoded-cwd>/` are read without ever being mutated. `--resume <id>` matches an exact id or unique prefix, `--continue`/`-c` resumes the newest session for the directory, and combining the two exits `2`. Missing or ambiguous resumes exit `1` and issue zero HTTP requests.

Persistence is lazy: no file is created until a turn completes with at least one answered message (after dropping unanswered trailing user prompts). Resuming a legacy v1 session keeps it read-only in memory and, on the first allowed new turn, imports the active lineage into a fresh v2 file without copying inherited destination/disclosure metadata. Interactive `/sessions` lists saved sessions (v2 or `[v1 read-only]`), `/resume <id>` switches sessions, `/clear` detaches the store, and `/status` shows the active session id/state. Resuming a restricted session immediately calls `mark_resumed_restricted` (taint, frozen persistence, destination binding, no restored grants); `can_persist(Session)` gates every create/import/append and a frozen session writes zero bytes without failing the turn.

## MCP servers (stdio)

[`mcp.rs`](../crates/xlr-runtime/src/mcp.rs) is a lazy, stdio-only MCP client. It reads global `<xlr-dir>/mcp.json` and project `<cwd>/.xlr/mcp.json` definitions; project servers stay disabled and fail closed unless `<xlr-dir>/trusted.json` matches the project's SHA-256 trust hash. HTTP/SSE entries are rejected with diagnostics. Loading config spawns zero processes.

Trusted, enabled servers permitted by the privacy policy (`can_expose_mcp_server(name, dest)`) are added to the system prompt as a bounded `# Available MCP Servers` index; when none are eligible the prompt gains 0 bytes. The `mcp` tool activates one server on demand and returns its discovered tools, and those `mcp__<server>__<tool>` tools are exposed in subsequent schemas. Activation and calls enforce trust, privacy classification (`PRIVACY_CLASSIFICATION_UNKNOWN` / `PRIVACY_PROCESSING_DENIED`, freezing persistence for restricted servers), approval, `/plan` blocking, and cancellation. Interactive `/mcp [status|trust|untrust|activate <server>|stop <server|all>]` lists servers and warnings, manages project trust, and stops active servers; `/status` includes an MCP summary and `/help` documents `/mcp`. Both print and interactive modes explicitly call `shutdown_all()` on every exit path so no MCP subprocess remains after `xlr` exits.

## Compatibility

The v1 profile, path, session, and trust formats retain their compatibility; no v1 runtime is required, and nothing automatically migrates `~/.mte`.

## Verification

Use the [Cargo checks](../README.md#development) and the [review workflow](review-workflow.md). Provider and CLI integration tests use local fake HTTP/SSE servers, temporary project/home directories, and PTY/process fixtures. Test the built binary through a terminal as well as running the automated suite. Earlier designs and reports are indexed in the [archive](archive/README.md).
