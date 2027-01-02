# xlr

A lean terminal coding agent written in Rust, distributed as a single native executable.

Forked from [Pi](https://github.com/earendil-works/pi) and [FreeHand](https://github.com/microsoft/FreeHand).

`xlr` speaks all four major streaming provider protocols natively (no provider SDKs):

- OpenAI-compatible `/v1/chat/completions`
- OpenAI `/v1/responses` (stateless, encrypted reasoning replay)
- Anthropic `/v1/messages` (prompt-cache breakpoints, signed thinking replay)
- Google Gemini `:streamGenerateContent?alt=sse` (`thinkingConfig`, `thoughtSignature` round-trip)

## Highlights

- **Seven built-in tools**: `read`, `edit` (atomic multi-edit), `write`, `shell` (supervised process trees and filtered child environment), `search`, `glob`, and `web` (public HTTP(S) fetch, with DNS pinning and redirect checks).
- **File-based context**: global and project `AGENTS.md`, a memory index, and skill discovery without additional tool schemas.
- **Inline terminal UI**: native scrollback, incremental Markdown, live shell output, and terminal cleanup. Print mode supports plain text and newline-delimited JSON.
- **Sessions and context**: resume saved conversations by project, switch models or provider profiles, and compact long histories automatically or with `/compact`.
- **Privacy and extensions**: privacy policies control access, storage, and disclosure. Optional stdio MCP servers start only on explicit activation; project servers require trust.
- **Execution controls**: `/plan` blocks mutating calls even with `--yes`; TTY approvals show the full shell command or the exact edit/write diff and revalidate the target before applying (or `--yes` is required in automation). Replies cut off by `length` or `content_filter` run no tools. These controls are [not a sandbox](docs/threat-model-safeguards.md).

## Build & Install

Build from the workspace root with Rust `1.96.0` or newer (current stable is recommended; this is the minimum enforced by the workspace `rust-version` and locked dependencies):

```sh
cargo build --locked --release
```

The executable is `target/release/xlr` (`target/release/xlr.exe` on Windows). Run it directly or put it on your `PATH`. On Linux/macOS, for example:

```sh
mkdir -p ~/.local/bin
ln -sfn "$(pwd)/target/release/xlr" ~/.local/bin/xlr
```

`xlr --version` and `xlr --help` do not require provider configuration.

## Usage

Copy [`.env.example`](.env.example) to a private config file outside the project you are working on. Set `OPENAI_BASE_URL`, `MODEL`, and `OPENAI_API_KEY` if the endpoint needs one. Set `API_PROTOCOL` for an endpoint other than Chat Completions.

```sh
# Interactive inline REPL (TTY) or line mode (piped stdin)
xlr --config "$HOME/.config/xlr/provider.env"

# One-shot print mode with a model override
xlr --config "$HOME/.config/xlr/provider.env" -p --model "my-provider-model" "summarize this repository"
xlr --config "$HOME/.config/xlr/provider.env" -p --json --plan "propose a refactor plan"
# Continue the latest saved session in this directory
xlr --config "$HOME/.config/xlr/provider.env" -c
```

### Working in a session

| Goal | Interactive commands |
| --- | --- |
| Inspect the current model, context usage, and permissions | `/status`, `/privacy`, `/mcp` |
| Switch for this session without editing config files | `/provider <name>`, `/model <name>` |
| Find or reopen a conversation | `/sessions`, `/resume <id>` |
| Summarize older turns while keeping recent context | `/compact` |
| Toggle read-only planning | `/plan on`, `/plan off` |
| Start fresh or quit | `/clear`, `/exit` |

**`/clear` resets plan mode and remembered approvals.** Run `/plan on` again to stay read-only. Use `/help` for all commands and `xlr --help` for flags.

By default, XLR saves conversations under `~/.xlr/sessions-v2/` when privacy policy permits. Use `--no-session` to disable saving, `--resume <id>` to reopen a specific session, or `--privacy` to enable privacy mode. If a session write fails, XLR keeps the answer and exit code, warns once (`warning` NDJSON event or stderr in plain print), suspends saving for that session handle until `/clear` or a successful resume, and shows `saving suspended` in `/status`. See [privacy policies](docs/architecture.md#privacy-policy-and-enforcement) and [MCP setup](docs/architecture.md#mcp-servers-stdio).

### Configuration

XLR selects a provider in this order:

1. `--config <file>` bypasses the profile store and cannot be combined with `--profile`.
2. `--profile <name>` selects a profile from [`~/.xlr/providers.json`](docs/architecture.md#provider-profile-example); otherwise XLR uses the active profile if set. An installation `.env` can still supply runtime settings such as retries.
3. Without a selected profile, XLR looks for an installation `.env` next to the executable or in its parent directory. It never loads the target project's `.env` automatically.

Set `XLR_HOME` to change the `~/.xlr` directory. Use `--model <name>` or `--context-window <tokens>` to override model defaults for a run. Profile `maxOutputTokens` and per-model `models.<model>.maxOutputTokens` control the wire generation limit; conflicting `extraBody` limit keys fail closed with `OUTPUT_LIMIT_CONFLICT` before any request.

## Workspace layout

```text
crates/
  xlr-core       Domain types, agent turn loop, policy gates, prompt builder, clipping, compaction
  xlr-providers  Streaming HTTP/SSE transport, retries, redaction, 4 native adapters, UnifiedProvider
  xlr-runtime    Path guards, native process supervision, 7 tools, memory/skills, privacy, sessions, lazy stdio MCP
  xlr-cli        `xlr` binary: CLI flags, -p/--json print mode, incremental Markdown, inline TUI
```

## Development

```sh
cargo metadata --locked --format-version 1 > /dev/null
cargo fmt --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace
cargo build --locked --release
```

Install local Git hooks:

```sh
git config core.hooksPath .githooks
```

See the [architecture](docs/architecture.md), [Rust roadmap](docs/roadmap.md), [review workflow](docs/review-workflow.md), and [release notes](CHANGELOG.md).

## License

[MIT](LICENSE)
