//! Regression tests for the five P0 fixes, added independently of the coordinator tests.

mod support;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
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
