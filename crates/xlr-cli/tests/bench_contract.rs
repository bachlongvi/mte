//! L1–L4 contract tests for the offline performance benchmark harness (Issue #144).

#[path = "../examples/bench_support/mod.rs"]
mod bench_support;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use bench_support::{
    BenchOptions, BenchReport, ESTIMATED_TOKENS_METHOD, EnvironmentInfo, EstimatedTokens,
    FakeProviderTurn, FixtureSummary, ParallelReadsReport, StartupMetrics, StartupProbe,
    ToolLatencyMs, WirePayloadBytes, build_fixture, collect_environment_info,
    estimate_tokens_from_request, run_benchmark, verify_parallel_reads,
    wire_payload_bytes_from_request, write_report_files,
};
use serde_json::{Value, json};

fn sample_fixture() -> FixtureSummary {
    FixtureSummary {
        file_count: 200,
        rust_files: 120,
        markdown_files: 50,
        toml_files: 30,
        total_bytes: 456_789,
        manifest_digest: "0123456789abcdef".to_string(),
        needle: "XLR_BENCH_NEEDLE_7F3A".to_string(),
        needle_files: 16,
        read_target: "crates/pkg_00/src/mod_00/part_060.rs".to_string(),
        read_target_bytes: 4096,
        glob_pattern: "**/*.rs".to_string(),
        glob_expected_matches: 120,
    }
}

fn sample_environment() -> EnvironmentInfo {
    EnvironmentInfo {
        os: "linux".to_string(),
        arch: "x86_64".to_string(),
        cpu_cores: 8,
        rust_version: "rustc 1.96.0 (000000000 2026-01-01)".to_string(),
        target_triple: "x86_64-unknown-linux-gnu".to_string(),
        build_profile: "release".to_string(),
        git_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
    }
}

fn sample_report(wire: WirePayloadBytes, estimated: EstimatedTokens) -> BenchReport {
    let probe = StartupProbe {
        warm_sample_count: 3,
        cold_ms: 12.5,
        warm_median_ms: 3.25,
        warm_p95_ms: 4.5,
        warm_samples_ms: vec![3.0, 3.25, 4.5],
    };
    BenchReport {
        schema_version: bench_support::SCHEMA_VERSION,
        environment: sample_environment(),
        fixture: sample_fixture(),
        release_binary_bytes: 4_500_000,
        wire_payload_bytes: wire,
        startup_cold_ms: probe.cold_ms,
        startup_warm_median_ms: probe.warm_median_ms,
        startup_warm_p95_ms: probe.warm_p95_ms,
        startup_warm_samples: probe.warm_sample_count,
        startup: StartupMetrics {
            version: probe.clone(),
            one_shot_turn: probe,
        },
        peak_rss_kib: Some(12_345),
        peak_rss_method: "wait4(2)/getrusage rusage.ru_maxrss".to_string(),
        tool_latency_ms: ToolLatencyMs {
            read: 0.4,
            search: 3.2,
            glob: 1.1,
        },
        tool_latency_samples: 5,
        parallel_reads: ParallelReadsReport {
            batch_size: 4,
            max_concurrent: 4,
            batch_elapsed_ms: 31.5,
            overlap_passed: true,
            results_ok: true,
            cancelled: true,
            aborted_results: 4,
            cancel_latency_ms: 2.5,
            cancellation_passed: true,
        },
        fake_provider_turn: FakeProviderTurn {
            requests: 2,
            total_ms: 25.0,
        },
        estimated_tokens: estimated,
        estimated_tokens_method: ESTIMATED_TOKENS_METHOD.to_string(),
        run_commands: vec![
            "cargo build --locked --release".to_string(),
            "cargo run --locked --release --example bench_baseline -- --binary target/release/xlr --json-out docs/evidence/bench-baseline.json --md-out docs/evidence/bench-baseline.md".to_string(),
        ],
        notes: vec![
            "Timing and RSS values are only comparable across equivalent hardware and OS environments.".to_string(),
        ],
    }
}

