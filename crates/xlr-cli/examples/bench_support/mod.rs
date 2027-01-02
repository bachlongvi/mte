//! Shared offline benchmark support for Issue #144.
//!
//! This module is compiled only by the `bench_baseline` example and
//! `tests/bench_contract.rs`; it is never linked into the `xlr` binary. It contains a
//! deterministic synthetic repository fixture, a loopback fake HTTP/SSE provider, real
//! process/tool measurements, deterministic token estimates, report rendering, and the
//! parallel-read overlap/cancellation verification contract.

#![allow(dead_code)]

use std::collections::VecDeque;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use xlr_core::{
    Agent, AgentConfig, AgentEvent, ChatProvider, ChatRequest, FinishReason, Message, ModelReply,
    PER_MESSAGE_OVERHEAD_TOKENS, ProviderError, Role, StreamDelta, ToolCall, ToolExecutor,
    ToolOutcome, ToolSchema, estimate_message_tokens, estimate_request_tokens,
    estimate_text_tokens, validate_pairing,
};

pub const SCHEMA_VERSION: u32 = 1;
pub const FIXTURE_RUST_FILES: usize = 120;
pub const FIXTURE_MARKDOWN_FILES: usize = 50;
pub const FIXTURE_TOML_FILES: usize = 30;
pub const FIXTURE_FILE_COUNT: usize =
    FIXTURE_RUST_FILES + FIXTURE_MARKDOWN_FILES + FIXTURE_TOML_FILES;
pub const FIXTURE_NEEDLE: &str = "XLR_BENCH_NEEDLE_7F3A";
pub const FIXTURE_GLOB_PATTERN: &str = "**/*.rs";
pub const DEFAULT_WARM_SAMPLES: usize = 7;
pub const TOOL_LATENCY_SAMPLES: usize = 5;
pub const ESTIMATED_TOKENS_METHOD: &str =
    "xlr_core::compact deterministic heuristic (ceil(UTF-8 bytes / 4) plus per-message overhead)";

const READ_TARGET_INDEX: usize = 60;
const MODEL_NAME: &str = "bench-model";
const API_KEY: &str = "bench-offline-key";
const PROMPT: &str = "Inspect the benchmark fixture repository.";

// ---------------------------------------------------------------------------
// Synthetic fixture
// ---------------------------------------------------------------------------

/// Deterministic summary of the synthetic repository generated inside a temporary directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixtureSummary {
    pub file_count: usize,
    pub rust_files: usize,
    pub markdown_files: usize,
    pub toml_files: usize,
    pub total_bytes: u64,
    pub manifest_digest: String,
    pub needle: String,
    pub needle_files: usize,
    pub read_target: String,
    pub read_target_bytes: u64,
    pub glob_pattern: String,
    pub glob_expected_matches: usize,
}

fn fnv1a_update(hash: u64, bytes: &[u8]) -> u64 {
    let mut value = hash;
    for byte in bytes {
        value ^= u64::from(*byte);
        value = value.wrapping_mul(0x0000_0100_0000_01b3);
    }
    value
}

fn write_fixture_file(root: &Path, relative: &str, content: &str) -> Result<(), String> {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create fixture directory for {relative}: {err}"))?;
    }
    std::fs::write(&path, content)
        .map_err(|err| format!("cannot write fixture file {relative}: {err}"))
}

/// Build the deterministic synthetic repository under `root`.
///
/// The fixture contains exactly 200 nested Rust, Markdown, and TOML files plus an empty
/// `.git` directory. Relative paths and bytes are identical on every OS and run.
pub fn build_fixture(root: &Path) -> Result<FixtureSummary, String> {
    std::fs::create_dir_all(root).map_err(|err| format!("cannot create fixture root: {err}"))?;
    std::fs::create_dir_all(root.join(".git"))
        .map_err(|err| format!("cannot create fixture .git directory: {err}"))?;

    let mut manifest_hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut total_bytes: u64 = 0;
    let mut needle_files: usize = 0;
    let mut read_target = String::new();
    let mut read_target_bytes: u64 = 0;

    for index in 0..FIXTURE_RUST_FILES {
        let package = index % 12;
        let module = (index / 12) % 5;
        let relative = format!("crates/pkg_{package:02}/src/mod_{module:02}/part_{index:03}.rs");
        let mut content = format!(
            "//! Synthetic benchmark module part_{index:03}.\n\n\
             pub const PART_INDEX: usize = {index};\n\
             pub const MODULE_TAG: &str = \"pkg_{package:02}/mod_{module:02}\";\n\n\
             pub fn bench_symbol_{index:03}(input: usize) -> usize {{\n    \
             let mut total = input;\n    \
             for step in 0..{loop_bound} {{\n        \
             total = total.wrapping_add(step ^ {index});\n    \
             }}\n    \
             total\n\
             }}\n",
            loop_bound = 8 + index % 32
        );
        if index % 17 == 0 {
            content.push_str(&format!("// {FIXTURE_NEEDLE} rust marker {index:03}\n"));
            needle_files += 1;
        }
        let filler_lines = 40 + (index * 53) % 120;
        for line in 0..filler_lines {
            content.push_str(&format!(
                "// filler line {line:03} for deterministic benchmark file {index:03}\n"
            ));
        }
        if index == READ_TARGET_INDEX {
            read_target = relative.clone();
            read_target_bytes = content.len() as u64;
        }
        total_bytes += content.len() as u64;
        manifest_hash = fnv1a_update(manifest_hash, relative.as_bytes());
        manifest_hash = fnv1a_update(manifest_hash, b"\0");
        manifest_hash = fnv1a_update(manifest_hash, content.as_bytes());
        manifest_hash = fnv1a_update(manifest_hash, b"\0");
        write_fixture_file(root, &relative, &content)?;
    }

    for index in 0..FIXTURE_MARKDOWN_FILES {
        let section = index % 5;
        let guide = (index / 5) % 10;
        let relative = format!("docs/section_{section:02}/guide_{guide:02}_{index:02}.md");
        let mut content = format!(
            "# Benchmark guide {index:02}\n\n\
             Synthetic documentation for section {section:02}. This Markdown file exists to \
             exercise search and glob over a representative nested repository.\n\n\
             ## Details\n\n\
             - index: {index}\n\
             - section: {section:02}\n\
             - guide: {guide:02}\n"
        );
        if index % 7 == 0 {
            content.push_str(&format!(
                "\n`{FIXTURE_NEEDLE}` markdown marker {index:02}\n"
            ));
            needle_files += 1;
        }
        let paragraphs = 4 + index % 9;
        for paragraph in 0..paragraphs {
            content.push_str(&format!(
                "\nParagraph {paragraph} describes deterministic fixture behavior for guide {index:02}.\n"
            ));
        }
        total_bytes += content.len() as u64;
        manifest_hash = fnv1a_update(manifest_hash, relative.as_bytes());
        manifest_hash = fnv1a_update(manifest_hash, b"\0");
        manifest_hash = fnv1a_update(manifest_hash, content.as_bytes());
        manifest_hash = fnv1a_update(manifest_hash, b"\0");
        write_fixture_file(root, &relative, &content)?;
    }

    for index in 0..FIXTURE_TOML_FILES {
        let relative = if index < 12 {
            format!("crates/pkg_{index:02}/Cargo.toml")
        } else {
            format!("configs/config_{:02}/settings.toml", index - 12)
        };
        let mut content = if index < 12 {
            format!(
                "[package]\nname = \"bench-pkg-{index:02}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n\
                 [dependencies]\nserde = \"1\"\n"
            )
        } else {
            format!(
                "[benchmark]\nname = \"config-{:02}\"\nmode = \"offline\"\niterations = {}\n",
                index - 12,
                10 + index
            )
        };
        if index % 5 == 0 {
            content.push_str(&format!("# {FIXTURE_NEEDLE} toml marker {index:02}\n"));
            needle_files += 1;
        }
        total_bytes += content.len() as u64;
        manifest_hash = fnv1a_update(manifest_hash, relative.as_bytes());
        manifest_hash = fnv1a_update(manifest_hash, b"\0");
        manifest_hash = fnv1a_update(manifest_hash, content.as_bytes());
        manifest_hash = fnv1a_update(manifest_hash, b"\0");
        write_fixture_file(root, &relative, &content)?;
    }

    Ok(FixtureSummary {
        file_count: FIXTURE_FILE_COUNT,
        rust_files: FIXTURE_RUST_FILES,
        markdown_files: FIXTURE_MARKDOWN_FILES,
        toml_files: FIXTURE_TOML_FILES,
        total_bytes,
        manifest_digest: format!("{manifest_hash:016x}"),
        needle: FIXTURE_NEEDLE.to_string(),
        needle_files,
        read_target,
        read_target_bytes,
        glob_pattern: FIXTURE_GLOB_PATTERN.to_string(),
        glob_expected_matches: FIXTURE_RUST_FILES,
    })
}

