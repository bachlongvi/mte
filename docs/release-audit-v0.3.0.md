# v0.3.0 readiness and CHANGELOG audit

**Status:** Audit only — `v0.3.0` is not released. `Cargo.toml` and `Cargo.lock` remain at `0.2.0`; no tag has been created or pushed and no GitHub Release has been published. The draft `## [0.3.0]` notes below are kept in this document and are **not** applied to `CHANGELOG.md` yet. Apply them only after the owner gates at the bottom of this file pass.

Baseline for this audit: `82e0901` (current `main`). Audit range: `git log 8f87201..82e0901` — the ten merged PRs after the `0.2.0` cutover commit `8f87201` (including Wave 1 PR `#148` / `#143` and Wave 2 PR `#147` / `#144`). Wave 3 PR `#146` / `#145` is in flight and its entry should be confirmed when cutting `0.3.0`.

## Diff audit vs current `CHANGELOG.md`

Current `CHANGELOG.md` has only four flat bullets under `## [Unreleased]`:

1. Rust CLI/configuration/runtime-boundary/roadmap docs and archive index.
2. Dependabot Cargo tracking and obsolete setup/model-picker hint replacement.
3. Rust `1.96.0` minimum, strict Clippy fixes, and CI Rust `1.96.0` locked workspace check.
4. Historical Pi/FreeHand/`fx` notes and current Pi-style conventions.

The five feature and fix PRs after `0.2.0` are almost entirely undocumented there. The table and sections below list every user-facing change and whether `CHANGELOG.md` currently covers it.

| PR | Commit | Title | User-facing surface | Current `CHANGELOG.md` status |
| --- | --- | --- | --- | --- |
| `#135` | `4326dfb` | `chore(rust): require Rust 1.96, fix strict Clippy and refresh Rust documentation` | Rust 1.96 minimum, CI check, missing-config/model guidance, refreshed `.env.example`/docs, archived historical plans | **Partial** (Rust 1.96, docs/archive, setup/model-picker guidance covered; missing explicit note that missing `--config` errors name the path) |
| `#136` | `0f662ae` | `chore(deps): bump windows-sys from 0.59.0 to 0.101.0` | Internal dependency update only | **Not required** (covered generically by Dependabot bullet; optional maintenance note) |
| `#137` | `ef7b865` | `feat(cli): wire fail-closed privacy policy into CLI` | Full privacy enforcement in print and interactive modes, `/privacy` commands | **Missing entirely** |
| `#138` | `fb881d4` | `feat(cli): wire session persistence and resume into CLI` | v2 JSONL sessions, `--resume`, `--continue`, `--no-session`, `/sessions`, `/resume`, v1 read-only import | **Missing entirely** |
| `#139` | `8727244` | `feat(cli): wire lazy stdio MCP activation, trust, approval, privacy, and cleanup` | Lazy MCP activation tools, `/mcp` commands, project trust, plan/approval/privacy gates, cleanup | **Missing entirely** |
| `#140` | `3480e06` | `feat(cli): add model/profile navigation and offline model metadata` | `--profile`, `--context-window`, `/provider`, `/model`, `/status` context usage, offline metadata catalog, profile schema additions | **Missing entirely** |
| `#141` | `478165e` | `feat(core,cli): bound long conversations with compaction and overflow recovery` | Automatic/manual compaction, overflow retry, `compaction` events, v2 compaction persistence | **Missing entirely** |
| `#142` | `d631d16` | `fix: implement the five P0 fixes (session integrity, output limits, preflight, approval previews)` | JSONL tail repair and save-failure warnings, output token limit enforcement, preflight all batched reads, full approval previews and target revalidation | **Missing entirely** |
| `#148` | `4092322` | `fix(windows): core test parity and consistent link/reparse-point defense` (`#143`) | Consistent Windows NTFS junction / unverified reparse-point fail-closed defense across `guard`, `privacy`, `mcp`, `skills`, `memory`, `glob`/`search`; Windows shell/Job Object/junction parity tests | **Missing entirely** |
| `#147` | `82e0901` | `Performance: offline benchmark harness and P1 baseline report (#144)` | Offline zero-dependency benchmark harness (`bench_baseline`), committed Linux baseline snapshot, non-blocking scheduled workflow | **Missing entirely** |