fn sample_request() -> Value {
    let system_text = "You are xlr. Follow the runtime rules.\n";
    let tool_results = [
        ("bench_read", "fixture read result body\n"),
        (
            "bench_search",
            "crates/pkg_00/src/mod_00/part_000.rs:4:XLR_BENCH_NEEDLE_7F3A",
        ),
        ("bench_glob", "crates/pkg_00/src/mod_00/part_000.rs"),
    ];
    let mut messages = vec![
        json!({"role": "system", "content": system_text}),
        json!({"role": "user", "content": "Inspect the benchmark fixture."}),
        json!({
            "role": "assistant",
            "content": null,
            "tool_calls": [
                {
                    "id": "bench_read",
                    "type": "function",
                    "function": {"name": "read", "arguments": "{\"path\":\"crates/pkg_00/src/mod_00/part_060.rs\"}"}
                },
                {
                    "id": "bench_search",
                    "type": "function",
                    "function": {"name": "search", "arguments": "{\"pattern\":\"XLR_BENCH_NEEDLE_7F3A\"}"}
                },
                {
                    "id": "bench_glob",
                    "type": "function",
                    "function": {"name": "glob", "arguments": "{\"pattern\":\"**/*.rs\"}"}
                }
            ]
        }),
    ];
    for (id, body) in tool_results {
        messages.push(json!({
            "role": "tool",
            "tool_call_id": id,
            "content": body
        }));
    }
    json!({
        "model": "bench-model",
        "messages": messages,
        "tools": [
            {
                "type": "function",
                "function": {
                    "name": "read",
                    "description": "Read a file",
                    "parameters": {
                        "type": "object",
                        "properties": {"path": {"type": "string"}},
                        "required": ["path"]
                    }
                }
            },
            {
                "type": "function",
                "function": {
                    "name": "search",
                    "description": "Search file contents",
                    "parameters": {
                        "type": "object",
                        "properties": {"pattern": {"type": "string"}},
                        "required": ["pattern"]
                    }
                }
            }
        ],
        "stream": true,
        "stream_options": {"include_usage": true},
        "max_tokens": 64000
    })
}

