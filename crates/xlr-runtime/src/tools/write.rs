//! `write` tool: create or fully overwrite a file inside the working directory.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use xlr_core::ToolSchema;

use crate::guard::{capture_target_state, real_target_in, replace_file, validate_target_state};
use crate::tools::{PreparedFileMutation, str_arg};

pub fn schema() -> ToolSchema {
    ToolSchema {
        name: "write".to_string(),
        description: "Create or fully overwrite a file inside the working directory. Missing parent directories are created.".to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "File path, relative to the working directory"},
                "content": {"type": "string", "description": "Complete new file content"}
            },
            "required": ["path", "content"]
        }),
    }
}

pub(crate) fn validate_args(args: &Value) -> Result<(), String> {
    let _ = str_arg(args, "path")?;
    let _ = str_arg(args, "content")?;
    Ok(())
}

fn prepare_write_inner(
    cwd: &Path,
    protected_paths: &[PathBuf],
    args: &Value,
    require_preview: bool,
) -> Result<PreparedFileMutation, String> {
    let path = str_arg(args, "path")?;
    let content = str_arg(args, "content")?;
    let real = real_target_in(cwd, &path, protected_paths)?;
    let (original_bytes, original) = capture_target_state(&real, &path)?;
    let action = if original.exists {
        "overwrite"
    } else {
        "create"
    };
    let preview_diff = match original_bytes {
        Some(bytes) => match String::from_utf8(bytes) {
            Ok(old_text) => crate::tools::edit::unified_diff_unbounded(&path, &old_text, &content),
            Err(_) if require_preview => {
                return Err(format!(
                    "existing file {path} is not UTF-8 text; cannot display a safe preview"
                ));
            }
            Err(_) => String::new(),
        },
        None => crate::tools::edit::unified_diff_unbounded(&path, "", &content),
    };
    let result = format!("wrote {} bytes to {path}", content.len());
    Ok(PreparedFileMutation {
        tool: "write",
        display_path: path,
        real_path: real,
        original,
        new_bytes: content.into_bytes(),
        action,
        preview_diff,
        result,
    })
}

pub(crate) fn prepare_write(
    cwd: &Path,
    protected_paths: &[PathBuf],
    args: &Value,
) -> Result<PreparedFileMutation, String> {
    prepare_write_inner(cwd, protected_paths, args, true)
}