### `#135` — Rust 1.96, Clippy, and configuration guidance (`4326dfb`)

- Raises `rust-version` to `1.96` (`rust-version = "1.96"`) and adds the explicit Rust `1.96.0` locked workspace check to `quality` CI.
- Fixes strict Clippy lints across the workspace, refreshes `.env.example`, and replaces obsolete `--setup`/model-picker text in errors with supported guidance:
  - missing `--config` errors name the missing path and recommend `--config <file>` or an active profile;
  - missing-model errors across all four adapters recommend setting `MODEL`, an active profile's `model`, or `--model <name>`.
- Archives historical plan/review documents and trims the old `CHANGELOG.md` v0.1.0 block to a link by immutable revision.
- **Coverage:** partially covered by the existing Unreleased bullets. Add the explicit missing `--config` path guidance to the `0.3.0` notes under Changed.

### `#136` — `windows-sys` dependency bump (`0f662ae`)

- Bumps the internal `windows-sys` dependency from `0.59.0` to `0.101.0` (Windows process/Job Object plumbing only).
- **Coverage:** no standalone user-facing entry required; the existing Dependabot bullet covers dependency automation. Optionally fold into a maintenance note.

### `#137` — Fail-closed privacy CLI (`ef7b865`)

- Adds `--privacy` and loads/validates `privacy.json` v1 before any turn or HTTP request in both modes; invalid policies fail closed with exit code `1` and `error` + `result` NDJSON events.
- Enforces privacy on all seven tools: restricted paths require a `processing` grant and taint the session/freeze persistence; `search`/`glob` hide restricted paths without a grant; `edit`/`write` check `WorkspaceWrite` persistence before writing bytes; `shell` and `web` have dedicated denials even with `--yes`.
- Adds destination-bound provider disclosure gating (`PRIVACY_DISCLOSURE_DENIED`, `PRIVACY_DESTINATION_UNKNOWN`, `PRIVACY_DESTINATION_MISMATCH`) with zero HTTP requests on denial.
- Filters restricted `AGENTS.md`, memory index, and skill files out of the system prompt.
- Adds interactive `/privacy [status|on|off]`, `/privacy grant <processing|persistence|disclosure>`, and `/privacy revoke [...|all]` commands with ephemeral grants (never persisted or auto-granted by `--yes`).
- **Coverage:** missing entirely from `CHANGELOG.md`.

### `#138` — Persistent sessions and resume CLI (`fb881d4`)

- Wires append-only v2 JSONL session persistence under `~/.xlr/sessions-v2/<encoded-cwd>/`, created lazily only after a turn completes with at least one answered message.
- Adds `--resume <id>` (exact or unique prefix), `--continue`/`-c`, and `--no-session` in both print and interactive modes; combining `--resume` and `--continue` exits `2`; missing/ambiguous resumes exit `1` with zero HTTP requests.
- Keeps legacy v1 sessions read-only and imports the active lineage into a fresh v2 file only on the first allowed new turn; never mutates v1 originals.
- Enforces privacy on persistence (`can_persist(Session)` before every create/import/append, frozen persistence writes zero bytes without failing the turn, safe privacy metadata recorded when tainted with a grant, restricted resumed sessions resume tainted/frozen with destination binding).
- Adds interactive `/sessions`, `/resume <id>`, updated `/clear` (detaches the store), and `/status` session id/state (`v2`, `frozen`, `no-session`, `none`, or `v1 read-only`).
- **Coverage:** missing entirely from `CHANGELOG.md`. The `0.2.0` entry only mentions the library module, not this CLI wiring.

### `#139` — Lazy stdio MCP activation and trust (`8727244`)

