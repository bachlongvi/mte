//! Regression tests for the five P0 fixes, added independently of the coordinator tests.

mod support;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};
use support::{FakeServer, ResponseSpec, done_line, finish_chunk, text_delta};

const BIN: &str = env!("CARGO_BIN_EXE_xlr");

struct Sandbox {
    _dir: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
    config: PathBuf,
}

impl Sandbox {
    fn new(base_url: &str, extra_config: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let work = dir.path().join("work");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();
        let config = dir.path().join("test.env");
        let mut lines = vec![
            format!("OPENAI_BASE_URL={base_url}"),
            "OPENAI_API_KEY=local-p0-regression-key".to_string(),
            "MODEL=test-model".to_string(),
            "MAX_RETRIES=0".to_string(),
            "SHOW_REASONING=0".to_string(),
        ];
        for line in extra_config {
            lines.push((*line).to_string());
        }
        fs::write(&config, lines.join("\n") + "\n").unwrap();
        Self {
            _dir: dir,
            home,
            work,
            config,
        }
    }

    fn config_str(&self) -> &str {
        self.config.to_str().unwrap()
    }
}

fn cli_command(sandbox: &Sandbox) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.current_dir(&sandbox.work)
        .env("HOME", &sandbox.home)
        .env("USERPROFILE", &sandbox.home)
        .env_remove("XLR_HOME")
        .env("NO_COLOR", "1");
    cmd
}

fn run_cli(sandbox: &Sandbox, args: &[&str], stdin: Option<&str>) -> Output {
    let mut cmd = cli_command(sandbox);
    cmd.args(args);
    if let Some(input) = stdin {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        {
            let mut handle = child.stdin.take().unwrap();
            handle.write_all(input.as_bytes()).unwrap();
        }
        child.wait_with_output().unwrap()
    } else {
        cmd.stdin(Stdio::null());
        cmd.output().unwrap()
    }
}

fn parse_ndjson(stdout: &str) -> Vec<Value> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str::<Value>(line).unwrap_or_else(|err| panic!("{line:?}: {err}"))
        })
        .collect()
}

fn result_event(events: &[Value]) -> &Value {
    events
        .iter()
        .find(|event| event["type"] == "result")
        .expect("result event")
}

fn jsonl_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("jsonl"))
        .collect();
    files.sort();
    files
}

