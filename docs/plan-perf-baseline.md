# Performance baseline: offline benchmark harness and P1 report

**Status:** Implemented on `t3/wave-2-p1-perf-payload-baseline-harness` (pending merge gate and owner sign-off). Baseline: `d631d16`. Tracks Issue #144 and the Roadmap P1 **Measure performance** item; supersedes the trimmed benchmark scope of legacy epic #92 without adding the deferred industrial/Python/C++ pilots. Keep one native binary, the existing seven built-in tools, and zero new crates. Do not modify `Cargo.toml`, `Cargo.lock`, `docs/architecture.md`, `docs/roadmap.md`, or `AGENTS.md`.

## 1. Goal

Provide a reproducible, offline benchmark harness that measures the real release binary and its built-in tools on a synthetic representative repository, separates **measured** wire bytes and timings/RSS from **estimated** tokens, records the parallel-read overlap and cancellation contract, and stores one structured baseline report under `docs/evidence/` with redacted environment metadata. A scheduled/on-demand workflow uploads per-run reports as CI artifacts without blocking pull-request CI and without committing numbers to git.

## 2. Scope

In scope:

- Zero-dependency offline harness at `crates/xlr-cli/examples/bench_baseline.rs` with shared, testable fixture/measurement/report logic in `crates/xlr-cli/examples/bench_support/mod.rs` (included by the example and by `tests/bench_contract.rs`, never linked into `xlr`).
- Synthetic fixture generation (~200 nested Rust/Markdown/TOML files with known needles and sizes) inside a disposable temporary directory.
- Local loopback fake HTTP/SSE provider and disposable temporary workspace plus `XLR_HOME`; never a live paid API call.
- Real measurements against `target/release/xlr` (`xlr.exe` on Windows): release binary bytes, cold/warm startup latency, peak RSS, `read`/`search`/`glob` latency, exact captured request wire bytes by category, parallel read overlap and cancellation verification.
- Deterministic token estimates from `xlr-core::compact`, explicitly labeled `estimated_tokens`.
- One committed baseline snapshot: `docs/evidence/bench-baseline.json` and `docs/evidence/bench-baseline.md`.
- Non-blocking `.github/workflows/bench.yml` using only `workflow_dispatch` and weekly `schedule`, pinned Actions by full commit SHA, least-privilege `permissions: { contents: read }`.