// ---------------------------------------------------------------------------
// Report model
// ---------------------------------------------------------------------------

/// Redacted environment metadata. Reports never contain usernames, hostnames, home paths, or
/// secrets; this struct is the complete set of recorded environment fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvironmentInfo {
    pub os: String,
    pub arch: String,
    pub cpu_cores: usize,
    pub rust_version: String,
    pub target_triple: String,
    pub build_profile: String,
    pub git_sha: String,
}

/// Exact measured UTF-8 byte counts from the captured loopback HTTP request JSON body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WirePayloadBytes {
    pub total: u64,
    pub system_prompt: u64,
    pub tool_schemas: u64,
    pub history: u64,
    pub tool_results: u64,
}

/// Deterministic `xlr_core::compact` token estimates, explicitly not measured tokenizer counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct EstimatedTokens {
    pub system_prompt: u64,
    pub tool_schemas: u64,
    pub history: u64,
    pub tool_results: u64,
    pub total: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ToolLatencyMs {
    pub read: f64,
    pub search: f64,
    pub glob: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupProbe {
    pub warm_sample_count: usize,
    pub cold_ms: f64,
    pub warm_median_ms: f64,
    pub warm_p95_ms: f64,
    pub warm_samples_ms: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StartupMetrics {
    pub version: StartupProbe,
    pub one_shot_turn: StartupProbe,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ParallelReadsReport {
    pub batch_size: usize,
    pub max_concurrent: usize,
    pub batch_elapsed_ms: f64,
    pub overlap_passed: bool,
    pub results_ok: bool,
    pub cancelled: bool,
    pub aborted_results: usize,
    pub cancel_latency_ms: f64,
    pub cancellation_passed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FakeProviderTurn {
    pub requests: usize,
    pub total_ms: f64,
}

/// Structured baseline report. Measured fields stay top-level; deterministic token estimates
/// live only under `estimated_tokens` and are never labeled measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BenchReport {
    pub schema_version: u32,
    pub environment: EnvironmentInfo,
    pub fixture: FixtureSummary,
    pub release_binary_bytes: u64,
    pub wire_payload_bytes: WirePayloadBytes,
    pub startup_cold_ms: f64,
    pub startup_warm_median_ms: f64,
    pub startup_warm_p95_ms: f64,
    pub startup_warm_samples: usize,
    pub startup: StartupMetrics,
    pub peak_rss_kib: Option<u64>,
    pub peak_rss_method: String,
    pub tool_latency_ms: ToolLatencyMs,
    pub tool_latency_samples: usize,
    pub parallel_reads: ParallelReadsReport,
    pub fake_provider_turn: FakeProviderTurn,
    pub estimated_tokens: EstimatedTokens,
    pub estimated_tokens_method: String,
    pub run_commands: Vec<String>,
    pub notes: Vec<String>,
}

impl BenchReport {
    pub fn to_json_pretty(&self) -> Result<String, String> {
        let mut text = serde_json::to_string_pretty(self)
            .map_err(|err| format!("cannot serialize report JSON: {err}"))?;
        text.push('\n');
        Ok(text)
    }

    pub fn to_markdown(&self) -> String {
        render_markdown(self)
    }
}

pub fn write_report_files(
    report: &BenchReport,
    json_out: Option<&Path>,
    md_out: Option<&Path>,
) -> Result<(), String> {
    if let Some(path) = json_out {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create JSON report directory: {err}"))?;
        }
        std::fs::write(path, report.to_json_pretty()?)
            .map_err(|err| format!("cannot write JSON report: {err}"))?;
    }
    if let Some(path) = md_out {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot create Markdown report directory: {err}"))?;
        }
        std::fs::write(path, report.to_markdown())
            .map_err(|err| format!("cannot write Markdown report: {err}"))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Environment metadata (redacted)
// ---------------------------------------------------------------------------

fn command_first_line(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
}

fn rust_toolchain_metadata() -> (String, String) {
    let rust_version =
        command_first_line("rustc", &["--version"]).unwrap_or_else(|| "unknown".to_string());
    let verbose = Command::new("rustc")
        .arg("-vV")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).into_owned())
        .unwrap_or_default();
    let target_triple = verbose
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(|line| line.trim().to_string())
        .filter(|line| !line.is_empty())
        .unwrap_or_else(|| format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS));
    (rust_version, target_triple)
}