#[test]
fn p0_interrupted_append_repairs_and_continues_twice_then_reopens_by_id() {
    let server = FakeServer::start(|_req, index| {
        let answer = format!("answer-{index}");
        ResponseSpec::sse(vec![text_delta(&answer), finish_chunk("stop"), done_line()])
    });
    let sandbox = Sandbox::new(&server.base_url(), &[]);
    let xlr_dir = sandbox.home.join(".xlr");
    let first = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "--json",
            "prompt one",
        ],
        None,
    );
    assert!(first.status.success(), "{first:?}");
    let first_events = parse_ndjson(&String::from_utf8_lossy(&first.stdout));
    assert_eq!(result_event(&first_events)["text"], "answer-0");
    let sessions = xlr_runtime::list_sessions(&sandbox.work, &xlr_dir).unwrap();
    assert_eq!(sessions.len(), 1);
    let id = sessions[0].id.clone();
    let path = sessions[0].path.clone();

    // Simulate an interrupted final append with a torn JSON object.
    {
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(br#"{"id":"interrupted","parentId":"x","ts":"#)
            .unwrap();
        file.flush().unwrap();
    }
    let torn = fs::read(&path).unwrap();

    let second = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "--json",
            "--continue",
            "prompt two",
        ],
        None,
    );
    assert!(
        second.status.success(),
        "exit={:?} stderr={}",
        second.status.code(),
        String::from_utf8_lossy(&second.stderr)
    );
    let second_events = parse_ndjson(&String::from_utf8_lossy(&second.stdout));
    assert_eq!(result_event(&second_events)["text"], "answer-1");
    let repaired = fs::read(&path).unwrap();
    assert!(!repaired.windows(torn.len()).any(|window| window == torn));

    let third = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "--json",
            "-c",
            "prompt three",
        ],
        None,
    );
    assert!(
        third.status.success(),
        "exit={:?} stderr={}",
        third.status.code(),
        String::from_utf8_lossy(&third.stderr)
    );
    let third_events = parse_ndjson(&String::from_utf8_lossy(&third.stdout));
    assert_eq!(result_event(&third_events)["text"], "answer-2");

    let fourth = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "--json",
            "--resume",
            &id,
            "prompt four",
        ],
        None,
    );
    assert!(
        fourth.status.success(),
        "exit={:?} stderr={}",
        fourth.status.code(),
        String::from_utf8_lossy(&fourth.stderr)
    );
    assert_eq!(server.request_count(), 4);

    let text = fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 9, "{text}");
    for line in &lines {
        serde_json::from_str::<Value>(line).unwrap_or_else(|err| panic!("{line:?}: {err}"));
    }
    let store = xlr_runtime::load_session(&path).unwrap();
    let messages: Vec<String> = store
        .active_messages()
        .iter()
        .map(|message| message.content_text().to_string())
        .collect();
    assert_eq!(
        messages,
        vec![
            "prompt one",
            "answer-0",
            "prompt two",
            "answer-1",
            "prompt three",
            "answer-2",
            "prompt four",
            "answer-3",
        ]
    );
    let messages = store.context().messages;
    assert_eq!(
        messages
            .iter()
            .filter(|message| message.content_text() == "prompt one")
            .count(),
        1
    );
    let cwd = fs::canonicalize(&sandbox.work).unwrap();
    let v2_dir = xlr_runtime::session_v2_dir(&cwd, &xlr_dir);
    assert_eq!(jsonl_files(&v2_dir).len(), 1);
}

#[test]
fn p0_session_create_failure_is_a_warning_and_keeps_the_turn_successful() {
    let server = FakeServer::start(|_req, _| {
        ResponseSpec::sse(vec![
            text_delta("visible answer"),
            finish_chunk("stop"),
            done_line(),
        ])
    });
    let sandbox = Sandbox::new(&server.base_url(), &[]);
    fs::create_dir_all(sandbox.home.join(".xlr")).unwrap();
    fs::write(sandbox.home.join(".xlr").join("sessions-v2"), "blocked").unwrap();

    let plain = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "secret prompt contents",
        ],
        None,
    );
    assert!(
        plain.status.success(),
        "exit={:?} stderr={}",
        plain.status.code(),
        String::from_utf8_lossy(&plain.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&plain.stdout), "visible answer\n");
    let stderr = String::from_utf8_lossy(&plain.stderr);
    assert!(stderr.contains("SESSION_SAVE_FAILED"), "{stderr}");
    assert!(stderr.contains("create"), "{stderr}");
    assert!(stderr.contains("/clear"), "{stderr}");
    assert!(!stderr.contains("secret prompt contents"), "{stderr}");
    assert_eq!(server.request_count(), 1);

    let json_output = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "--json",
            "secret prompt contents",
        ],
        None,
    );
    assert!(
        json_output.status.success(),
        "exit={:?} stderr={}",
        json_output.status.code(),
        String::from_utf8_lossy(&json_output.stderr)
    );
    assert!(json_output.stderr.is_empty());
    let events = parse_ndjson(&String::from_utf8_lossy(&json_output.stdout));
    let types: Vec<&str> = events
        .iter()
        .filter_map(|event| event["type"].as_str())
        .collect();
    assert_eq!(types, vec!["text", "warning", "result"], "{events:?}");
    let warning = &events[1];
    assert_eq!(warning["code"], "SESSION_SAVE_FAILED");
    assert_eq!(warning["operation"], "create");
    assert!(warning["hint"].as_str().unwrap().contains("/resume"));
    let warning_message = warning["message"].as_str().unwrap();
    assert!(warning_message.contains("SESSION_SAVE_FAILED"));
    assert!(warning_message.contains("create"));
    assert!(!warning_message.contains("secret prompt contents"));
    assert_eq!(result_event(&events)["ok"], true);
    assert_eq!(result_event(&events)["exitCode"], 0);
    assert_eq!(result_event(&events)["text"], "visible answer");
    assert_eq!(server.request_count(), 2);
}