pub fn run_write(cwd: &Path, protected_paths: &[PathBuf], args: &Value) -> Result<String, String> {
    let prepared = prepare_write_inner(cwd, protected_paths, args, false)?;
    let rechecked = real_target_in(cwd, &prepared.display_path, protected_paths)?;
    if rechecked != prepared.real_path {
        return Err(format!(
            "{}: the target changed during the write; nothing was written",
            prepared.display_path
        ));
    }
    validate_target_state(
        &prepared.real_path,
        &prepared.display_path,
        &prepared.original,
    )?;
    let written = replace_file(&prepared.real_path, &prepared.new_bytes)?;
    Ok(format!(
        "wrote {written} bytes to {}",
        prepared.display_path
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn setup() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        fs::create_dir_all(&cwd).unwrap();
        (dir, cwd)
    }

    #[test]
    fn schema_has_path_and_content_required() {
        let schema = schema();
        assert_eq!(schema.name, "write");
        assert_eq!(schema.parameters["required"], json!(["path", "content"]));
    }

    #[test]
    fn writes_new_file_creates_parents_and_overwrites() {
        let (_dir, cwd) = setup();
        let out = run_write(
            &cwd,
            &[],
            &json!({"path": "nested/dir/note.txt", "content": "hello"}),
        )
        .unwrap();
        assert_eq!(out, "wrote 5 bytes to nested/dir/note.txt");
        assert_eq!(
            fs::read_to_string(cwd.join("nested/dir/note.txt")).unwrap(),
            "hello"
        );
        let out = run_write(
            &cwd,
            &[],
            &json!({"path": "nested/dir/note.txt", "content": "longer content"}),
        )
        .unwrap();
        assert!(out.contains("14 bytes"));
        assert_eq!(
            fs::read_to_string(cwd.join("nested/dir/note.txt")).unwrap(),
            "longer content"
        );
    }

    #[test]
    fn preview_diff_distinguishes_crlf_lf_and_trailing_newlines() {
        let (_dir, cwd) = setup();

        fs::write(cwd.join("file.txt"), "hello\r\n").unwrap();
        let crlf_to_lf = prepare_write(
            &cwd,
            &[],
            &json!({"path": "file.txt", "content": "hello\n"}),
        )
        .unwrap();
        assert!(
            !crlf_to_lf.preview_diff.is_empty(),
            "{:?}",
            crlf_to_lf.preview_diff
        );
        assert!(
            crlf_to_lf.preview_diff.contains("-hello\r\n"),
            "{:?}",
            crlf_to_lf.preview_diff
        );
        assert!(
            crlf_to_lf.preview_diff.contains("+hello\n"),
            "{:?}",
            crlf_to_lf.preview_diff
        );

        fs::write(cwd.join("file.txt"), "hello\n").unwrap();
        let lf_to_crlf = prepare_write(
            &cwd,
            &[],
            &json!({"path": "file.txt", "content": "hello\r\n"}),
        )
        .unwrap();
        assert!(
            !lf_to_crlf.preview_diff.is_empty(),
            "{:?}",
            lf_to_crlf.preview_diff
        );
        assert!(
            lf_to_crlf.preview_diff.contains("-hello\n"),
            "{:?}",
            lf_to_crlf.preview_diff
        );
        assert!(
            lf_to_crlf.preview_diff.contains("+hello\r\n"),
            "{:?}",
            lf_to_crlf.preview_diff
        );

        fs::write(cwd.join("file.txt"), "hello").unwrap();
        let add_newline = prepare_write(
            &cwd,
            &[],
            &json!({"path": "file.txt", "content": "hello\n"}),
        )
        .unwrap();
        assert!(
            add_newline
                .preview_diff
                .contains("-hello\n\\ No newline at end of file\n"),
            "{:?}",
            add_newline.preview_diff
        );
        assert!(
            add_newline.preview_diff.contains("+hello\n"),
            "{:?}",
            add_newline.preview_diff
        );

        fs::write(cwd.join("file.txt"), "hello\n").unwrap();
        let remove_newline =
            prepare_write(&cwd, &[], &json!({"path": "file.txt", "content": "hello"})).unwrap();
        assert!(
            remove_newline.preview_diff.contains("-hello\n"),
            "{:?}",
            remove_newline.preview_diff
        );
        assert!(
            remove_newline
                .preview_diff
                .contains("+hello\n\\ No newline at end of file\n"),
            "{:?}",
            remove_newline.preview_diff
        );
    }

    #[test]
    fn rejects_protected_and_escaping_paths() {
        let (_dir, cwd) = setup();
        for name in [".env", ".env.local", "providers.json", "trusted.json"] {
            let err = run_write(&cwd, &[], &json!({"path": name, "content": "x"})).unwrap_err();
            assert!(err.contains("protected"), "{name}: {err}");
        }
        let err = run_write(
            &cwd,
            &[],
            &json!({"path": "../outside.txt", "content": "x"}),
        )
        .unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");
    }

    #[cfg(unix)]
    #[test]
    fn preserves_existing_mode_without_special_bits_and_refuses_symlinks() {
        use std::os::unix::fs::PermissionsExt;
        let (dir, cwd) = setup();
        let file = cwd.join("script.sh");
        fs::write(&file, "old").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o6751)).unwrap();
        run_write(&cwd, &[], &json!({"path": "script.sh", "content": "new"})).unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o751, "special bits must be dropped, mode={mode:o}");

        let outside = dir.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        std::os::unix::fs::symlink(&outside, cwd.join("escape.txt")).unwrap();
        let err = run_write(&cwd, &[], &json!({"path": "escape.txt", "content": "x"})).unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");
        assert_eq!(fs::read_to_string(&outside).unwrap(), "outside");
    }

    #[cfg(windows)]
    #[test]
    fn refuses_escaping_junction() {
        use crate::guard::test_support::junction;
        let (dir, cwd) = setup();
        let outside_dir = dir.path().join("outside-dir");
        fs::create_dir_all(&outside_dir).unwrap();
        fs::write(outside_dir.join("outside.txt"), "outside").unwrap();
        junction(&cwd.join("linkdir"), &outside_dir);
        let err = run_write(
            &cwd,
            &[],
            &json!({"path": "linkdir/outside.txt", "content": "x"}),
        )
        .unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");
        assert_eq!(
            fs::read_to_string(outside_dir.join("outside.txt")).unwrap(),
            "outside"
        );
    }

    #[cfg(unix)]
    #[test]
    fn refuses_fifo_without_reading_or_writing_it() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let (_dir, cwd) = setup();
        let fifo = cwd.join("pipe");
        let c_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
        let err = run_write(&cwd, &[], &json!({"path": "pipe", "content": "x"})).unwrap_err();
        assert!(err.contains("special device or IPC node"), "{err}");
        assert!(err.contains("pipe"), "{err}");
    }
}