fn detect_git_sha() -> String {
    let from_git = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_string())
        .filter(|sha| !sha.is_empty() && sha.bytes().all(|byte| byte.is_ascii_hexdigit()));
    if let Some(sha) = from_git {
        return sha;
    }
    std::env::var("GITHUB_SHA")
        .ok()
        .map(|sha| sha.trim().to_string())
        .filter(|sha| !sha.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

/// Collect the seven redacted environment fields recorded in reports.
pub fn collect_environment_info() -> EnvironmentInfo {
    let (rust_version, target_triple) = rust_toolchain_metadata();
    EnvironmentInfo {
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        cpu_cores: std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1),
        rust_version,
        target_triple,
        build_profile: if cfg!(debug_assertions) {
            "debug".to_string()
        } else {
            "release".to_string()
        },
        git_sha: detect_git_sha(),
    }
}

// ---------------------------------------------------------------------------
// Captured request measurements and deterministic token estimates
// ---------------------------------------------------------------------------

/// Measure exact UTF-8 byte counts for the request categories from a captured HTTP JSON body.
pub fn wire_payload_bytes_from_request(
    raw_body: &[u8],
    body: &Value,
) -> Result<WirePayloadBytes, String> {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "captured request has no messages array".to_string())?;
    let mut system_prompt: u64 = 0;
    let mut history: u64 = 0;
    let mut tool_results: u64 = 0;
    for message in messages {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match role {
            "system" => {
                system_prompt = system_prompt.saturating_add(content_bytes(message));
            }
            "tool" => {
                tool_results = tool_results.saturating_add(content_bytes(message));
            }
            _ => {
                let serialized = serde_json::to_vec(message)
                    .map_err(|err| format!("cannot serialize captured history message: {err}"))?;
                history = history.saturating_add(serialized.len() as u64);
            }
        }
    }
    let tool_schemas = match body.get("tools") {
        Some(tools) => serde_json::to_vec(tools)
            .map_err(|err| format!("cannot serialize captured tool schemas: {err}"))?
            .len() as u64,
        None => 0,
    };
    Ok(WirePayloadBytes {
        total: raw_body.len() as u64,
        system_prompt,
        tool_schemas,
        history,
        tool_results,
    })
}

fn content_bytes(message: &Value) -> u64 {
    message
        .get("content")
        .and_then(Value::as_str)
        .map(|text| text.len() as u64)
        .unwrap_or(0)
}

fn parse_captured_tools(body: &Value) -> Result<Vec<ToolSchema>, String> {
    let mut tools = Vec::new();
    let Some(entries) = body.get("tools").and_then(Value::as_array) else {
        return Ok(tools);
    };
    for entry in entries {
        let function = entry
            .get("function")
            .ok_or_else(|| "captured tool entry has no function object".to_string())?;
        let name = function
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "captured tool schema has no name".to_string())?
            .to_string();
        let description = function
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let parameters = function
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| json!({}));
        tools.push(ToolSchema {
            name,
            description,
            parameters,
        });
    }
    Ok(tools)
}

/// Compute deterministic token estimates from the same captured request JSON using
/// `xlr_core::compact`. The four category values sum exactly to `total`.
pub fn estimate_tokens_from_request(body: &Value) -> Result<EstimatedTokens, String> {
    let messages = body
        .get("messages")
        .and_then(Value::as_array)
        .ok_or_else(|| "captured request has no messages array".to_string())?;
    let mut system_parts: Vec<String> = Vec::new();
    let mut non_system_messages: Vec<Message> = Vec::new();
    let mut history_messages: Vec<Message> = Vec::new();
    let mut tool_messages: Vec<Message> = Vec::new();
    for message in messages {
        let parsed: Message = serde_json::from_value(message.clone())
            .map_err(|err| format!("cannot parse captured message: {err}"))?;
        match parsed.role {
            Role::System => {
                if let Some(content) = &parsed.content
                    && !content.is_empty()
                {
                    system_parts.push(content.clone());
                }
            }
            Role::Tool => {
                tool_messages.push(parsed.clone());
                non_system_messages.push(parsed);
            }
            Role::User | Role::Assistant => {
                history_messages.push(parsed.clone());
                non_system_messages.push(parsed);
            }
        }
    }
    let system_text = if system_parts.is_empty() {
        None
    } else {
        Some(system_parts.join("\n"))
    };
    let tools = parse_captured_tools(body)?;

    let system_prompt = system_text
        .as_deref()
        .map(|text| estimate_text_tokens(text).saturating_add(PER_MESSAGE_OVERHEAD_TOKENS))
        .unwrap_or(0);
    let tool_schemas = estimate_request_tokens(None, &[], &tools);
    let history = history_messages
        .iter()
        .map(estimate_message_tokens)
        .fold(0u64, u64::saturating_add);
    let tool_results = tool_messages
        .iter()
        .map(estimate_message_tokens)
        .fold(0u64, u64::saturating_add);
    let total = estimate_request_tokens(system_text.as_deref(), &non_system_messages, &tools);
    let parts_total = system_prompt
        .saturating_add(tool_schemas)
        .saturating_add(history)
        .saturating_add(tool_results);
    if total != parts_total {
        return Err(format!(
            "estimated token breakdown mismatch: request total {total} vs category sum {parts_total}"
        ));
    }
    Ok(EstimatedTokens {
        system_prompt,
        tool_schemas,
        history,
        tool_results,
        total,
    })
}

// ---------------------------------------------------------------------------
// Loopback fake HTTP/SSE provider
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CapturedRequest {
    pub raw_body: Vec<u8>,
    pub body: Value,
}

#[derive(Debug, Clone)]
pub struct FakeScript {
    pub read_target: String,
    pub needle: String,
    pub glob_pattern: String,
}

