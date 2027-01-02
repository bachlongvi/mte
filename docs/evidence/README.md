# Review evidence

Publish Pass evidence for the **exact PR head**, as required by the [review workflow](../review-workflow.md#merge-gate). A new push invalidates older evidence. Use an immutable artifact linked from the PR, or a file keyed by PR and tested SHA.

Include:

- **Process audit:** signed-off plan, scope check, isolated review worktree and SHA, no unauthorized changes to coordinator tests, passing holdouts, and no unresolved blockers.
- **Automated checks:** what L1–L4 and the holdouts verify; full logs from three consecutive `cargo test --locked --workspace` runs, holdouts, Cargo metadata, rustfmt, Clippy, and exact-head CI. Inspect logs for skips, warnings, stderr errors, and flakes. Include test/CI screenshots, pass/fail counts and timings, and the mutation table identifying the test that caught each non-equivalent mutant.
- **Hands-on product verification:** attach the terminal transcript, screenshot, or recording. Record the OS, release build and launch commands, user inputs, expected and observed results, and pass/fail for each scenario. Test the actual release binary through the affected CLI/TUI flow using a disposable project and local fake provider. Redact secrets.

The [v1 evidence index](https://github.com/bachlongvi/xlr/blob/01ab26dadf98aa7c82cca9310161edc382f0b703/docs/evidence/README.md) and [PR #107 Windows baseline](https://github.com/bachlongvi/xlr/blob/01ab26dadf98aa7c82cca9310161edc382f0b703/docs/evidence/pr-107-windows-mcp-baseline.md) are historical records, not evidence of current Rust behavior.

## Windows link / reparse-point behavior

On Unix, link checks remain exactly `metadata.file_type().is_symlink()`. On Windows, symlinks and reparse points readable with `read_link` (including NTFS directory junctions) are treated as links under the existing symlink trust boundaries; reparse points whose target cannot be read fail closed at strict no-follow checks. Compatibility impact: volume mount points and cloud-synced placeholder reparse points placed directly on a security root (`~/.xlr`, `<cwd>/.xlr`, memory/skills roots, allowed read directories, policy/trust files, or guard write targets) are rejected. Ordinary files and directories are unaffected.

## Platform-specific test exceptions (Windows)

The following tests intentionally remain POSIX-only; Windows junction tests cover the path-boundary behavior elsewhere. ConPTY and Windows ACL suites remain out of scope for this wave.

- PTY/`termios`/POSIX signal tests in `crates/xlr-cli/tests/tui.rs` and `crates/xlr-cli/tests/p0_preview.rs`, plus POSIX signal cases in `crates/xlr-cli/tests/e2e.rs`.
- Unix `0o600`/`0o700` permission-mode assertions in `crates/xlr-runtime/src/tools/write.rs` and `crates/xlr-runtime/src/session.rs`.
- `libc::mkfifo` special-file tests in `crates/xlr-runtime/src/tools/edit.rs` and `crates/xlr-runtime/src/tools/write.rs`.
- Symlink-creation-only fixtures where Windows requires elevated privilege or junction behavior is covered separately: `global-symlink-file` in CLI E2E/TUI tests, the `crates/xlr-runtime/src/config.rs` symlinked-`.env` test, and file-symlink assertions in `guard.rs`/`read.rs`/`write.rs`/`edit.rs`/`tools/mod.rs` that have Windows junction equivalents.