- Loads global `<xlr-dir>/mcp.json` and project `<cwd>/.xlr/mcp.json` metadata at startup with zero subprocesses.
- Adds the mutating `mcp` activation tool and discovered `mcp__<server>__<tool>` tools; they are blocked by `/plan` and non-interactive denial, require TTY approval or `--yes`, enforce project SHA-256 trust and privacy classification/grants, support cancellation, and are routed through `shutdown_all()` on every exit path so no subprocess survives.
- Adds a bounded `# Available MCP Servers` prompt index for trusted, enabled, privacy-permitted servers (zero bytes when none are eligible).
- Adds interactive `/mcp [status|trust|untrust|activate <server>|stop <server|all>]` commands, `/status` MCP summary, and `/help` documentation.
- **Coverage:** missing entirely from `CHANGELOG.md`.

### `#140` — Provider profiles, model navigation, and offline metadata (`3480e06`)

- Adds `--profile <name>` (read-only profile selection; unknown profile/missing `providers.json` fails closed) and `--context-window <n>`.
- Extends the read-only `providers.json` v1 schema with validated optional `contextWindow`, `maxOutputTokens`, and per-model `models.<model>.{contextWindow,maxOutputTokens}` overrides; invalid metadata fails closed before HTTP.
- Adds deterministic offline model metadata catalog (`xlr-runtime::models`) with explicit precedence (`--context-window` > profile per-model > profile > env `CONTEXT_WINDOW` > builtin catalog > `128_000` default).
- Adds interactive `/provider [list|<name>]` and `/model [list|<name>]` switches without writing `providers.json`, `/status` provider source and context-usage display, and `PRIVACY_REPLAY_BLOCKED` when switching destinations in a tainted session.
- **Coverage:** missing entirely from `CHANGELOG.md`.

### `#141` — Compaction and context-overflow recovery (`478165e`)

- Adds deterministic token estimation and `ContextBudget` budgeting (`80%` pre-turn compaction trigger, `~30%` verbatim retention, safe `Assistant(tool_calls)` + `Tool` result grouping).
- Adds model-assisted compaction with deterministic extractive fallback, defensive clipping of older oversized tool results while preserving tool/result pairing and the current prompt, and at most one automatic retry after a provider context-overflow error.
- Adds interactive `/compact`, `/status` context usage (`context:  ~<used> / <window> tokens (<pct>%, <source>)`), and `compaction` NDJSON events in `-p --json`.
- Persists v2 `compaction` session entries (`summary`, token counts, `chunks: 1`, `firstKeptEntryId`) only when session and summary persistence are permitted; resume reconstructs compacted histories without duplication; compaction requests enforce privacy `SendPurpose::Compact`.
- Adds offline compaction/overflow fixtures and core/CLI regression tests.
- **Coverage:** missing entirely from `CHANGELOG.md`.

### `#142` — Five P0 fixes (`d631d16`)

- **Interrupted v2 JSONL append safety:** before the first permitted v2 append, revalidates the file under an exclusive lock, preserves all complete records byte-for-byte, restores a missing newline, removes only a demonstrably incomplete unterminated tail (including split UTF-8), never mutates files during list/inspect/load, and fails unsafe/stale appends with `SESSION_APPEND_UNSAFE`.
- **Visible session save failures:** distinct saved/skipped/failed outcomes for create/import/metadata/message/compaction writes; first failure stops the batch and suspends saving until `/clear` or a successful `/resume`; `-p --json` emits one `warning` (`SESSION_SAVE_FAILED` or `SESSION_APPEND_UNSAFE`) before the final `result`, plain print warns on stderr, answer/exit code are preserved, interactive mode warns and `/status` shows `saving suspended`.
- **Configured output token limits on the wire:** resolves the output limit once (profile per-model → profile → offline catalog → legacy 64,000 fallback) and applies it to Chat Completions and Anthropic `max_tokens`, Responses `max_output_tokens`, and Gemini `generationConfig.maxOutputTokens`; rejects conflicting extras before HTTP with `OUTPUT_LIMIT_CONFLICT`.
- **Preflight every batched read-only tool call:** each eligible call in a batched read-only response is validated/preflighted exactly once before `ToolStart` or execution; a denied call settles in request order without blocking valid neighbors or mutation barriers.
- **Exact interactive approval previews:** shell approvals show the full command with preserved line boundaries and escaped terminal controls; `edit`/`write` show target, create/overwrite status, and full unified diff without silent clipping; approval is bound to target/bytes and revalidated before applying (`TARGET_CHANGED`, `PREVIEW_UNAVAILABLE`).
- Updates README/architecture/roadmap/AGENTS to describe these behaviors (owner-approved changes already merged in this PR).
- **Coverage:** missing entirely from `CHANGELOG.md`; docs guidance bullets do not describe any of these user-facing fixes.

