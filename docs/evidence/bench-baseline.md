# XLR Performance Baseline

Generated offline by `bench_baseline` from the built release binary against a local loopback fake HTTP/SSE provider. No live paid API calls were made.

- Commit (tested): `51668324f3c25429c79fe7360c88dd088c0aab54`
- Target triple: `x86_64-unknown-linux-gnu`
- Rust: `rustc 1.100.1 (20ddd0171 2026-11-25) (Arch Linux rust 1:1.100.1-1)`
- Build profile: `release`

## Environment (redacted)

| Field | Value |
| --- | --- |
| os | `linux` |
| arch | `x86_64` |
| cpu_cores | `16` |
| rust_version | `rustc 1.100.1 (20ddd0171 2026-11-25) (Arch Linux rust 1:1.100.1-1)` |
| target_triple | `x86_64-unknown-linux-gnu` |
| build_profile | `release` |
| git_sha | `51668324f3c25429c79fe7360c88dd088c0aab54` |

Only these seven environment fields are recorded; usernames, hostnames, absolute home paths, temporary paths, and secrets are never included.

## Reproducible run commands

```sh
cargo build --locked --release
cargo run --locked --release --example bench_baseline -- --binary target/release/xlr --json-out docs/evidence/bench-baseline.json --md-out docs/evidence/bench-baseline.md
```

## Fixture

Synthetic offline repository: 200 files (120 Rust, 50 Markdown, 30 TOML), 743343 total bytes, manifest digest `35cf51c1ba337ea7`. Needle `XLR_BENCH_NEEDLE_7F3A` appears in 22 files; read target `crates/pkg_00/src/mod_00/part_060.rs` (5888 bytes); glob `**/*.rs` matches 120 files.

## Measured

### Release binary and peak RSS

| Metric | Measured |
| --- | --- |
| `release_binary_bytes` | 7890344 bytes |
| `peak_rss_kib` | 9128 KiB |
| `peak_rss_method` | wait4(2)/getrusage rusage.ru_maxrss for the cold one-shot `xlr -p --json` turn (Linux KiB; macOS bytes normalized to KiB) |

### Wire payload bytes

Exact UTF-8 byte counts from the HTTP request JSON body captured by the loopback fake provider (one-shot multi-tool turn, request containing tool results):

| Category | UTF-8 bytes (measured) |
| --- | --- |
| `wire_payload_bytes.total` | 19004 |
| `wire_payload_bytes.system_prompt` | 1891 |
| `wire_payload_bytes.tool_schemas` | 4025 |
| `wire_payload_bytes.history` | 478 |
| `wire_payload_bytes.tool_results` | 12007 |

### Startup latency

| Probe | Warm samples | Cold ms | Warm median ms | Warm p95 ms |
| --- | --- | --- | --- | --- |
| `xlr --version` | 7 | 1.76 | 1.172 | 1.741 |
| one-shot `xlr -p --json` multi-tool turn | 7 | 17.618 | 16.912 | 19.049 |

Top-level measurements: `startup_cold_ms=1.76`, `startup_warm_median_ms=1.172`, `startup_warm_p95_ms=1.741`, `startup_warm_samples=7` (the `xlr --version` probe).

### Tool latency (direct runtime calls)

Median of 5 samples per tool after one warm-up call on the synthetic fixture.

| Tool | Median ms (measured) |
| --- | --- |
| `tool_latency_ms.read` | 0.018 |
| `tool_latency_ms.search` | 2.013 |
| `tool_latency_ms.glob` | 1.268 |

### Parallel read overlap and cancellation

| Check | Result |
| --- | --- |
| batch size | 4 |
| max concurrent reads | 4 |
| batch elapsed ms | 31.142 |
| overlap passed | true |
| results ok | true |
| cancelled | true |
| aborted results | 4 |
| cancel latency ms | 0.041 |
| cancellation passed | true |

### Fake-provider multi-tool turn

Captured requests: 2; warm median turn latency: 16.912 ms.

## Estimated tokens (deterministic heuristic, not measured)

These values are **estimated**, not measured, and are computed deterministically by `xlr_core::compact deterministic heuristic (ceil(UTF-8 bytes / 4) plus per-message overhead)` from the same captured request JSON. Do not compare them as measured tokenizer counts.

| Category | estimated_tokens (estimated) |
| --- | --- |
| `estimated_tokens.system_prompt` | 477 |
| `estimated_tokens.tool_schemas` | 911 |
| `estimated_tokens.history` | 71 |
| `estimated_tokens.tool_results` | 3023 |
| `estimated_tokens.total` | 4482 |

## Notes

- Timing and RSS values are only comparable across equivalent hardware and OS environments; the cold sample is the first invocation in this harness run and OS page-cache state is not controlled.
- wire_payload_bytes are exact UTF-8 byte counts from the HTTP request JSON body captured by the local loopback fake provider; total is the full request body length and includes the JSON envelope.
- estimated_tokens are deterministic estimates from xlr_core::compact (ceil(UTF-8 bytes / 4) plus per-message overhead), not measured tokenizer counts.
- No live provider APIs were called; environment metadata records only OS, architecture, CPU core count, Rust version, target triple, build profile, and git SHA. No usernames, hostnames, home paths, temporary paths, or secrets are recorded.