fn walk_files(directory: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("fixture directory readable") {
        let entry = entry.expect("fixture entry readable");
        let path = entry.path();
        if entry.file_type().expect("fixture entry type").is_dir() {
            if entry.file_name() == ".git" {
                continue;
            }
            walk_files(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn l1_fixture_builds_reproducibly_with_known_content() {
    let dir_one = tempfile::tempdir().unwrap();
    let dir_two = tempfile::tempdir().unwrap();
    let root_one = dir_one.path().join("repo");
    let root_two = dir_two.path().join("nested/deeper/repo");

    let first = build_fixture(&root_one).unwrap();
    let second = build_fixture(&root_two).unwrap();

    assert_eq!(first, second);
    assert_eq!(first.file_count, 200);
    assert_eq!(first.rust_files, 120);
    assert_eq!(first.markdown_files, 50);
    assert_eq!(first.toml_files, 30);
    assert_eq!(
        first.rust_files + first.markdown_files + first.toml_files,
        first.file_count
    );
    assert!(first.total_bytes > 100_000, "{}", first.total_bytes);
    assert!(first.needle_files >= 2, "{}", first.needle_files);
    assert!(first.read_target_bytes > 500, "{}", first.read_target_bytes);
    assert_eq!(first.glob_expected_matches, 120);
    assert_eq!(first.manifest_digest.len(), 16);

    let mut files = Vec::new();
    walk_files(&root_one, &mut files);
    assert_eq!(files.len(), first.file_count);
    let mut rust = 0usize;
    let mut markdown = 0usize;
    let mut toml = 0usize;
    let mut needle_hits = 0usize;
    let mut max_depth = 0usize;
    for path in &files {
        let relative = path.strip_prefix(&root_one).unwrap();
        assert!(
            relative.components().count() >= 3,
            "fixture file is not nested: {}",
            relative.display()
        );
        max_depth = max_depth.max(relative.components().count());
        let content = fs::read_to_string(path).unwrap();
        match path.extension().and_then(|ext| ext.to_str()) {
            Some("rs") => rust += 1,
            Some("md") => markdown += 1,
            Some("toml") => toml += 1,
            other => panic!("unexpected fixture extension: {other:?}"),
        }
        if content.contains(&first.needle) {
            needle_hits += 1;
        }
    }
    assert_eq!(rust, 120);
    assert_eq!(markdown, 50);
    assert_eq!(toml, 30);
    assert_eq!(needle_hits, first.needle_files);
    assert!(max_depth >= 4);

    let read_path = root_one.join(&first.read_target);
    assert!(read_path.is_file());
    assert_eq!(
        fs::metadata(&read_path).unwrap().len(),
        first.read_target_bytes
    );
    let summary_text = serde_json::to_string(&first).unwrap();
    assert!(
        !summary_text.contains(dir_one.path().to_str().unwrap()),
        "fixture summary leaked temporary path: {summary_text}"
    );
}

#[test]
fn l2_report_separates_measured_and_estimated_fields() {
    let request = sample_request();
    let raw_body = serde_json::to_vec(&request).unwrap();
    let wire = wire_payload_bytes_from_request(&raw_body, &request).unwrap();

    assert_eq!(wire.total, raw_body.len() as u64);
    assert_eq!(
        wire.system_prompt,
        request["messages"][0]["content"].as_str().unwrap().len() as u64
    );
    let expected_tool_results: u64 = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["role"] == "tool")
        .map(|message| message["content"].as_str().unwrap().len() as u64)
        .sum();
    assert_eq!(wire.tool_results, expected_tool_results);
    assert_eq!(
        wire.tool_schemas,
        serde_json::to_vec(&request["tools"]).unwrap().len() as u64
    );
    assert!(wire.history > 0);
    assert!(
        wire.total >= wire.system_prompt + wire.tool_schemas + wire.history + wire.tool_results
    );

    let estimated = estimate_tokens_from_request(&request).unwrap();
    let estimated_again = estimate_tokens_from_request(&request).unwrap();
    assert_eq!(
        estimated, estimated_again,
        "estimates must be deterministic"
    );
    assert_eq!(
        estimated.total,
        estimated.system_prompt
            + estimated.tool_schemas
            + estimated.history
            + estimated.tool_results
    );
    assert_eq!(
        estimated.system_prompt,
        xlr_core::compact::estimate_text_tokens(
            request["messages"][0]["content"].as_str().unwrap()
        ) + xlr_core::compact::PER_MESSAGE_OVERHEAD_TOKENS
    );
    let parsed_messages: Vec<xlr_core::Message> = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| serde_json::from_value(value.clone()).unwrap())
        .collect();
    let system_text = parsed_messages[0].content_text().to_string();
    let non_system = parsed_messages[1..].to_vec();
    let tool_schemas: Vec<xlr_core::ToolSchema> = request["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let function = &entry["function"];
            xlr_core::ToolSchema {
                name: function["name"].as_str().unwrap().to_string(),
                description: function["description"].as_str().unwrap().to_string(),
                parameters: function["parameters"].clone(),
            }
        })
        .collect();
    assert_eq!(
        estimated.total,
        xlr_core::compact::estimate_request_tokens(
            Some(system_text.as_str()),
            &non_system,
            &tool_schemas
        )
    );

    let report = sample_report(wire, estimated);
    let json_text = report.to_json_pretty().unwrap();
    let json_value: Value = serde_json::from_str(&json_text).unwrap();
    assert_eq!(json_value["release_binary_bytes"], 4_500_000);
    assert_eq!(json_value["wire_payload_bytes"]["total"], wire.total);
    assert_eq!(
        json_value["wire_payload_bytes"]["system_prompt"],
        wire.system_prompt
    );
    assert_eq!(
        json_value["wire_payload_bytes"]["tool_schemas"],
        wire.tool_schemas
    );
    assert_eq!(json_value["wire_payload_bytes"]["history"], wire.history);
    assert_eq!(
        json_value["wire_payload_bytes"]["tool_results"],
        wire.tool_results
    );
    for field in [
        "startup_cold_ms",
        "startup_warm_median_ms",
        "startup_warm_p95_ms",
    ] {
        assert!(
            json_value[field].is_number(),
            "missing measured field {field}: {json_text}"
        );
    }
    assert!(json_value["peak_rss_kib"].is_number());
    for tool in ["read", "search", "glob"] {
        assert!(
            json_value["tool_latency_ms"][tool].is_number(),
            "missing tool latency {tool}"
        );
    }
    for field in [
        "system_prompt",
        "tool_schemas",
        "history",
        "tool_results",
        "total",
    ] {
        assert_eq!(
            json_value["estimated_tokens"][field],
            match field {
                "system_prompt" => estimated.system_prompt,
                "tool_schemas" => estimated.tool_schemas,
                "history" => estimated.history,
                "tool_results" => estimated.tool_results,
                _ => estimated.total,
            }
        );
    }
    assert!(json_value["estimated_tokens_method"].is_string());

    let markdown = report.to_markdown();
    let measured_at = markdown.find("## Measured").unwrap();
    let estimated_at = markdown.find("## Estimated tokens").unwrap();
    assert!(
        measured_at < estimated_at,
        "measured section must precede estimated section"
    );
    let estimated_section = &markdown[estimated_at..];
    assert!(estimated_section.contains("not measured"));
    assert!(estimated_section.contains("estimated_tokens.total"));
    for expected in [
        "release_binary_bytes",
        "wire_payload_bytes.total",
        "wire_payload_bytes.system_prompt",
        "wire_payload_bytes.tool_schemas",
        "wire_payload_bytes.history",
        "wire_payload_bytes.tool_results",
        "startup_cold_ms",
        "startup_warm_median_ms",
        "startup_warm_p95_ms",
        "peak_rss_kib",
        "tool_latency_ms.read",
        "tool_latency_ms.search",
        "tool_latency_ms.glob",
    ] {
        assert!(markdown.contains(expected), "Markdown missing {expected}");
    }

    let dir = tempfile::tempdir().unwrap();
    let json_path = dir.path().join("out/report.json");
    let md_path = dir.path().join("out/report.md");
    write_report_files(&report, Some(&json_path), Some(&md_path)).unwrap();
    let written: Value = serde_json::from_str(&fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(written["release_binary_bytes"], 4_500_000);
    assert_eq!(written["estimated_tokens"]["total"], estimated.total);
    assert!(
        fs::read_to_string(&md_path)
            .unwrap()
            .contains("## Measured")
    );
}

#[test]
fn l2_harness_measurement_populates_all_fields() {
    let binary = PathBuf::from(env!("CARGO_BIN_EXE_xlr"));
    let report = run_benchmark(&BenchOptions {
        binary,
        warm_samples: 2,
    })
    .unwrap();

    assert_eq!(report.fixture.file_count, 200);
    assert!(report.release_binary_bytes > 0);
    assert!(report.wire_payload_bytes.total > 0);
    assert!(report.wire_payload_bytes.system_prompt > 0);
    assert!(report.wire_payload_bytes.tool_schemas > 0);
    assert!(report.wire_payload_bytes.history > 0);
    assert!(report.wire_payload_bytes.tool_results > 0);
    assert_eq!(report.startup.version.warm_sample_count, 2);
    assert_eq!(report.startup.one_shot_turn.warm_sample_count, 2);
    assert_eq!(report.fake_provider_turn.requests, 2);
    assert_eq!(
        report.estimated_tokens.total,
        report.estimated_tokens.system_prompt
            + report.estimated_tokens.tool_schemas
            + report.estimated_tokens.history
            + report.estimated_tokens.tool_results
    );
    assert!(report.tool_latency_ms.read >= 0.0);
    assert!(report.tool_latency_ms.search >= 0.0);
    assert!(report.tool_latency_ms.glob >= 0.0);
    assert!(report.parallel_reads.overlap_passed);
    assert!(report.parallel_reads.cancellation_passed);

    let json_text = report.to_json_pretty().unwrap();
    let json_value: Value = serde_json::from_str(&json_text).unwrap();
    assert!(json_value["wire_payload_bytes"]["total"].is_u64());
    assert!(json_value["estimated_tokens"]["total"].is_u64());
    assert!(json_value["environment"].is_object());
    assert!(report.to_markdown().contains("## Estimated tokens"));
}

#[test]
fn l3_parallel_reads_overlap_and_cancel_promptly() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let report = runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), verify_parallel_reads())
            .await
            .expect("parallel read verification timed out instead of aborting promptly")
    });

    assert_eq!(report.batch_size, 4);
    assert_eq!(
        report.max_concurrent, 4,
        "four read calls must overlap without serialization: {report:?}"
    );
    assert!(report.overlap_passed, "{report:?}");
    assert!(report.results_ok, "{report:?}");
    assert!(report.cancelled, "{report:?}");
    assert_eq!(report.aborted_results, 4, "{report:?}");
    assert!(report.cancellation_passed, "{report:?}");
    assert!(
        report.cancel_latency_ms < 1_000.0,
        "cancellation was not prompt: {report:?}"
    );
}