pub struct FakeProvider {
    addr: SocketAddr,
    captures: Arc<Mutex<Vec<CapturedRequest>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeProvider {
    pub fn start(script: FakeScript) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|err| format!("cannot bind loopback fake provider: {err}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|err| format!("cannot configure loopback listener: {err}"))?;
        let addr = listener
            .local_addr()
            .map_err(|err| format!("cannot read loopback address: {err}"))?;
        let captures = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let captures_thread = captures.clone();
        let stop_thread = stop.clone();
        let handle = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream.set_nonblocking(false).ok();
                        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
                        handle_connection(&mut stream, &script, &captures_thread);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Ok(Self {
            addr,
            captures,
            stop,
            handle: Some(handle),
        })
    }

    pub fn base_url(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    pub fn captures(&self) -> Vec<CapturedRequest> {
        self.captures
            .lock()
            .map(|requests| requests.clone())
            .unwrap_or_default()
    }

    pub fn request_count(&self) -> usize {
        self.captures
            .lock()
            .map(|requests| requests.len())
            .unwrap_or(0)
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for FakeProvider {
    fn drop(&mut self) {
        self.stop();
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<(Vec<u8>, Value)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let count = stream.read(&mut chunk).ok()?;
        if count == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..count]);
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            header_end = position;
            break;
        }
        if buffer.len() > 4 * 1024 * 1024 {
            return None;
        }
    }
    let header_text = String::from_utf8_lossy(&buffer[..header_end]);
    let mut content_length = 0usize;
    for line in header_text.split("\r\n").skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let count = stream.read(&mut chunk).ok()?;
        if count == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..count]);
    }
    if body.len() > content_length {
        body.truncate(content_length);
    }
    let parsed: Value = serde_json::from_slice(&body).ok()?;
    Some((body, parsed))
}

fn push_sse(parts: &mut Vec<u8>, value: &Value) {
    let text = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_string());
    parts.extend_from_slice(b"data: ");
    parts.extend_from_slice(text.as_bytes());
    parts.extend_from_slice(b"\n\n");
}

fn request_has_tool_message(body: &Value) -> bool {
    body.get("messages")
        .and_then(Value::as_array)
        .is_some_and(|messages| {
            messages
                .iter()
                .any(|message| message.get("role").and_then(Value::as_str) == Some("tool"))
        })
}

fn build_sse_response(script: &FakeScript, has_tool_message: bool) -> Vec<u8> {
    let mut parts = Vec::new();
    if !has_tool_message {
        let calls = [
            (
                "bench_read",
                "read",
                json!({"path": script.read_target}).to_string(),
            ),
            (
                "bench_search",
                "search",
                json!({"pattern": script.needle}).to_string(),
            ),
            (
                "bench_glob",
                "glob",
                json!({"pattern": script.glob_pattern}).to_string(),
            ),
        ];
        for (index, (id, name, arguments)) in calls.iter().enumerate() {
            push_sse(
                &mut parts,
                &json!({
                    "choices": [{
                        "index": 0,
                        "delta": {
                            "tool_calls": [{
                                "index": index,
                                "id": id,
                                "type": "function",
                                "function": {"name": name, "arguments": arguments}
                            }]
                        }
                    }]
                }),
            );
        }
        push_sse(
            &mut parts,
            &json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
        );
    } else {
        push_sse(
            &mut parts,
            &json!({"choices": [{"index": 0, "delta": {"content": "benchmark turn complete"}}]}),
        );
        push_sse(
            &mut parts,
            &json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
        );
        push_sse(
            &mut parts,
            &json!({
                "choices": [],
                "usage": {"prompt_tokens": 100, "completion_tokens": 4, "total_tokens": 104}
            }),
        );
    }
    parts.extend_from_slice(b"data: [DONE]\n\n");
    parts
}

fn handle_connection(
    stream: &mut TcpStream,
    script: &FakeScript,
    captures: &Arc<Mutex<Vec<CapturedRequest>>>,
) {
    let Some((raw_body, body)) = read_http_request(stream) else {
        return;
    };
    let has_tool_message = request_has_tool_message(&body);
    if let Ok(mut requests) = captures.lock() {
        requests.push(CapturedRequest { raw_body, body });
    }
    let payload = build_sse_response(script, has_tool_message);
    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nConnection: close\r\n\r\n";
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&payload);
    let _ = stream.flush();
    let _ = stream.shutdown(Shutdown::Both);
}

// ---------------------------------------------------------------------------
// Parallel read overlap and cancellation verification
// ---------------------------------------------------------------------------

struct InstrumentedReadTools {
    active: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    executed: Arc<AtomicUsize>,
    delay: Duration,
    stall: bool,
}

impl ToolExecutor for InstrumentedReadTools {
    fn schemas(&self) -> Vec<ToolSchema> {
        vec![ToolSchema {
            name: "read".to_string(),
            description: "Instrumented synthetic read for the parallel overlap contract"
                .to_string(),
            parameters: json!({
                "type": "object",
                "properties": {"path": {"type": "string"}},
                "required": ["path"]
            }),
        }]
    }

    fn has_tool(&self, name: &str) -> bool {
        name == "read"
    }

    fn is_read_only_parallel(&self, name: &str) -> bool {
        name == "read"
    }

    fn execute<'a>(
        &'a self,
        call: &'a ToolCall,
        _args: &'a Value,
        _cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = ToolOutcome> + 'a>> {
        Box::pin(async move {
            let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_active.fetch_max(active, Ordering::SeqCst);
            self.executed.fetch_add(1, Ordering::SeqCst);
            if self.stall {
                return std::future::pending::<ToolOutcome>().await;
            }
            tokio::time::sleep(self.delay).await;
            self.active.fetch_sub(1, Ordering::SeqCst);
            ToolOutcome::ok(format!("read-ok-{}", call.id))
        })
    }
}

struct ScriptedProvider {
    replies: Mutex<VecDeque<Result<ModelReply, ProviderError>>>,
}

impl ScriptedProvider {
    fn new(replies: Vec<Result<ModelReply, ProviderError>>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
        }
    }
}

impl ChatProvider for ScriptedProvider {
    fn complete_turn<'a>(
        &'a self,
        _request: &'a ChatRequest,
        _cancel: &'a CancellationToken,
        on_delta: &'a mut dyn FnMut(StreamDelta),
    ) -> Pin<Box<dyn Future<Output = Result<ModelReply, ProviderError>> + 'a>> {
        Box::pin(async move {
            let reply = {
                let mut replies = self
                    .replies
                    .lock()
                    .map_err(|_| ProviderError::failed("scripted provider lock poisoned"))?;
                replies.pop_front().unwrap_or_else(|| {
                    Err(ProviderError::failed("no scripted provider replies remain"))
                })?
            };
            if let Some(content) = reply.message.content.as_deref()
                && !content.is_empty()
            {
                on_delta(StreamDelta::Text(content.to_string()));
            }
            Ok(reply)
        })
    }
}

