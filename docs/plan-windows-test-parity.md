# Windows test parity and consistent link/reparse-point defense

Coordinator sign-off: approved

## 1. Goal

Bring Windows test coverage in line with the POSIX suites for shell/process supervision and path guards, and make every filesystem link check treat Windows NTFS directory junctions (and unverifiable reparse points) consistently with the existing symlink trust boundaries. Keep one native binary, zero new dependencies, and unchanged Unix behavior.

## 2. Scope

In scope:

- One centralized link/reparse-point classifier in `xlr-runtime/src/guard.rs`, reused by path guards, privacy, MCP trust/config loading, skills, memory, and `glob`/`search` traversal.
- Windows shell and process-supervision test parity (PowerShell + Job Objects) in runtime unit tests, `tests/shell_env.rs`, and CLI E2E tests.
- Unprivileged Windows NTFS directory-junction tests (`cmd /C mklink /J`) for path guards, privacy, MCP trust roots, skills, memory, file tools, and CLI E2E/TUI.
- Documentation of the Windows link contract, test-parity matrix, compatibility impact, and legitimate POSIX-only exceptions.

Out of scope:

- ConPTY interactive terminal harnesses and Windows ACL permission suites.
- New dependencies, config/session/profile/trust format changes, or broad refactors.
- Replacing POSIX-only tests that require `termios`, `fork`/`setsid`, POSIX signals, or `mkfifo`; those remain documented exceptions.

## 3. Link / reparse-point contract on Windows

### 3.1 Classification

`guard.rs` exposes a crate-internal classifier over an entry's `symlink_metadata`:

- `LinkState::Regular`: not a link or reparse point.
- `LinkState::Link`: Unix symlink (`metadata.file_type().is_symlink()`); on Windows, either `is_symlink()` or a `FILE_ATTRIBUTE_REPARSE_POINT` (`0x0400`) whose target is readable via `std::fs::read_link(path)` (Rust std resolves NTFS directory junctions `IO_REPARSE_TAG_MOUNT_POINT` and symlinks).
- `LinkState::UnverifiedReparse`: Windows only; `FILE_ATTRIBUTE_REPARSE_POINT` is set but `read_link` fails (for example another reparse tag such as a cloud placeholder).

API:

- `pub(crate) fn link_state(path: &Path, metadata: &fs::Metadata) -> LinkState`
- `pub(crate) fn is_link_or_unverified_reparse(path: &Path, metadata: &fs::Metadata) -> bool`
- `pub(crate) fn is_link_or_unverified_reparse_path(path: &Path) -> bool` (convenience via `symlink_metadata`)

Unix keeps the exact existing `metadata.file_type().is_symlink()` behavior. A reparse point is never blindly equated to a symlink: junctions are treated as links only when `read_link` resolves them; other reparse tags are tracked separately.

### 3.2 Enforcement

- Strict no-follow security checks reject both `LinkState::Link` and `LinkState::UnverifiedReparse` (fail closed):
  - `guard::resolve_real_path` dangling-link check.
  - `guard::real_target_in_with_opts` `allowed_read_dirs` entry check (linked or unverified allowed roots are rejected).
  - `guard::reject_special_file`, `guard::capture_target_state`, `guard::replace_file`.
  - `privacy::read_policy_file` for the policy directory and policy file.
  - `mcp.rs` regular no-follow reads (`mcp.json`, `trusted.json`, `.xlr/mcp.json`, trust-hash files, project `.xlr` directory, trust-store writer/reader).
  - `skills.rs` skills root (both `.xlr` parent and `skills` directory) and skill entry/SKILL.md checks; project links are skipped, global links must resolve inside the root.
  - `memory.rs` memory directory/root link checks and index file escape checks (links must resolve inside the memory directory; unverified reparse points fail closed).
- Traversal skips linked and unverified entries:
  - `glob` and `search` walkers skip symlinks, junctions, and unverifiable reparse points (in addition to canonical containment and privacy checks).
- Links that resolve within existing trust boundaries (for example a symlink/junction inside the workspace to a non-restricted inside file, or a global skill link resolving inside the skills root) keep their existing semantics. Escaping links are rejected or skipped exactly like symlinks; links into `restrictedPaths` classify as restricted and are denied/skipped under privacy rules.
- On Unix all decisions remain exactly `metadata.file_type().is_symlink()`.

## 4. Shell and path-guard test parity matrix

| Area | POSIX existing coverage | Windows equivalent |
| --- | --- | --- |
| Shell arg validation | `empty_command_and_bad_timeout_are_errors` | Same test made cross-platform |
| Shell exit code | `runs_command_and_reports_exit_code` | PowerShell `Write-Output`/stderr/`exit 4` test |
| Shell timeout tree kill | `timeout_kills_grandchild_and_keeps_timeout_visible` | PowerShell grandchild + Job Object timeout test |
| Shell cancellation tree kill | `cancellation_kills_grandchild` | PowerShell grandchild + Job Object cancellation test |
| Shell long output clipping | `long_output_is_tail_biased_and_bounded` | PowerShell 5000-line tail-clipping test |
| Shell output-limit flood | `output_limit_stops_flood_and_reports_error` | PowerShell flood stopped at small byte limit |
| Shell child env secrets | `child_env_hides_provider_key` | PowerShell environment dump hides provider key |
| Shell integration hooks | `tests/shell_env.rs` bash function/options | Same integration test runs on Windows via PowerShell `$env:...` |
| CLI shell env E2E | `shell_env_hides_provider_secrets_end_to_end` | Cross-platform env dump (PowerShell on Windows) |
| CLI shell timeout E2E | `shell_timeout_kills_grandchild_tree_end_to_end` | Cross-platform grandchild command (PowerShell on Windows) |
| Guard link escape/dangling | `rejects_symlink_escape_and_dangling_symlink`, `replace_file_rejects_...` | Junction escape, dangling junction, protected config dir, allowed dir, special/state/replace rejection |
| Privacy policy root | `symlinked_policy_file_or_directory_fails_closed` | Policy directory as junction fails closed; workspace junction to restricted path classifies restricted |
| MCP project trust | trust hash/discovery fixtures | `.xlr` directory as junction excluded from trust hash and discovery; linked trust subdirectory skipped |
| Skills / memory | escaping skill symlink, memory index symlink escape | Skills root/project skill junction rejected; memory directory/index escape via junction rejected |
| Tools `glob`/`search` | escaping symlink skipped | Escaping junction skipped; privacy restricted junction skipped |
| Tools `read`/`edit`/`write`/`mod` | escaping symlinks denied, allowed-dir symlink rejected, restricted-file symlink denied | Junction escaping workspace denied, linked allowed dir rejected, restricted-file junction denied |
| CLI parity | `global-symlink-dir`, `l1_privacy_symlink_to_restricted_file_is_denied` | Windows `global-junction-dir` invalid-policy case and privacy junction denial in `e2e.rs`/`tui.rs` |