### Missing user-facing entries required before `v0.3.0`

- [ ] Privacy CLI enforcement, errors, prompt filtering, and `/privacy` commands (`#137`).
- [ ] Session persistence/resume CLI, v1 read-only import, privacy persistence integration, and `/sessions`/`/resume`/`/status` (`#138`).
- [ ] Lazy MCP activation tools, `/mcp` commands, trust/approval/plan/privacy gates, cleanup (`#139`).
- [ ] Profile/model navigation, offline metadata catalog, profile metadata fields, precedence, `--context-window`, `PRIVACY_REPLAY_BLOCKED` (`#140`).
- [ ] Automatic/manual compaction, overflow recovery, `compaction` events, v2 compaction persistence/resume, privacy `SendPurpose::Compact` (`#141`).
- [ ] All five P0 fixes from `#142` (session append repair, save failure warnings, wire output limits, batched read preflight, exact approval previews/revalidation).
- [ ] Explicit missing `--config` path guidance (`#135`, small Changed entry).
- [ ] Wave 1 `#143`, Wave 2 `#144`, and Wave 3 `#145` entries after those PRs are audited and merged (including Apple Silicon CI and dry-run releases packaging from `#145`).
- [ ] Restructure `[Unreleased]` into `Added` / `Changed` / `Fixed` sections when cutting `0.3.0`; do not flatten into one bullet list.

## Draft `## [0.3.0]` changelog notes (not yet applied)

These notes are a draft for the future release PR only. `Cargo.toml`/`Cargo.lock` stay at `0.2.0` in this PR, and `CHANGELOG.md` is not changed here.

```markdown
## [0.3.0] - UNRELEASED (draft; do not apply until owner approval)

### Added

- **Fail-closed privacy enforcement in the CLI**: `--privacy`; policy validation before any turn or HTTP request; restricted-path processing and persistence grants with session taint and persistence freeze; destination-bound provider disclosure checks; restricted prompt filtering; and interactive `/privacy [status|on|off|grant|revoke]` commands with ephemeral grants.
- **Persistent v2 sessions and resume**: lazy append-only JSONL sessions under `~/.xlr/sessions-v2/`; `--resume <id>`; `--continue`/`-c`; `--no-session` in both print and interactive modes; legacy v1 sessions stay read-only and are imported into a fresh v2 file on the first allowed turn; interactive `/sessions`, `/resume <id>`, `/clear` store detachment, and `/status` session state.
- **Explicit lazy stdio MCP activation**: `mcp` and discovered `mcp__<server>__<tool>` tools with zero subprocesses started before activation; SHA-256 project trust; approval, `/plan`, and privacy gates; cancellation; guaranteed `shutdown_all()` cleanup on every exit path; bounded `# Available MCP Servers` prompt index; and `/mcp [status|trust|untrust|activate <server>|stop <server|all>]` commands.
- **Provider profiles, model navigation, and offline model metadata**: `--profile <name>`, `--context-window <n>`, `/provider [list|<name>]`, `/model [list|<name>]`, `/status` context usage, deterministic offline model catalog, validated `providers.json` `contextWindow`/`maxOutputTokens`/`models` fields, and explicit metadata override precedence.
- **Compaction and context-overflow recovery**: deterministic token budgeting; pre-turn compaction at 80% of the input budget; safe tool/result-boundary grouping; interactive `/compact`; model-assisted summary with deterministic extractive fallback; oversized older tool-result clipping; one automatic retry after provider context-overflow errors; additive `compaction` NDJSON events; v2 compaction persistence/resume; privacy-gated `SendPurpose::Compact`; and offline regression fixtures.
- **Apple Silicon CI and dry-run release packaging**: required `aarch64-apple-darwin` cross-compile check plus advisory native macOS 15 Apple Silicon (`macos-15`) test job in PR CI; manual `workflow_dispatch` dry-run packaging workflow strictly building and smoke-testing all four native targets (Linux x86_64, Windows x86_64, macOS Intel, macOS ARM64) with `SHA256SUMS.txt` and optional build provenance attestations.