#[test]
fn l4_report_environment_metadata_is_redacted() {
    let environment = collect_environment_info();
    let value = serde_json::to_value(&environment).unwrap();
    let object = value.as_object().unwrap();
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "arch",
            "build_profile",
            "cpu_cores",
            "git_sha",
            "os",
            "rust_version",
            "target_triple"
        ],
        "environment must contain only redacted fields"
    );
    for (field, field_value) in object {
        let text = match field_value {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        assert!(
            !text.contains('/') && !text.contains('\\'),
            "environment field {field} leaked a path: {text}"
        );
        assert!(
            !text.to_ascii_lowercase().contains("sk-"),
            "environment field {field} leaked a secret-like value: {text}"
        );
    }

    let request = sample_request();
    let raw_body = serde_json::to_vec(&request).unwrap();
    let wire = wire_payload_bytes_from_request(&raw_body, &request).unwrap();
    let estimated = estimate_tokens_from_request(&request).unwrap();
    let mut report = sample_report(wire, estimated);
    report.environment = environment;
    let json_text = report.to_json_pretty().unwrap();
    let markdown = report.to_markdown();

    let mut sensitive: Vec<String> = Vec::new();
    for key in ["HOME", "USER", "USERNAME", "HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(key) {
            let trimmed = value.trim().to_string();
            if trimmed.len() >= 3 && trimmed != "/" && trimmed != "\\" {
                sensitive.push(trimmed);
            }
        }
    }
    if let Ok(user_home) = std::env::var("HOME") {
        sensitive.push(user_home);
    }
    for snippet in sensitive {
        if snippet.is_empty() {
            continue;
        }
        assert!(
            !json_text.contains(&snippet),
            "JSON report leaked sensitive environment value {snippet:?}"
        );
        assert!(
            !markdown.contains(&snippet),
            "Markdown report leaked sensitive environment value {snippet:?}"
        );
    }
    for text in [&json_text, &markdown] {
        assert!(!text.contains("sk-"), "report leaked a secret-like token");
    }
    let fixture_summary = serde_json::to_string(&report.fixture).unwrap();
    let temp_prefix = std::env::temp_dir().to_string_lossy().to_string();
    if temp_prefix.len() >= 3 && temp_prefix != "/" {
        assert!(
            !fixture_summary.contains(&temp_prefix),
            "fixture summary leaked temporary root {temp_prefix}"
        );
    }
}