fn read_batch_reply(batch_size: usize) -> ModelReply {
    let calls = (0..batch_size)
        .map(|index| {
            ToolCall::new(
                format!("read-{index}"),
                "read",
                json!({"path": format!("fixture_{index}.rs")}).to_string(),
            )
        })
        .collect();
    ModelReply {
        message: Message::assistant(None, calls),
        finish_reason: Some(FinishReason::ToolCalls),
        usage: None,
    }
}

fn final_reply() -> ModelReply {
    ModelReply {
        message: Message::assistant(
            Some("benchmark verification complete".to_string()),
            Vec::new(),
        ),
        finish_reason: Some(FinishReason::Stop),
        usage: None,
    }
}

/// Verify that a batch of four independent `read` calls overlaps concurrently and that
/// cancellation aborts promptly without waiting for stalled work.
pub async fn verify_parallel_reads() -> ParallelReadsReport {
    let batch_size = 4usize;
    let overlap_delay = Duration::from_millis(30);

    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let executed = Arc::new(AtomicUsize::new(0));
    let tools = InstrumentedReadTools {
        active: active.clone(),
        max_active: max_active.clone(),
        executed: executed.clone(),
        delay: overlap_delay,
        stall: false,
    };
    let provider = ScriptedProvider::new(vec![Ok(read_batch_reply(batch_size)), Ok(final_reply())]);
    let cancel = CancellationToken::new();
    let mut agent = Agent::new(None, AgentConfig::default());
    let mut events = Vec::new();
    let started = Instant::now();
    let outcome = {
        let mut emit = |event: AgentEvent| events.push(event);
        agent
            .run(
                "verify parallel read overlap",
                &provider,
                &tools,
                &cancel,
                &mut emit,
            )
            .await
    };
    let batch_elapsed = started.elapsed();
    let max_concurrent = max_active.load(Ordering::SeqCst);
    let ended: Vec<(String, String, bool)> = events
        .iter()
        .filter_map(|event| match event {
            AgentEvent::ToolEnd {
                call,
                result,
                error,
            } => Some((call.id.clone(), result.clone(), *error)),
            _ => None,
        })
        .collect();
    let results_ok = !outcome.had_error
        && !outcome.aborted
        && executed.load(Ordering::SeqCst) == batch_size
        && ended.len() == batch_size
        && ended
            .iter()
            .enumerate()
            .all(|(index, (id, result, error))| {
                id == &format!("read-{index}")
                    && result == &format!("read-ok-read-{index}")
                    && !error
            })
        && validate_pairing(agent.messages()).is_ok();

    let cancel_tools = InstrumentedReadTools {
        active: Arc::new(AtomicUsize::new(0)),
        max_active: Arc::new(AtomicUsize::new(0)),
        executed: Arc::new(AtomicUsize::new(0)),
        delay: Duration::from_millis(30_000),
        stall: true,
    };
    let cancel_provider = ScriptedProvider::new(vec![Ok(read_batch_reply(batch_size))]);
    let cancel_token = CancellationToken::new();
    let mut cancel_agent = Agent::new(None, AgentConfig::default());
    let mut cancel_events = Vec::new();
    let (cancel_outcome, cancelled_at) = {
        let mut emit = |event: AgentEvent| cancel_events.push(event);
        let cancel_after = async {
            tokio::time::sleep(Duration::from_millis(20)).await;
            cancel_token.cancel();
            Instant::now()
        };
        tokio::join!(
            cancel_agent.run(
                "verify cancellation promptness",
                &cancel_provider,
                &cancel_tools,
                &cancel_token,
                &mut emit,
            ),
            cancel_after
        )
    };
    let finished_at = Instant::now();
    let cancel_latency_ms = duration_ms(finished_at.saturating_duration_since(cancelled_at));
    let aborted_results = cancel_events
        .iter()
        .filter(|event| {
            matches!(
                event,
                AgentEvent::ToolEnd {
                    result,
                    error: true,
                    ..
                } if result == "aborted"
            )
        })
        .count();
    let aborted_messages = cancel_agent
        .messages()
        .iter()
        .filter(|message| message.role == Role::Tool && message.content_text() == "aborted")
        .count();
    let cancelled = cancel_outcome.aborted;
    let cancellation_passed = cancelled
        && aborted_results == batch_size
        && aborted_messages == batch_size
        && validate_pairing(cancel_agent.messages()).is_ok()
        && cancel_latency_ms < 1_000.0;

    ParallelReadsReport {
        batch_size,
        max_concurrent,
        batch_elapsed_ms: duration_ms(batch_elapsed),
        overlap_passed: max_concurrent == batch_size && results_ok,
        results_ok,
        cancelled,
        aborted_results,
        cancel_latency_ms,
        cancellation_passed,
    }
}

// ---------------------------------------------------------------------------
// Process execution and RSS measurement
// ---------------------------------------------------------------------------

pub struct ProcessRun {
    pub success: bool,
    pub duration: Duration,
    pub peak_rss_kib: Option<u64>,
}

fn xlr_command(binary: &Path, cwd: &Path, home: &Path, xlr_home: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(binary);
    command
        .current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XLR_HOME", xlr_home)
        .env("NO_COLOR", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "OPENAI_BASE_URL",
        "OPENAI_API_KEY",
        "API_PROTOCOL",
        "MODEL",
        "CONTEXT_WINDOW",
        "MAX_RETRIES",
        "SHOW_REASONING",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
        "no_proxy",
    ] {
        command.env_remove(key);
    }
    command.args(args);
    command
}

#[cfg(unix)]
fn run_process(mut command: Command) -> Result<ProcessRun, String> {
    let started = Instant::now();
    let child = command
        .spawn()
        .map_err(|err| format!("cannot spawn measured process: {err}"))?;
    let pid = child.id() as libc::pid_t;
    let mut status: libc::c_int = 0;
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    loop {
        let result = unsafe { libc::wait4(pid, &mut status, 0, &mut usage) };
        if result >= 0 {
            break;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!("wait4 failed for measured process: {err}"));
    }
    let duration = started.elapsed();
    drop(child);
    let success = libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 0;
    let raw_maxrss = usage.ru_maxrss.max(0) as u64;
    #[cfg(target_vendor = "apple")]
    let peak_rss_kib = Some(raw_maxrss / 1024);
    #[cfg(not(target_vendor = "apple"))]
    let peak_rss_kib = Some(raw_maxrss);
    Ok(ProcessRun {
        success,
        duration,
        peak_rss_kib,
    })
}