#[test]
fn p0_intentional_skips_emit_no_session_warning() {
    let server = FakeServer::start(|_req, _| {
        ResponseSpec::sse(vec![
            text_delta("answer"),
            finish_chunk("stop"),
            done_line(),
        ])
    });
    let sandbox = Sandbox::new(&server.base_url(), &[]);
    let no_session = run_cli(
        &sandbox,
        &[
            "--config",
            sandbox.config_str(),
            "-p",
            "--json",
            "--no-session",
            "hello",
        ],
        None,
    );
    assert!(no_session.status.success());
    let events = parse_ndjson(&String::from_utf8_lossy(&no_session.stdout));
    assert!(
        !events.iter().any(|event| event["type"] == "warning"),
        "{events:?}"
    );
    assert!(no_session.stderr.is_empty());

    let failing = FakeServer::start(|_req, _| ResponseSpec::raw(500, "text/plain", "boom"));
    let failed_sandbox = Sandbox::new(&failing.base_url(), &[]);
    let unanswered = run_cli(
        &failed_sandbox,
        &[
            "--config",
            failed_sandbox.config_str(),
            "-p",
            "--json",
            "unanswered",
        ],
        None,
    );
    assert_eq!(unanswered.status.code(), Some(1));
    let events = parse_ndjson(&String::from_utf8_lossy(&unanswered.stdout));
    assert!(
        !events.iter().any(|event| event["type"] == "warning"),
        "{events:?}"
    );
}

#[test]
fn p0_interactive_save_suspends_until_clear_and_status_reports_it() {
    let server = FakeServer::start(|_req, index| {
        let answer = format!("interactive-{index}");
        ResponseSpec::sse(vec![text_delta(&answer), finish_chunk("stop"), done_line()])
    });
    let sandbox = Sandbox::new(&server.base_url(), &[]);
    fs::create_dir_all(sandbox.home.join(".xlr")).unwrap();
    fs::write(sandbox.home.join(".xlr").join("sessions-v2"), "blocked").unwrap();
    let input = "first\n/status\n/clear\nsecond\n/status\n/exit\n";
    let output = run_cli(&sandbox, &["--config", sandbox.config_str()], Some(input));
    assert!(
        output.status.success(),
        "exit={:?} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.matches("SESSION_SAVE_FAILED").count(),
        2,
        "one warning per attempted handle after failure or /clear: {stdout}"
    );
    assert_eq!(stdout.matches("saving suspended").count(), 2, "{stdout}");
    assert!(stdout.contains("interactive-0"), "{stdout}");
    assert!(stdout.contains("interactive-1"), "{stdout}");
    assert_eq!(server.request_count(), 2);
}

