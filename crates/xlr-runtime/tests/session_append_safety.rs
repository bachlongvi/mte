//! Regression tests for safe v2 session JSONL append recovery after an interrupted write.

use std::fs;
use std::path::PathBuf;

use xlr_core::Message;
use xlr_runtime::{
    SessionError, SessionStorage, create_session, inspect_session, list_sessions, load_session,
    session_v2_dir,
};

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let xlr_dir = dir.path().join("xlr");
    let cwd = dir.path().join("work");
    fs::create_dir_all(&xlr_dir).unwrap();
    fs::create_dir_all(&cwd).unwrap();
    (dir, cwd, xlr_dir)
}

fn append_raw(path: &std::path::Path, bytes: &[u8]) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(bytes).unwrap();
    file.flush().unwrap();
}

fn add_turn(store: &mut xlr_runtime::SessionStore, prompt: &str, answer: &str) {
    store.append_message(Message::user(prompt), None).unwrap();
    store
        .append_message(
            Message::assistant(Some(answer.to_string()), Vec::new()),
            None,
        )
        .unwrap();
}

#[test]
fn clean_eof_and_missing_newline_append_without_losing_records() {
    let (_dir, cwd, xlr_dir) = setup();
    let mut store = create_session(&cwd, "m", &xlr_dir).unwrap();
    add_turn(&mut store, "one", "answer one");
    let path = store.path().to_path_buf();
    let before = fs::read(&path).unwrap();
    assert!(before.ends_with(b"\n"));

    // Clean EOF: append works and preserves every prior byte.
    let mut loaded = load_session(&path).unwrap();
    add_turn(&mut loaded, "two", "answer two");
    let after = fs::read(&path).unwrap();
    assert!(after.starts_with(&before));
    assert_eq!(
        after
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .count(),
        5
    );

    // A complete valid record that lost its trailing newline gets one added.
    let mut text = fs::read_to_string(&path).unwrap();
    assert!(text.ends_with('\n'));
    text.pop();
    fs::write(&path, &text).unwrap();
    let complete_without_newline = fs::read(&path).unwrap();
    let loaded = load_session(&path).unwrap();
    assert_eq!(loaded.entries().len(), 5);
    let mut loaded = loaded;
    add_turn(&mut loaded, "three", "answer three");
    let repaired = fs::read(&path).unwrap();
    assert!(repaired.starts_with(&complete_without_newline));
    assert!(
        repaired[complete_without_newline.len()..].starts_with(b"\n"),
        "missing newline must be restored before the new record"
    );
    let reloaded = load_session(&path).unwrap();
    assert_eq!(reloaded.entries().len(), 7);
    for line in fs::read_to_string(&path).unwrap().lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}

#[test]
fn torn_json_tail_is_removed_only_after_a_valid_prefix() {
    let (_dir, cwd, xlr_dir) = setup();
    let mut store = create_session(&cwd, "m", &xlr_dir).unwrap();
    add_turn(&mut store, "first", "first answer");
    let path = store.path().to_path_buf();
    let valid_prefix = fs::read(&path).unwrap();
    let torn = br#"{"id":"half","parentId":"partial"#;
    append_raw(&path, torn);

    let before_inspect = fs::read(&path).unwrap();
    // Listing, inspecting and loading never modify the damaged file.
    assert_eq!(list_sessions(&cwd, &xlr_dir).unwrap().len(), 1);
    assert_eq!(inspect_session(&path).unwrap().message_count, 2);
    let mut loaded = load_session(&path).unwrap();
    assert_eq!(loaded.entries().len(), 3);
    assert_eq!(fs::read(&path).unwrap(), before_inspect);

    add_turn(&mut loaded, "second", "second answer");
    let after = fs::read(&path).unwrap();
    assert!(after.starts_with(&valid_prefix));
    assert!(!after.windows(torn.len()).any(|window| window == torn));
    let reloaded = load_session(&path).unwrap();
    assert_eq!(reloaded.entries().len(), 5);
    for line in fs::read_to_string(&path).unwrap().lines() {
        serde_json::from_str::<serde_json::Value>(line).unwrap();
    }
}