#[cfg(not(unix))]
fn run_process(mut command: Command) -> Result<ProcessRun, String> {
    let started = Instant::now();
    let mut child = command
        .spawn()
        .map_err(|err| format!("cannot spawn measured process: {err}"))?;
    let status = child
        .wait()
        .map_err(|err| format!("cannot wait for measured process: {err}"))?;
    Ok(ProcessRun {
        success: status.success(),
        duration: started.elapsed(),
        peak_rss_kib: None,
    })
}

#[cfg(unix)]
fn peak_rss_method() -> String {
    "wait4(2)/getrusage rusage.ru_maxrss for the cold one-shot `xlr -p --json` turn (Linux KiB; macOS bytes normalized to KiB)".to_string()
}

#[cfg(not(unix))]
fn peak_rss_method() -> String {
    "unavailable on this platform without extra dependencies; `peak_rss_kib` is null (Windows child peak RSS is not exposed by std::process)".to_string()
}

fn require_success(run: &ProcessRun, label: &str) -> Result<(), String> {
    if run.success {
        Ok(())
    } else {
        Err(format!("measured command failed: {label}"))
    }
}

// ---------------------------------------------------------------------------
// Workload and report assembly
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct BenchOptions {
    pub binary: PathBuf,
    pub warm_samples: usize,
}

fn duration_ms(duration: Duration) -> f64 {
    round3(duration.as_secs_f64() * 1000.0)
}

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn median(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let middle = sorted.len() / 2;
    if sorted.len().is_multiple_of(2) {
        round3((sorted[middle - 1] + sorted[middle]) / 2.0)
    } else {
        sorted[middle]
    }
}

/// Nearest-rank percentile; `p` is a percentage such as 95.0.
fn percentile_nearest_rank(values: &[f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[index]
}

fn build_startup_probe(cold_ms: f64, warm_ms: Vec<f64>) -> StartupProbe {
    StartupProbe {
        warm_sample_count: warm_ms.len(),
        cold_ms: round3(cold_ms),
        warm_median_ms: median(&warm_ms),
        warm_p95_ms: percentile_nearest_rank(&warm_ms, 95.0),
        warm_samples_ms: warm_ms,
    }
}

fn measure_tool_median<F>(label: &str, mut operation: F) -> Result<f64, String>
where
    F: FnMut() -> Result<(), String>,
{
    operation().map_err(|err| format!("{label} warm-up failed: {err}"))?;
    let mut samples = Vec::with_capacity(TOOL_LATENCY_SAMPLES);
    for _ in 0..TOOL_LATENCY_SAMPLES {
        let started = Instant::now();
        operation().map_err(|err| format!("{label} sample failed: {err}"))?;
        samples.push(duration_ms(started.elapsed()));
    }
    Ok(median(&samples))
}

fn run_harness_workload(binary: &Path, warm_samples: usize) -> Result<BenchReport, String> {
    let binary_metadata =
        std::fs::metadata(binary).map_err(|err| format!("cannot read measured binary: {err}"))?;
    let release_binary_bytes = binary_metadata.len();
    let environment = collect_environment_info();

    let temp = tempfile::tempdir()
        .map_err(|err| format!("cannot create disposable benchmark directory: {err}"))?;
    let fixture_root = temp.path().join("repo");
    let fixture = build_fixture(&fixture_root)?;

    let cancel = CancellationToken::new();
    let read_args = json!({"path": fixture.read_target});
    let search_args = json!({"pattern": fixture.needle});
    let glob_args = json!({"pattern": fixture.glob_pattern});
    let read_latency = measure_tool_median("read", || {
        let output = xlr_runtime::tools::read::run_read(&fixture_root, &[], &read_args)?;
        if output.is_empty() {
            return Err("read returned no content".to_string());
        }
        Ok(())
    })?;
    let search_latency = measure_tool_median("search", || {
        let output =
            xlr_runtime::tools::search::run_search(&fixture_root, &[], &search_args, &cancel)?;
        if !output.contains(&fixture.needle) {
            return Err("search did not find the fixture needle".to_string());
        }
        Ok(())
    })?;
    let glob_latency = measure_tool_median("glob", || {
        let output = xlr_runtime::tools::glob::run_glob(&fixture_root, &[], &glob_args, &cancel)?;
        if output.lines().count() < fixture.glob_expected_matches {
            return Err("glob returned fewer files than expected".to_string());
        }
        Ok(())
    })?;
    let tool_latency_ms = ToolLatencyMs {
        read: read_latency,
        search: search_latency,
        glob: glob_latency,
    };

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("cannot start verification runtime: {err}"))?;
    let parallel_reads = runtime.block_on(verify_parallel_reads());
    drop(runtime);

    let mut provider = FakeProvider::start(FakeScript {
        read_target: fixture.read_target.clone(),
        needle: fixture.needle.clone(),
        glob_pattern: fixture.glob_pattern.clone(),
    })?;

    let home = temp.path().join("home");
    let xlr_home = home.join(".xlr");
    let config_dir = temp.path().join("config");
    std::fs::create_dir_all(&xlr_home)
        .map_err(|err| format!("cannot create disposable XLR_HOME: {err}"))?;
    std::fs::create_dir_all(&config_dir)
        .map_err(|err| format!("cannot create disposable config directory: {err}"))?;
    let config_path = config_dir.join("bench.env");
    std::fs::write(
        &config_path,
        format!(
            "OPENAI_BASE_URL={}\nOPENAI_API_KEY={API_KEY}\nMODEL={MODEL_NAME}\nMAX_RETRIES=0\nSHOW_REASONING=0\n",
            provider.base_url()
        ),
    )
    .map_err(|err| format!("cannot write disposable config: {err}"))?;
    let config_arg = config_path.to_string_lossy().into_owned();

    // Cold `--version` is the very first invocation of the measured binary.
    let cold_version = run_process(xlr_command(
        binary,
        &fixture_root,
        &home,
        &xlr_home,
        &["--version"],
    ))?;
    require_success(&cold_version, "xlr --version (cold)")?;
    let mut warm_version = Vec::with_capacity(warm_samples);
    for _ in 0..warm_samples {
        let run = run_process(xlr_command(
            binary,
            &fixture_root,
            &home,
            &xlr_home,
            &["--version"],
        ))?;
        require_success(&run, "xlr --version (warm)")?;
        warm_version.push(duration_ms(run.duration));
    }
    let version_probe = build_startup_probe(duration_ms(cold_version.duration), warm_version);

    let turn_args = [
        "--config",
        config_arg.as_str(),
        "-p",
        "--json",
        "--no-session",
        PROMPT,
    ];
    let cold_turn = run_process(xlr_command(
        binary,
        &fixture_root,
        &home,
        &xlr_home,
        &turn_args,
    ))?;
    require_success(&cold_turn, "xlr one-shot multi-tool turn (cold)")?;
    let captures = provider.captures();
    let final_request = captures
        .iter()
        .rev()
        .find(|capture| request_has_tool_message(&capture.body))
        .ok_or_else(|| {
            "fake provider did not capture a request containing tool results".to_string()
        })?;
    let wire_payload_bytes =
        wire_payload_bytes_from_request(&final_request.raw_body, &final_request.body)?;
    let estimated_tokens = estimate_tokens_from_request(&final_request.body)?;
    let captured_requests = captures.len();
    let peak_rss_kib = cold_turn.peak_rss_kib;

    let mut warm_turn = Vec::with_capacity(warm_samples);
    for _ in 0..warm_samples {
        let run = run_process(xlr_command(
            binary,
            &fixture_root,
            &home,
            &xlr_home,
            &turn_args,
        ))?;
        require_success(&run, "xlr one-shot multi-tool turn (warm)")?;
        warm_turn.push(duration_ms(run.duration));
    }
    let one_shot_probe = build_startup_probe(duration_ms(cold_turn.duration), warm_turn);
    provider.stop();

    let binary_name = if cfg!(windows) { "xlr.exe" } else { "xlr" };
    let run_commands = vec![
        "cargo build --locked --release".to_string(),
        format!(
            "cargo run --locked --release --example bench_baseline -- --binary target/release/{binary_name} --json-out docs/evidence/bench-baseline.json --md-out docs/evidence/bench-baseline.md"
        ),
    ];
    let notes = vec![
        "Timing and RSS values are only comparable across equivalent hardware and OS environments; the cold sample is the first invocation in this harness run and OS page-cache state is not controlled.".to_string(),
        "wire_payload_bytes are exact UTF-8 byte counts from the HTTP request JSON body captured by the local loopback fake provider; total is the full request body length and includes the JSON envelope.".to_string(),
        "estimated_tokens are deterministic estimates from xlr_core::compact (ceil(UTF-8 bytes / 4) plus per-message overhead), not measured tokenizer counts.".to_string(),
        "No live provider APIs were called; environment metadata records only OS, architecture, CPU core count, Rust version, target triple, build profile, and git SHA. No usernames, hostnames, home paths, temporary paths, or secrets are recorded.".to_string(),
    ];

    Ok(BenchReport {
        schema_version: SCHEMA_VERSION,
        environment,
        fixture,
        release_binary_bytes,
        wire_payload_bytes,
        startup_cold_ms: version_probe.cold_ms,
        startup_warm_median_ms: version_probe.warm_median_ms,
        startup_warm_p95_ms: version_probe.warm_p95_ms,
        startup_warm_samples: version_probe.warm_sample_count,
        startup: StartupMetrics {
            version: version_probe,
            one_shot_turn: one_shot_probe.clone(),
        },
        peak_rss_kib,
        peak_rss_method: peak_rss_method(),
        tool_latency_ms,
        tool_latency_samples: TOOL_LATENCY_SAMPLES,
        parallel_reads,
        fake_provider_turn: FakeProviderTurn {
            requests: captured_requests,
            total_ms: one_shot_probe.warm_median_ms,
        },
        estimated_tokens,
        estimated_tokens_method: ESTIMATED_TOKENS_METHOD.to_string(),
        run_commands,
        notes,
    })
}