### Changed

- **Rust 1.96 minimum**: workspace `rust-version = "1.96"`, Rust 1.96.0 locked workspace check in CI, and strict Clippy fixes.
- **Wire output token limits**: resolved profile/catalog `maxOutputTokens` is honored across Chat Completions, Responses, Anthropic, and Gemini; conflicting `extraBody`/`EXTRA_BODY` limit keys fail closed before HTTP with `OUTPUT_LIMIT_CONFLICT`.
- **Exact interactive approval**: full shell command and unified `edit`/`write` diff previews without silent clipping; approval is bound to the reviewed target state/bytes and revalidated before applying (`TARGET_CHANGED`, `PREVIEW_UNAVAILABLE`).
- **Session write integrity and visibility**: interrupted v2 JSONL tails are safely repaired before appending (complete records preserved; list/inspect/load stay read-only); save failures emit `warning` events/stderr reports (`SESSION_SAVE_FAILED`, `SESSION_APPEND_UNSAFE`), preserve the turn answer and exit code, and suspend saving until `/clear` or a successful resume.
- **Batched read-only preflight**: every eligible tool call in a batched read-only response is preflighted exactly once before start/execution, with denied calls settled in order without blocking valid neighbors.
- **CLI configuration guidance**: missing `--config` errors name the missing path and recommend `--config <file>` or an active profile; missing-model errors recommend `MODEL`, a profile model, or `--model`; refreshed `.env.example`.
- **Documentation and maintenance**: updated Rust CLI documentation and archive index, new planning/audit docs, Dependabot Cargo tracking, and an internal `windows-sys` dependency bump.

### Fixed