#[test]
fn torn_utf8_tail_is_tolerated_on_load_and_removed_before_append() {
    let (_dir, cwd, xlr_dir) = setup();
    let mut store = create_session(&cwd, "m", &xlr_dir).unwrap();
    add_turn(&mut store, "utf8", "answer");
    let path = store.path().to_path_buf();
    let valid_prefix = fs::read(&path).unwrap();
    // Split a three-byte UTF-8 sequence at the end of the file (no newline terminator).
    append_raw(&path, &[b'{', b'"', 0xE2, 0x82]);

    let before = fs::read(&path).unwrap();
    assert_eq!(list_sessions(&cwd, &xlr_dir).unwrap().len(), 1);
    let mut loaded = load_session(&path).unwrap();
    assert_eq!(loaded.entries().len(), 3);
    assert_eq!(fs::read(&path).unwrap(), before);

    add_turn(&mut loaded, "next", "next answer");
    let after = fs::read(&path).unwrap();
    assert!(after.starts_with(&valid_prefix));
    assert!(!after.ends_with(&[0xE2, 0x82]));
    assert_eq!(load_session(&path).unwrap().entries().len(), 5);
}

#[test]
fn malformed_interior_and_bad_header_are_never_repaired() {
    let (_dir, cwd, xlr_dir) = setup();
    let mut store = create_session(&cwd, "m", &xlr_dir).unwrap();
    add_turn(&mut store, "q", "a");
    let path = store.path().to_path_buf();
    let original = fs::read_to_string(&path).unwrap();

    let bad_interior = format!("{original}{{broken\n{{\"id\":\"later\"}}\n");
    fs::write(&path, &bad_interior).unwrap();
    assert!(matches!(load_session(&path), Err(SessionError::Invalid(_))));
    assert_eq!(fs::read_to_string(&path).unwrap(), bad_interior);
    assert!(list_sessions(&cwd, &xlr_dir).unwrap().is_empty());

    let bad_header = format!("{{bad\n{original}");
    fs::write(&path, &bad_header).unwrap();
    assert!(load_session(&path).is_err());
    assert_eq!(fs::read_to_string(&path).unwrap(), bad_header);
}

#[test]
fn changed_file_refuses_stale_append_with_append_unsafe() {
    let (_dir, cwd, xlr_dir) = setup();
    let mut store = create_session(&cwd, "m", &xlr_dir).unwrap();
    add_turn(&mut store, "seed", "seed answer");
    let path = store.path().to_path_buf();
    let mut loaded = load_session(&path).unwrap();

    // Another writer modifies the file after our load: this handle is now stale.
    let original = fs::read(&path).unwrap();
    append_raw(&path, b"{\"note\":\"changed\"}\n");
    let changed = fs::read(&path).unwrap();
    let err = loaded
        .append_message(Message::user("stale"), None)
        .unwrap_err();
    assert!(matches!(err, SessionError::AppendUnsafe(_)), "{err}");
    assert!(err.to_string().contains("SESSION_APPEND_UNSAFE"), "{err}");
    assert_eq!(fs::read(&path).unwrap(), changed);
    assert_ne!(original, changed);
}

#[test]
fn read_only_and_frozen_handles_never_modify_files() {
    let (_dir, cwd, xlr_dir) = setup();
    let mut store = create_session(&cwd, "m", &xlr_dir).unwrap();
    add_turn(&mut store, "frozen", "answer");
    let path = store.path().to_path_buf();
    append_raw(&path, b"{\"truncated\":");
    let before = fs::read(&path).unwrap();
    store.freeze_persistence();
    let err = store.append_message(Message::user("no"), None).unwrap_err();
    assert!(matches!(err, SessionError::PersistenceFrozen), "{err}");
    assert_eq!(fs::read(&path).unwrap(), before);

    // Legacy files load read-only and never get repaired.
    let legacy_dir = xlr_runtime::legacy_session_dir(&cwd, &xlr_dir);
    fs::create_dir_all(&legacy_dir).unwrap();
    let legacy_path = legacy_dir.join("20260101-000000_legacy.jsonl");
    let header = format!(
        "{}\n",
        serde_json::json!({
            "id": "legacy0000000001",
            "parentId": null,
            "ts": "2026-01-01T00:00:00.000Z",
            "type": "session",
            "version": 1,
            "cwd": cwd.to_string_lossy(),
            "model": "m"
        })
    );
    let legacy_bytes = format!("{header}{{\"id\":\"torn\"").into_bytes();
    fs::write(&legacy_path, &legacy_bytes).unwrap();
    let mut legacy = load_session(&legacy_path).unwrap();
    assert_eq!(legacy.summary().storage, SessionStorage::Legacy);
    let err = legacy
        .append_message(Message::user("nope"), None)
        .unwrap_err();
    assert!(matches!(err, SessionError::LegacyReadOnly(_)), "{err}");
    assert_eq!(fs::read(&legacy_path).unwrap(), legacy_bytes);
    let _ = session_v2_dir(&cwd, &xlr_dir);
}