/// Run the complete offline benchmark against `options.binary`.
pub fn run_benchmark(options: &BenchOptions) -> Result<BenchReport, String> {
    if options.warm_samples == 0 {
        return Err("warm samples must be at least 1".to_string());
    }
    if options.warm_samples > 50 {
        return Err("warm samples must be at most 50".to_string());
    }
    let binary = std::fs::canonicalize(&options.binary)
        .map_err(|err| format!("measured binary not found: {err}"))?;
    run_harness_workload(&binary, options.warm_samples)
}

// ---------------------------------------------------------------------------
// Markdown rendering
// ---------------------------------------------------------------------------

fn render_markdown(report: &BenchReport) -> String {
    let mut out = String::new();
    out.push_str("# XLR Performance Baseline\n\n");
    out.push_str(
        "Generated offline by `bench_baseline` from the built release binary against a local \
         loopback fake HTTP/SSE provider. No live paid API calls were made.\n\n",
    );
    out.push_str(&format!(
        "- Commit (tested): `{}`\n- Target triple: `{}`\n- Rust: `{}`\n- Build profile: `{}`\n\n",
        report.environment.git_sha,
        report.environment.target_triple,
        report.environment.rust_version,
        report.environment.build_profile
    ));

    out.push_str("## Environment (redacted)\n\n");
    out.push_str("| Field | Value |\n| --- | --- |\n");
    out.push_str(&format!("| os | `{}` |\n", report.environment.os));
    out.push_str(&format!("| arch | `{}` |\n", report.environment.arch));
    out.push_str(&format!(
        "| cpu_cores | `{}` |\n",
        report.environment.cpu_cores
    ));
    out.push_str(&format!(
        "| rust_version | `{}` |\n",
        report.environment.rust_version
    ));
    out.push_str(&format!(
        "| target_triple | `{}` |\n",
        report.environment.target_triple
    ));
    out.push_str(&format!(
        "| build_profile | `{}` |\n",
        report.environment.build_profile
    ));
    out.push_str(&format!(
        "| git_sha | `{}` |\n\n",
        report.environment.git_sha
    ));
    out.push_str(
        "Only these seven environment fields are recorded; usernames, hostnames, absolute home \
         paths, temporary paths, and secrets are never included.\n\n",
    );

    out.push_str("## Reproducible run commands\n\n```sh\n");
    for command in &report.run_commands {
        out.push_str(command);
        out.push('\n');
    }
    out.push_str("```\n\n");

    out.push_str("## Fixture\n\n");
    out.push_str(&format!(
        "Synthetic offline repository: {} files ({} Rust, {} Markdown, {} TOML), {} total bytes, \
         manifest digest `{}`. Needle `{}` appears in {} files; read target `{}` ({} bytes); glob \
         `{}` matches {} files.\n\n",
        report.fixture.file_count,
        report.fixture.rust_files,
        report.fixture.markdown_files,
        report.fixture.toml_files,
        report.fixture.total_bytes,
        report.fixture.manifest_digest,
        report.fixture.needle,
        report.fixture.needle_files,
        report.fixture.read_target,
        report.fixture.read_target_bytes,
        report.fixture.glob_pattern,
        report.fixture.glob_expected_matches
    ));

    out.push_str("## Measured\n\n");
    out.push_str("### Release binary and peak RSS\n\n");
    out.push_str("| Metric | Measured |\n| --- | --- |\n");
    out.push_str(&format!(
        "| `release_binary_bytes` | {} bytes |\n",
        report.release_binary_bytes
    ));
    match report.peak_rss_kib {
        Some(kib) => out.push_str(&format!("| `peak_rss_kib` | {} KiB |\n", kib)),
        None => out.push_str("| `peak_rss_kib` | null (unavailable) |\n"),
    }
    out.push_str(&format!(
        "| `peak_rss_method` | {} |\n\n",
        report.peak_rss_method
    ));

    out.push_str("### Wire payload bytes\n\n");
    out.push_str(
        "Exact UTF-8 byte counts from the HTTP request JSON body captured by the loopback fake \
         provider (one-shot multi-tool turn, request containing tool results):\n\n",
    );
    out.push_str("| Category | UTF-8 bytes (measured) |\n| --- | --- |\n");
    out.push_str(&format!(
        "| `wire_payload_bytes.total` | {} |\n",
        report.wire_payload_bytes.total
    ));
    out.push_str(&format!(
        "| `wire_payload_bytes.system_prompt` | {} |\n",
        report.wire_payload_bytes.system_prompt
    ));
    out.push_str(&format!(
        "| `wire_payload_bytes.tool_schemas` | {} |\n",
        report.wire_payload_bytes.tool_schemas
    ));
    out.push_str(&format!(
        "| `wire_payload_bytes.history` | {} |\n",
        report.wire_payload_bytes.history
    ));
    out.push_str(&format!(
        "| `wire_payload_bytes.tool_results` | {} |\n\n",
        report.wire_payload_bytes.tool_results
    ));

    out.push_str("### Startup latency\n\n");
    out.push_str("| Probe | Warm samples | Cold ms | Warm median ms | Warm p95 ms |\n| --- | --- | --- | --- | --- |\n");
    out.push_str(&format!(
        "| `xlr --version` | {} | {} | {} | {} |\n",
        report.startup.version.warm_sample_count,
        report.startup.version.cold_ms,
        report.startup.version.warm_median_ms,
        report.startup.version.warm_p95_ms
    ));
    out.push_str(&format!(
        "| one-shot `xlr -p --json` multi-tool turn | {} | {} | {} | {} |\n\n",
        report.startup.one_shot_turn.warm_sample_count,
        report.startup.one_shot_turn.cold_ms,
        report.startup.one_shot_turn.warm_median_ms,
        report.startup.one_shot_turn.warm_p95_ms
    ));
    out.push_str(&format!(
        "Top-level measurements: `startup_cold_ms={}`, `startup_warm_median_ms={}`, \
         `startup_warm_p95_ms={}`, `startup_warm_samples={}` (the `xlr --version` probe).\n\n",
        report.startup_cold_ms,
        report.startup_warm_median_ms,
        report.startup_warm_p95_ms,
        report.startup_warm_samples
    ));

    out.push_str("### Tool latency (direct runtime calls)\n\n");
    out.push_str(&format!(
        "Median of {} samples per tool after one warm-up call on the synthetic fixture.\n\n",
        report.tool_latency_samples
    ));
    out.push_str("| Tool | Median ms (measured) |\n| --- | --- |\n");
    out.push_str(&format!(
        "| `tool_latency_ms.read` | {} |\n",
        report.tool_latency_ms.read
    ));
    out.push_str(&format!(
        "| `tool_latency_ms.search` | {} |\n",
        report.tool_latency_ms.search
    ));
    out.push_str(&format!(
        "| `tool_latency_ms.glob` | {} |\n\n",
        report.tool_latency_ms.glob
    ));

    out.push_str("### Parallel read overlap and cancellation\n\n");
    out.push_str("| Check | Result |\n| --- | --- |\n");
    out.push_str(&format!(
        "| batch size | {} |\n| max concurrent reads | {} |\n| batch elapsed ms | {} |\n| overlap passed | {} |\n| results ok | {} |\n| cancelled | {} |\n| aborted results | {} |\n| cancel latency ms | {} |\n| cancellation passed | {} |\n\n",
        report.parallel_reads.batch_size,
        report.parallel_reads.max_concurrent,
        report.parallel_reads.batch_elapsed_ms,
        report.parallel_reads.overlap_passed,
        report.parallel_reads.results_ok,
        report.parallel_reads.cancelled,
        report.parallel_reads.aborted_results,
        report.parallel_reads.cancel_latency_ms,
        report.parallel_reads.cancellation_passed
    ));

    out.push_str("### Fake-provider multi-tool turn\n\n");
    out.push_str(&format!(
        "Captured requests: {}; warm median turn latency: {} ms.\n\n",
        report.fake_provider_turn.requests, report.fake_provider_turn.total_ms
    ));

    out.push_str("## Estimated tokens (deterministic heuristic, not measured)\n\n");
    out.push_str(&format!(
        "These values are **estimated**, not measured, and are computed deterministically by \
         `{}` from the same captured request JSON. Do not compare them as measured tokenizer \
         counts.\n\n",
        report.estimated_tokens_method
    ));
    out.push_str("| Category | estimated_tokens (estimated) |\n| --- | --- |\n");
    out.push_str(&format!(
        "| `estimated_tokens.system_prompt` | {} |\n",
        report.estimated_tokens.system_prompt
    ));
    out.push_str(&format!(
        "| `estimated_tokens.tool_schemas` | {} |\n",
        report.estimated_tokens.tool_schemas
    ));
    out.push_str(&format!(
        "| `estimated_tokens.history` | {} |\n",
        report.estimated_tokens.history
    ));
    out.push_str(&format!(
        "| `estimated_tokens.tool_results` | {} |\n",
        report.estimated_tokens.tool_results
    ));
    out.push_str(&format!(
        "| `estimated_tokens.total` | {} |\n\n",
        report.estimated_tokens.total
    ));

    out.push_str("## Notes\n\n");
    for note in &report.notes {
        out.push_str(&format!("- {note}\n"));
    }
    out
}