Out of scope (deferred from #92): industrial/PLC/embedded/robotics positioning (#108), Python URDF MCP pilot (#95), C++ PID indexer benchmark (#93), new tools, undo, and parallel I/O redesign.

## 3. Exact metrics contract

The JSON report uses top-level measured fields and a separate `estimated_tokens` object. The Markdown report renders a **Measured** section first and an **Estimated tokens (deterministic heuristic, not measured)** section second, with an explicit note that timings/RSS are comparable only across equivalent hardware/OS environments.

### 3.1 Measured fields

- `release_binary_bytes`: exact file size in bytes of the measured release binary (`target/release/xlr` / `xlr.exe`).
- `wire_payload_bytes.total`: exact UTF-8 byte length of the HTTP request JSON body captured by the loopback fake provider for a one-shot multi-tool turn's request containing tool results.
- `wire_payload_bytes.system_prompt`: UTF-8 bytes of the system message content string(s) in that request.
- `wire_payload_bytes.tool_schemas`: UTF-8 bytes of the compact JSON `tools` array sent in that request.
- `wire_payload_bytes.history`: UTF-8 bytes of the compact JSON of all non-system, non-tool messages in that request (user messages and assistant tool-call messages).
- `wire_payload_bytes.tool_results`: UTF-8 bytes of all `role: "tool"` message content strings in that request.
- `startup_cold_ms`: duration of the first `xlr --version` process invocation in the harness run (single cold sample; OS page cache cannot be dropped without privileges).
- `startup_warm_median_ms` and `startup_warm_p95_ms`: median and p95 (nearest-rank) over the warm `xlr --version` samples; sample count recorded in `startup_warm_samples`.
- `startup.version` and `startup.one_shot_turn`: detailed probe blocks, each with sample count, cold ms, warm median ms, and warm p95 ms. The one-shot probe runs `xlr --config <temp> -p --json --no-session <prompt>` against the loopback fake provider and issues a multi-tool turn (`read`, `search`, `glob`) before the final answer.
- `peak_rss_kib`: peak child RSS in KiB for the one-shot turn (`null` with an explicit `peak_rss_method` note on platforms where child peak RSS is unavailable without extra dependencies). On Unix the harness waits with `wait4`/`rusage.ru_maxrss` (Linux KiB; macOS bytes divided by 1024). On Windows it records `null`.
- `peak_rss_method`: text naming the measurement method or unavailability. No paths or PII.
- `tool_latency_ms.read`, `tool_latency_ms.search`, `tool_latency_ms.glob`: median direct runtime tool call latency in milliseconds on the synthetic fixture (`xlr-runtime` tool functions), measured after a warm-up over a fixed sample count.
- `parallel_reads`: pass/fail and timings for the overlap and cancellation checks (see §3.4).
- `fixture`: file count, per-extension counts, total bytes, deterministic manifest digest, needle metadata, and read target name/size; never absolute paths.
- `fake_provider_turn`: request count and total turn duration for the captured multi-tool turn.
- `environment`: exactly `os`, `arch`, `cpu_cores`, `rust_version`, `target_triple`, `build_profile`, `git_sha`.
- `run_commands`: canonical reproducible commands (`cargo build --locked --release` and the `cargo run --locked --release --example bench_baseline ...` invocation).

### 3.2 Estimated fields

`estimated_tokens.{system_prompt,tool_schemas,history,tool_results,total}` are computed deterministically from the same captured request JSON by parsing it into `xlr_core::Message`/`ToolSchema` and applying `xlr_core::compact` (`estimate_text_tokens`, `estimate_message_tokens`, `estimate_request_tokens`, `PER_MESSAGE_OVERHEAD_TOKENS`). `total` equals the sum of the four categories and equals `estimate_request_tokens(system, non_system_messages, tools)`. These values must never be labeled measured.

## 4. Offline fixture and fake provider design

- `build_fixture(root)` deterministically writes exactly 200 nested files: 120 Rust (`crates/.../src/.../*.rs`), 50 Markdown (`docs/.../*.md`), and 30 TOML (`crates/.../Cargo.toml` and `configs/.../*.toml`), plus an empty `.git` directory so the system prompt sees a Git repository. Content is generated from a fixed formula of relative path and index with no timestamps or OS-specific separators. A fixed needle appears in a known set of files; the fixture summary records the needle, its file count, the read target relative path/size, and an FNV-1a 64-bit manifest digest over relative paths and bytes.
- The fake provider binds `127.0.0.1:0` using `std::net::TcpListener`, accepts sequential connections, parses the HTTP request (`Content-Length` body), stores the raw body bytes plus parsed JSON, and responds with SSE:
  - request without any `role: "tool"` message: stream `read` (fixture read target), `search` (fixture needle), and `glob` (`**/*.rs`) tool calls with `finish_reason: "tool_calls"` then `[DONE]`;
  - request containing tool results: stream a final text answer, `finish_reason: "stop"`, usage, then `[DONE]`.
- The harness runs `xlr` with a temp `--config` env file (`OPENAI_BASE_URL=http://127.0.0.1:<port>/v1`, non-secret `OPENAI_API_KEY=bench-offline-key`, `MODEL=bench-model`, `MAX_RETRIES=0`, `SHOW_REASONING=0`), temp `HOME`/`USERPROFILE`, temp `XLR_HOME`, `NO_COLOR=1`, and proxy variables removed. It passes `--no-session`. No host environment file or live endpoint is touched.

## 5. Parallel read overlap and cancellation contract

Verify through `xlr_core::Agent` with a scripted in-process provider returning four independent `read` tool calls and an instrumented `ToolExecutor`:

- **Overlap:** each `read` future increments an active counter, records the maximum in-flight count, awaits a short timer, then decrements. With the four-read batch limit, `max_concurrent` must equal 4 (serialization would leave it at 1) and all four results settle in submission order without errors. The report records `batch_size`, `max_concurrent`, `batch_elapsed_ms`, and `overlap_passed`.
- **Cancellation:** four `read` futures stall on a long timer; after a short delay the shared `CancellationToken` is cancelled. The agent must return promptly without waiting for the stalled work, settle all four calls as `aborted`, and preserve tool-call/result pairing. The report records `cancel_latency_ms`, `cancellation_passed`, and `aborted_results`.

Pass flags are based on deterministic scheduler observations (`max_concurrent == 4`, all results ok, aborted outcome and four `aborted` results); elapsed timings are recorded and need not meet a tight wall-clock threshold on loaded CI.

## 6. Baseline storage, redaction, and CI

- Commit one snapshot generated from the built release binary on the implementation branch: `docs/evidence/bench-baseline.json` and `docs/evidence/bench-baseline.md`. The report includes `git_sha` (the commit from which the binary was built, or an explicit unknown note if Git is unavailable), `target_triple`, `rust_version`, `build_profile`, redacted `environment`, canonical `run_commands`, measured vs estimated tables, and the comparability note.
- Redaction rule: reports contain no usernames, hostnames, absolute home paths, temporary paths, or secrets. `environment` has exactly the seven fields in §3.1; no environment variable values other than the derived redacted metadata are serialized. Tests verify no `HOME`/`USER`/`USERNAME`/`HOSTNAME`/`COMPUTERNAME` value, no absolute home path, and no `sk-` secret appears in JSON or Markdown.
- `.github/workflows/bench.yml` triggers only on `workflow_dispatch` and weekly `schedule` (never `pull_request`/`push`), has `permissions: { contents: read }`, pins `actions/checkout` to the SHA used by `ci.yml` and `actions/upload-artifact` to a full 40-char commit SHA, builds the release binary, runs `bench_baseline`, appends the Markdown report to `$GITHUB_STEP_SUMMARY`, and uploads JSON+Markdown as CI artifacts. Scheduled runs never commit numbers to git.

## 7. Affected files

- `docs/plan-perf-baseline.md` (this plan)
- `crates/xlr-cli/examples/bench_baseline.rs` (CLI entry point)
- `crates/xlr-cli/examples/bench_support/mod.rs` (fixture, fake provider, measurements, report structs/rendering, parallel verification)
- `crates/xlr-cli/tests/bench_contract.rs` (L1–L4 contract tests)
- `.github/workflows/bench.yml`
- `docs/evidence/bench-baseline.json`, `docs/evidence/bench-baseline.md` (one committed snapshot)

## 8. Tests

- **L1 fixture reproducibility:** build the synthetic fixture twice in separate temporary directories; assert exactly 200 nested Rust/Markdown/TOML files with expected per-type counts, identical total bytes and manifest digest, known needle metadata, and no temp paths in the summary.
- **L2 measured/estimated report shape:** from a representative captured request JSON compute exact measured UTF-8 wire byte categories and deterministic `xlr_core::compact` estimated token breakdown; assert `total == sum(categories)` for estimates, measured total equals raw body length, JSON and Markdown contain all required measured/estimated field names, and the two sections are explicitly separated/labeled (estimated never presented as measured). Include an end-to-end harness run against the test `xlr` binary to confirm every measured field populates and reports rewrite correctly.
- **L3 overlap and cancellation:** run the shared verification contract and assert `max_concurrent == 4`, all read results ok in order, cancellation returns promptly with `aborted` outcome and four settled `aborted` results under a bounded timeout.
- **L4 redaction:** assert the environment object has exactly the allowed seven keys; serialized JSON and rendered Markdown contain no current username, hostname, home directory, temporary workspace path, or `sk-` secret; verify rendered report notes and redaction invariants.

## 9. Delivery and verification

- Commit this plan first, then implementation/tests/workflow, then the generated baseline snapshot.
- Before pushing run: `cargo metadata --locked --format-version 1 > /dev/null`, `cargo fmt --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo build --locked --release`.
- Keep the harness clean on Unix and Windows (`#[cfg(unix)]` / `#[cfg(windows)]` guarded, no unused imports or warnings); zero new crates; no changes to `Cargo.toml`/`Cargo.lock`.
- Open a PR against `main` with `Closes #144`; do not merge and do not watch CI.
