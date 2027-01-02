//! Real-PTY regression tests for preview-aware interactive approvals.
#![cfg(unix)]

mod support;

use std::fs;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::json;
use support::{FakeServer, ResponseSpec, done_line, finish_chunk, text_delta, tool_call_chunk};

const BIN: &str = env!("CARGO_BIN_EXE_xlr");

struct Sandbox {
    _dir: tempfile::TempDir,
    home: PathBuf,
    work: PathBuf,
    config: PathBuf,
}

impl Sandbox {
    fn new(base_url: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let work = dir.path().join("work");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&work).unwrap();
        let config = dir.path().join("test.env");
        fs::write(
            &config,
            format!(
                "OPENAI_BASE_URL={base_url}\nOPENAI_API_KEY=local-preview-key\nMODEL=test-model\nMAX_RETRIES=0\nSHOW_REASONING=0\n"
            ),
        )
        .unwrap();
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

struct Pty {
    master: libc::c_int,
    slave: libc::c_int,
    child: Child,
    output: Vec<u8>,
    cursor: usize,
}

impl Pty {
    fn spawn(sandbox: &Sandbox) -> Self {
        let mut master: libc::c_int = -1;
        let mut slave: libc::c_int = -1;
        #[cfg(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        ))]
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        #[cfg(not(any(
            target_vendor = "apple",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "dragonfly"
        )))]
        let rc = unsafe {
            libc::openpty(
                &mut master,
                &mut slave,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        assert_eq!(rc, 0, "openpty failed: {}", std::io::Error::last_os_error());
        let mut cmd = Command::new(BIN);
        cmd.current_dir(&sandbox.work)
            .env("HOME", &sandbox.home)
            .env("USERPROFILE", &sandbox.home)
            .env_remove("XLR_HOME")
            .env("NO_COLOR", "1")
            .args(["--config", sandbox.config_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let slave_fd = slave;
        let master_fd = master;
        unsafe {
            cmd.pre_exec(move || {
                libc::close(master_fd);
                if libc::dup2(slave_fd, 0) < 0
                    || libc::dup2(slave_fd, 1) < 0
                    || libc::dup2(slave_fd, 2) < 0
                {
                    return Err(std::io::Error::last_os_error());
                }
                if slave_fd > 2 {
                    libc::close(slave_fd);
                }
                Ok(())
            });
        }
        let child = cmd.spawn().expect("spawn xlr in PTY");
        let flags = unsafe { libc::fcntl(master, libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(master, libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        let mut pty = Self {
            master,
            slave,
            child,
            output: Vec::new(),
            cursor: 0,
        };
        assert!(
            pty.wait_for(b"> ", Duration::from_secs(5)),
            "prompt never appeared: {:?}",
            String::from_utf8_lossy(&pty.output)
        );
        pty
    }

    fn send(&self, bytes: &[u8]) {
        let mut offset = 0usize;
        while offset < bytes.len() {
            let written = unsafe {
                libc::write(
                    self.master,
                    bytes[offset..].as_ptr().cast(),
                    bytes.len() - offset,
                )
            };
            if written <= 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                panic!("pty write failed: {err}");
            }
            offset += written as usize;
        }
    }

    fn drain(&mut self) {
        let mut buffer = [0u8; 4096];
        loop {
            let count =
                unsafe { libc::read(self.master, buffer.as_mut_ptr().cast(), buffer.len()) };
            if count > 0 {
                self.output.extend_from_slice(&buffer[..count as usize]);
            } else if count == 0 {
                return;
            } else {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return;
                }
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return;
            }
        }
    }

    fn wait_for(&mut self, needle: &[u8], timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            self.drain();
            if let Some(position) = self.output[self.cursor..]
                .windows(needle.len())
                .position(|window| window == needle)
            {
                self.cursor += position + needle.len();
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            let mut pollfd = libc::pollfd {
                fd: self.master,
                events: libc::POLLIN,
                revents: 0,
            };
            let _ = unsafe { libc::poll(&mut pollfd, 1, 20) };
        }
    }

    fn expect(&mut self, needle: &[u8]) {
        assert!(
            self.wait_for(needle, Duration::from_secs(5)),
            "missing {:?}; tail={:?}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(&self.output[self.cursor.saturating_sub(500)..])
        );
    }

    fn wait_exit(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            self.drain();
            if let Some(status) = self.child.try_wait().expect("try_wait") {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                let _ = self.child.wait();
                panic!(
                    "xlr did not exit; output={:?}",
                    String::from_utf8_lossy(&self.output)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(status.success(), "exit={:?}", status.code());
    }

    fn text_since(&self, start: usize) -> String {
        String::from_utf8_lossy(&self.output[start..]).into_owned()
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        unsafe {
            libc::close(self.slave);
            libc::close(self.master);
        }
    }
}

fn tool_call(id: &str, name: &str, args: serde_json::Value) -> Vec<u8> {
    tool_call_chunk(id, name, &args.to_string(), 0)
}

fn final_turn(text: &str) -> ResponseSpec {
    ResponseSpec::sse(vec![text_delta(text), finish_chunk("stop"), done_line()])
}

#[test]
fn pty_previews_show_full_shell_and_file_diffs_and_write_reviewed_bytes() {
    let long_content: String = (0..140)
        .map(|index| format!("LONG_PREVIEW_LINE_{index:03}\n"))
        .collect::<String>()
        + "LONG_PREVIEW_TAIL_MARKER\n";
    let long_for_server = long_content.clone();
    let shell_command = format!(
        "echo {}        tail\n\techo DISTINGUISHING_SUFFIX_AFTER_SIXTY_CHARS_0123456789 \u{1b}[31mRED",
        "a".repeat(70)
    );
    let server = FakeServer::start(move |_req, index| match index {
        0 => ResponseSpec::sse(vec![
            tool_call("c_shell", "shell", json!({"command": shell_command})),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        1 => final_turn("shell turn done"),
        2 => ResponseSpec::sse(vec![
            tool_call(
                "c_new",
                "write",
                json!({"path": "preview-new.txt", "content": "alpha\nbeta\n"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        3 => final_turn("new done"),
        4 => ResponseSpec::sse(vec![
            tool_call(
                "c_overwrite",
                "write",
                json!({"path": "existing.txt", "content": "replacement\n"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        5 => final_turn("overwrite done"),
        6 => ResponseSpec::sse(vec![
            tool_call(
                "c_edit",
                "edit",
                json!({
                    "path": "multi.txt",
                    "edits": [
                        {"old_text": "line1\n", "new_text": "LINE_ONE\n"},
                        {"old_text": "line10\n", "new_text": "LINE_TEN\n"}
                    ]
                }),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        7 => final_turn("edit done"),
        8 => ResponseSpec::sse(vec![
            tool_call(
                "c_long",
                "write",
                json!({"path": "long.txt", "content": long_for_server}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        9 => final_turn("long done"),
        10 => ResponseSpec::sse(vec![
            tool_call(
                "c_deny",
                "write",
                json!({"path": "denied.txt", "content": "denied body"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        _ => final_turn("denied done"),
    });
    let sandbox = Sandbox::new(&server.base_url());
    fs::write(sandbox.work.join("existing.txt"), "old-line\n").unwrap();
    let multi_content: String = (0..12).map(|index| format!("line{index}\n")).collect();
    fs::write(sandbox.work.join("multi.txt"), &multi_content).unwrap();

    let mut pty = Pty::spawn(&sandbox);

    // Shell: full command after character 60 with preserved line boundaries/spacing, controls escaped.
    let shell_start = pty.cursor;
    pty.send(b"run shell\r");
    pty.expect(b"DISTINGUISHING_SUFFIX_AFTER_SIXTY_CHARS_0123456789");
    pty.expect(b"Allow shell:");
    pty.expect(b"[y/n/a]");
    let shell_output = pty.text_since(shell_start);
    assert!(shell_output.contains("        tail"), "{shell_output}");
    assert!(
        shell_output.contains("\r\n\techo DISTINGUISHING_SUFFIX"),
        "{shell_output}"
    );
    assert!(shell_output.contains("\\x1b[31mRED"), "{shell_output}");
    pty.send(b"n");
    pty.expect(b"shell turn done");
    pty.expect(b"> ");

    // New file create preview + exact bytes.
    pty.send(b"write new\r");
    pty.expect(b"file: preview-new.txt");
    pty.expect(b"status: create");
    pty.expect(b"+alpha");
    pty.expect(b"+beta");
    pty.expect(b"[y/n/a]");
    pty.send(b"y");
    pty.expect(b"new done");
    pty.expect(b"> ");
    assert_eq!(
        fs::read_to_string(sandbox.work.join("preview-new.txt")).unwrap(),
        "alpha\nbeta\n"
    );

    // Overwrite preview shows status and both sides of diff.
    pty.send(b"write overwrite\r");
    pty.expect(b"file: existing.txt");
    pty.expect(b"status: overwrite");
    pty.expect(b"-old-line");
    pty.expect(b"+replacement");
    pty.expect(b"[y/n/a]");
    pty.send(b"y");
    pty.expect(b"overwrite done");
    pty.expect(b"> ");
    assert_eq!(
        fs::read_to_string(sandbox.work.join("existing.txt")).unwrap(),
        "replacement\n"
    );

    // Distant multi-edit hunks.
    pty.send(b"edit multi\r");
    pty.expect(b"file: multi.txt");
    pty.expect(b"-line1");
    pty.expect(b"+LINE_ONE");
    pty.expect(b"-line10");
    pty.expect(b"+LINE_TEN");
    pty.expect(b"[y/n/a]");
    pty.send(b"y");
    pty.expect(b"edit done");
    pty.expect(b"> ");
    let expected_multi: String = (0..12)
        .map(|index| match index {
            1 => "LINE_ONE\n".to_string(),
            10 => "LINE_TEN\n".to_string(),
            _ => format!("line{index}\n"),
        })
        .collect();
    assert_eq!(
        fs::read_to_string(sandbox.work.join("multi.txt")).unwrap(),
        expected_multi
    );

    // Long preview is complete, not silently clipped.
    pty.send(b"write long\r");
    pty.expect(b"file: long.txt");
    pty.expect(b"LONG_PREVIEW_TAIL_MARKER");
    pty.expect(b"[y/n/a]");
    let output = String::from_utf8_lossy(&pty.output).into_owned();
    assert!(!output.contains("[diff truncated]"), "{output}");
    pty.send(b"y");
    pty.expect(b"long done");
    pty.expect(b"> ");
    assert_eq!(
        fs::read_to_string(sandbox.work.join("long.txt")).unwrap(),
        long_content
    );

    // Denial writes nothing.
    pty.send(b"deny write\r");
    pty.expect(b"file: denied.txt");
    pty.expect(b"[y/n/a]");
    pty.send(b"n");
    pty.expect(b"denied done");
    pty.expect(b"> ");
    assert!(!sandbox.work.join("denied.txt").exists());

    pty.send(b"/exit\r");
    pty.wait_exit();
}

#[test]
fn pty_changed_target_invalidates_approval_and_ctrl_c_denies() {
    let server = FakeServer::start(|_req, index| match index {
        0 => ResponseSpec::sse(vec![
            tool_call(
                "c_changed",
                "write",
                json!({"path": "changed.txt", "content": "proposed-new"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        1 => final_turn("changed turn done"),
        2 => ResponseSpec::sse(vec![
            tool_call(
                "c_ctrlc",
                "edit",
                json!({"path": "ctrlc.txt", "old_text": "alpha", "new_text": "beta"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        _ => final_turn("ctrlc done"),
    });
    let sandbox = Sandbox::new(&server.base_url());
    fs::write(sandbox.work.join("changed.txt"), "original\n").unwrap();
    fs::write(sandbox.work.join("ctrlc.txt"), "alpha\n").unwrap();
    let mut pty = Pty::spawn(&sandbox);

    pty.send(b"change target\r");
    pty.expect(b"file: changed.txt");
    pty.expect(b"-original");
    pty.expect(b"+proposed-new");
    pty.expect(b"[y/n/a]");
    // Mutate the target while approval is waiting.
    fs::write(sandbox.work.join("changed.txt"), "mutated\n").unwrap();
    pty.send(b"y");
    pty.expect(b"TARGET_CHANGED");
    pty.expect(b"-mutated");
    pty.expect(b"[y/n/a]");
    pty.send(b"n");
    pty.expect(b"changed turn done");
    pty.expect(b"> ");
    assert_eq!(
        fs::read_to_string(sandbox.work.join("changed.txt")).unwrap(),
        "mutated\n",
        "stale approval must not overwrite changed target"
    );

    pty.send(b"edit ctrlc\r");
    pty.expect(b"file: ctrlc.txt");
    pty.expect(b"[y/n/a]");
    pty.send(&[0x03]);
    pty.expect(b"ctrlc done");
    pty.expect(b"> ");
    assert_eq!(
        fs::read_to_string(sandbox.work.join("ctrlc.txt")).unwrap(),
        "alpha\n"
    );

    pty.send(b"/exit\r");
    pty.wait_exit();
}

#[test]
fn pty_restricted_and_plan_modes_show_no_preview_and_write_nothing() {
    // Restricted path: denied before any preview or write.
    let restricted_server = FakeServer::start(|_req, index| match index {
        0 => ResponseSpec::sse(vec![
            tool_call(
                "c_restricted",
                "write",
                json!({"path": "restricted/secret.txt", "content": "TOP_SECRET_WRITE_BODY"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        _ => final_turn("restricted done"),
    });
    let sandbox = Sandbox::new(&restricted_server.base_url());
    let privacy_dir = sandbox.work.join(".xlr");
    fs::create_dir_all(&privacy_dir).unwrap();
    fs::write(
        privacy_dir.join("privacy.json"),
        r#"{"version":1,"restrictedPaths":["restricted/**"]}"#,
    )
    .unwrap();
    fs::create_dir_all(sandbox.work.join("restricted")).unwrap();
    fs::write(
        sandbox.work.join("restricted/secret.txt"),
        "RESTRICTED_EXISTING_BODY\n",
    )
    .unwrap();
    let mut pty = Pty::spawn(&sandbox);
    let start = pty.cursor;
    pty.send(b"write restricted\r");
    pty.expect(b"PRIVACY_PROCESSING_DENIED");
    pty.expect(b"restricted done");
    pty.expect(b"> ");
    let output = pty.text_since(start);
    assert!(!output.contains("status:"), "{output}");
    assert!(!output.contains("Allow write:"), "{output}");
    assert!(!output.contains("TOP_SECRET_WRITE_BODY"), "{output}");
    assert!(!output.contains("RESTRICTED_EXISTING_BODY"), "{output}");
    assert_eq!(
        fs::read_to_string(sandbox.work.join("restricted/secret.txt")).unwrap(),
        "RESTRICTED_EXISTING_BODY\n"
    );
    pty.send(b"/exit\r");
    pty.wait_exit();

    // /plan blocks before preview or write.
    let plan_server = FakeServer::start(|_req, index| match index {
        0 => ResponseSpec::sse(vec![
            tool_call(
                "c_plan",
                "edit",
                json!({"path": "plan.txt", "old_text": "plan-old", "new_text": "plan-new"}),
            ),
            finish_chunk("tool_calls"),
            done_line(),
        ]),
        _ => final_turn("plan done"),
    });
    let plan_sandbox = Sandbox::new(&plan_server.base_url());
    fs::write(plan_sandbox.work.join("plan.txt"), "plan-old\n").unwrap();
    let mut pty = Pty::spawn(&plan_sandbox);
    pty.send(b"/plan on\r");
    pty.expect(b"plan mode: on (read-only)");
    pty.expect(b"> ");
    let start = pty.cursor;
    pty.send(b"edit plan\r");
    pty.expect(b"read-only /plan mode blocks mutating tool");
    pty.expect(b"plan done");
    pty.expect(b"> ");
    let output = pty.text_since(start);
    assert!(!output.contains("status:"), "{output}");
    assert!(!output.contains("Allow edit:"), "{output}");
    assert!(!output.contains("+plan-new"), "{output}");
    assert_eq!(
        fs::read_to_string(plan_sandbox.work.join("plan.txt")).unwrap(),
        "plan-old\n"
    );
    pty.send(b"/exit\r");
    pty.wait_exit();
}