- Session persistence no longer loses or corrupts complete records after an interrupted final JSONL append, and unsafe appends fail closed with `SESSION_APPEND_UNSAFE`.
- Configured `maxOutputTokens` limits are enforced on the wire instead of falling back to 64,000, while unknown models keep the legacy fallback.
- All batched read-only tool calls now receive the same preflight/safety checks as the first call.
- Interactive mutating approvals can no longer be satisfied by a stale preview or truncated command/diff display.
```

## Per-target testability matrix

| Target | Runner / build path | Archive | Automated coverage in this PR | Gaps / required verification |
| --- | --- | --- | --- | --- |
| Linux x86_64 (`x86_64-unknown-linux-gnu`) | `ubuntu-latest`, native | `.tar.gz` | `ci.yml` test job (workspace tests, release build, smoke); local end-to-end packaging + clean-install smoke in this worktree; release dry-run `package` job (tar.gz + Python smoke + checksum) | Release dry-run must be dispatched on `main` and its logs/artifacts checked by coordinator/owner |
| Windows x86_64 (`x86_64-pc-windows-msvc`) | `windows-latest`, native | `.zip` | `ci.yml` test job (workspace tests, release build, `xlr.exe` smoke); release dry-run `package` job (PowerShell `Compress-Archive`, Python smoke, `Get-FileHash`) | Native Windows packaging/smoke not runnable in this Linux environment; must pass the dispatched release dry run; binaries are unsigned (SmartScreen warning) |
| macOS Intel (`x86_64-apple-darwin`) | `macos-15-intel`, native | `.tar.gz` | `ci.yml` test job (workspace tests, release build, smoke); release dry-run `package` job (tar.gz + Python smoke + checksum) | Native macOS packaging/smoke not runnable in this Linux environment; must pass the dispatched release dry run; binaries are unsigned/not notarized (Gatekeeper warning) |
| macOS Apple Silicon (`aarch64-apple-darwin`) | `macos-15` (native) + `macos-15-intel` (`aarch64-apple-darwin` cross-check) | `.tar.gz` | Required `cargo check --target aarch64-apple-darwin` in `ci.yml` (`ci-gate`); advisory native `test-macos-arm64` job in `ci.yml`; required native `package` job (tar.gz + Python smoke + checksum) in `release.yml` | Standard `macos-15` runner pool experienced GitHub capacity cancellations during PR CI; native `macos-15` execution remains a hard gate on `release.yml` dry run before release approval; binaries are unsigned/not notarized (Gatekeeper warning) |

All shipped archives in `release.yml` are built and smoke-tested natively on each target runner without cross-compilation (cross-compilation is used only for the fast `cargo check` gate in `ci.yml`). Local verification in this worktree is Linux-only; Windows and both macOS targets rely on CI and the post-merge release dry run.

## Unsigned-binary user disclosure text

Use this wording in the release notes, release workflow summary, and any download page once `v0.3.0` is approved:

> **Unsigned binaries:** The `xlr` archives are unsigned. They are not signed or notarized with an Apple Developer ID and are not signed with a Windows Authenticode certificate. macOS Gatekeeper and Windows SmartScreen may warn or block the first run. Verify each archive's SHA-256 against `SHA256SUMS.txt` (`sha256sum -c SHA256SUMS.txt` on Linux, `shasum -a 256 -c SHA256SUMS.txt` on macOS) and, when build provenance attestations are enabled, run `gh attestation verify <archive> --repo bachlongvi/xlr` before executing it.

## Owner release-approval gate checklist

No version bump, changelog cut, git tag, or GitHub Release happens in this PR. The release sequence is gated on all of the following:

- [x] **Merge Wave 1 PR `#148` (`#143`)** to `main` (`4092322`) with required checks green.
- [x] **Merge Wave 2 PR `#147` (`#144`)** to `main` (`82e0901`) with required checks green.
- [ ] **Merge Wave 3 PR `#146` (`#145`)** (this PR: Apple Silicon CI cross-check + advisory native job, dry-run release workflow, readiness audit) to `main` with required `ci-gate` green.
- [ ] **Run the `release.yml` dry-run workflow on `main`** (`workflow_dispatch`, `version_label: v0.3.0-dry-run`, `attest: true` on the public repository): all four `package` jobs and the `assemble` job are green; each target's clean-install smoke check passed; `SHA256SUMS.txt` contains four verified entries; `xlr-dry-run-bundle` contains all four archives plus checksums; the summary states **Dry-run only (no tag, no release published) — binaries are unsigned**; and build provenance attestations verify when enabled.
- [ ] **Refresh this audit** against `git log 8f87201..main` including `#143`, `#144`, and `#145`; add their user-facing entries to the draft notes and confirm every missing entry above is resolved.
- [ ] **Owner approves the `Cargo.toml` + `Cargo.lock` version bump** from `0.2.0` to `0.3.0` in a dedicated release commit/PR. Do not bump before this approval.
- [ ] **Owner approves applying the `## [0.3.0]` changelog cut** to `CHANGELOG.md` (dated, with the unsigned-binary disclosure linked from release notes).
- [ ] **Owner approves tag `v0.3.0` creation/push and release publication** in a separate owner-approved step. This dry-run PR never creates or pushes tags and never publishes a GitHub Release.