#[test]
fn p0_output_limit_precedence_switches_and_conflict_before_http() {
    let server = FakeServer::start(|req, _| {
        if req.path.ends_with("/messages") {
            ResponseSpec::sse(vec![
                support::data_line(json!({
                    "type": "message_start",
                    "message": {"usage": {"input_tokens": 1, "output_tokens": 0}}
                })),
                support::data_line(json!({
                    "type": "content_block_start",
                    "index": 0,
                    "content_block": {"type": "text", "text": ""}
                })),
                support::data_line(json!({
                    "type": "content_block_delta",
                    "index": 0,
                    "delta": {"type": "text_delta", "text": "anthropic ok"}
                })),
                support::data_line(json!({
                    "type": "content_block_stop",
                    "index": 0
                })),
                support::data_line(json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": "end_turn"}
                })),
                support::data_line(json!({"type": "message_stop"})),
            ])
        } else {
            ResponseSpec::sse(vec![
                text_delta("chat ok"),
                finish_chunk("stop"),
                done_line(),
            ])
        }
    });
    let sandbox = Sandbox::new(&server.base_url(), &[]);
    let xlr_home = sandbox.home.join(".xlr");
    fs::create_dir_all(&xlr_home).unwrap();
    let store = json!({
        "version": 1,
        "active": "p1",
        "providers": [
            {
                "name": "p1",
                "baseUrl": server.base_url(),
                "apiKey": "local-p1-key",
                "model": "m-base",
                "protocol": "chat-completions",
                "reasoningFormat": "openai",
                "maxOutputTokens": 4096,
                "models": {"m-small": {"maxOutputTokens": 1024}}
            },
            {
                "name": "p2",
                "baseUrl": server.base_url(),
                "apiKey": "local-p2-key",
                "model": "claude-test",
                "protocol": "anthropic",
                "reasoningFormat": "openai",
                "maxOutputTokens": 2048
            },
            {
                "name": "p3",
                "baseUrl": server.base_url(),
                "apiKey": "local-p3-key",
                "model": "unknown-local-model",
                "protocol": "chat-completions",
                "reasoningFormat": "openai"
            },
            {
                "name": "conflict",
                "baseUrl": server.base_url(),
                "apiKey": "local-conflict-key",
                "model": "m-base",
                "protocol": "chat-completions",
                "reasoningFormat": "openai",
                "maxOutputTokens": 1024,
                "extraBody": {"max_tokens": 2048}
            }
        ]
    });
    fs::write(
        xlr_home.join("providers.json"),
        serde_json::to_string_pretty(&store).unwrap(),
    )
    .unwrap();

    let input = [
        "base prompt",
        "/model m-small",
        "small prompt",
        "/model unknown-local-model",
        "unknown prompt",
        "/provider p2",
        "provider prompt",
        "/exit",
    ]
    .join("\n")
        + "\n";
    let output = run_cli(&sandbox, &["--profile", "p1"], Some(input.as_str()));
    assert!(
        output.status.success(),
        "exit={:?} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 4, "{:?}", requests.len());
    assert_eq!(requests[0].body["model"], "m-base");
    assert_eq!(requests[0].body["max_tokens"], 4096);
    assert_eq!(requests[1].body["model"], "m-small");
    assert_eq!(requests[1].body["max_tokens"], 1024);
    assert_eq!(requests[2].body["model"], "unknown-local-model");
    assert_eq!(requests[2].body["max_tokens"], 4096);
    assert_eq!(requests[3].path, "/v1/messages");
    assert_eq!(requests[3].body["model"], "claude-test");
    assert_eq!(requests[3].body["max_tokens"], 2048);

    let unknown_profile = run_cli(&sandbox, &["--profile", "p3", "-p", "unknown prompt"], None);
    assert!(unknown_profile.status.success(), "{unknown_profile:?}");
    let requests = server.requests();
    assert_eq!(requests.len(), 5);
    assert_eq!(requests[4].body["max_tokens"], 64000);

    let conflict = run_cli(
        &sandbox,
        &["--profile", "conflict", "-p", "--json", "conflict prompt"],
        None,
    );
    assert_eq!(conflict.status.code(), Some(1));
    let events = parse_ndjson(&String::from_utf8_lossy(&conflict.stdout));
    assert!(
        events.iter().any(|event| {
            event["type"] == "error"
                && event["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("OUTPUT_LIMIT_CONFLICT")
        }),
        "{events:?}"
    );
    assert_eq!(result_event(&events)["exitCode"], 1);
    assert_eq!(
        server.request_count(),
        5,
        "conflicting extras must be rejected before any HTTP request"
    );
}