## 5. Explicit POSIX-only test exceptions

These remain POSIX-only because the fixture mechanism is inherently POSIX (or creating an equivalent needs privileges out of scope); behavior parity is covered by Windows junction tests where applicable:

- PTY/`termios`/POSIX signal tests in `crates/xlr-cli/tests/tui.rs` and `crates/xlr-cli/tests/p0_preview.rs`, and POSIX signal test cases in `crates/xlr-cli/tests/e2e.rs` (`sigint_cancels_shell_and_kills_grandchild_tree`, `sigterm_aborts_hung_stream_and_emits_result_event`, `l4_sigint_aborts_hung_mcp_call_and_kills_subprocess_tree`).
- Unix permission-mode assertions (`0o600`/`0o700`) in `crates/xlr-runtime/src/tools/write.rs` and `crates/xlr-runtime/src/session.rs`.
- `libc::mkfifo` special-file tests in `crates/xlr-runtime/src/tools/edit.rs` and `crates/xlr-runtime/src/tools/write.rs`.
- Symlink-creation-only cases that cannot be created unprivileged on Windows: `global-symlink-file` in CLI E2E/TUI tests, the `crates/xlr-runtime/src/config.rs` symlinked `.env` test, and the file-symlink assertions in `guard.rs`/`read.rs`/`write.rs`/`edit.rs`/`tools/mod.rs` that have Windows junction equivalents for directory links.
- ConPTY and Windows ACL suites are out of scope for this wave.

## 6. Compatibility impact notes

- No change on Unix: `metadata.file_type().is_symlink()` remains the sole link test.
- On Windows, NTFS directory junctions are now rejected/skipped exactly like symlinks at no-follow security boundaries. Existing symlink semantics inside allowed roots (workspace-internal links that resolve inside the workspace, global skill links inside the skills root, memory index links inside the memory directory) remain allowed.
- Windows reparse points that are neither symlinks nor `read_link`-resolvable junctions now fail closed at strict no-follow security checks. In particular, volume mount points and cloud-synced placeholder reparse points placed directly on a security root (`~/.xlr`, `<cwd>/.xlr`, memory/skills roots, an allowed read directory, policy/trust files or guard write targets) are rejected because target safety cannot be verified. Ordinary files and directories are unaffected.
- Digest/config/session/profile/trust formats are unchanged. No new dependencies are added.

## 7. Affected files

- `crates/xlr-runtime/src/guard.rs` (classifier, no-follow checks, Windows junction tests/test helper)
- `crates/xlr-runtime/src/privacy.rs`, `mcp.rs`, `skills.rs`, `memory.rs`
- `crates/xlr-runtime/src/tools/{glob,search,read,edit,write,mod,shell}.rs`
- `crates/xlr-runtime/tests/shell_env.rs`
- `crates/xlr-cli/tests/{support/mod.rs,e2e.rs,tui.rs}`
- `docs/plan-windows-test-parity.md`, `docs/evidence/README.md`
- `README.md`, `docs/architecture.md` only if behavior documentation needs a small sync (no architecture/roadmap/guide changes without owner approval)

## 8. L1–L4 test plan

- **L1 contract:** `shell_env.rs` cross-platform hook stripping; shell exit-code/empty-command tests; guard junction escape/dangling/protected config/allowed-dir; privacy junction policy root and restricted classification; MCP `.xlr` junction trust/discovery; skills/memory junction rejection; read/edit/write/glob/search junction behavior; CLI privacy junction denial.
- **L2 framing/format:** Windows tail-biased output clipping and output-limit error shape; PowerShell stderr/exit-code formatting; `shell_env_hides_provider_secrets_end_to_end` output assertions; CLI invalid-policy fail-closed output for junction root.
- **L3 errors/recovery:** timeout and cancellation killing spawned grandchild trees on Windows Job Objects; dangling junctions failing closed; unverified/could-not-resolve reparse paths denied at strict checks; `PRIVACY_PROCESSING_DENIED` without secret leakage or taint.
- **L4 real-world edges:** escaping junctions inside allowed read dirs, junction to restricted paths for `read`/`glob`/`search`, nested `.xlr/tools` junction ignored in trust hash, project skills root junction, memory root and project slug directory junction, CLI E2E/TUI Windows junction cases.

Verification: `cargo metadata --locked --format-version 1 > /dev/null`, `cargo fmt --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo build --locked --release`; CI must pass on Linux, macOS and Windows.
