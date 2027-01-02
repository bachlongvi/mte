# GitHub Releases packaging, Apple Silicon CI, and v0.3.0 dry-run

**Status:** Implemented on this PR (pending coordinator review and merge gate). Baseline: `d631d16`. Follow the [review workflow](review-workflow.md) and [architecture](architecture.md). This PR is a dry run: keep `Cargo.toml` and `Cargo.lock` at `0.2.0`, create or push no git tag, publish no GitHub Release, and add no npm wrapper. Release publication remains behind the owner gates in [release-audit-v0.3.0.md](release-audit-v0.3.0.md).

## Goal

Add Apple Silicon macOS coverage to PR CI (hard-gated `aarch64-apple-darwin` cross-check inside `ci-gate` plus an advisory native `macos-15` job) and add a manual, dry-run GitHub Releases packaging workflow that strictly builds and verifies all four native targets, produces per-archive SHA-256 checksums and a unified `SHA256SUMS.txt`, runs a clean-install smoke test from each packaged archive, and optionally generates build provenance attestations inside a tightly scoped trusted job.

## Scope

- **In scope**
  - Plan and readiness audit documents.
  - Apple Silicon (`aarch64-apple-darwin`) coverage in `.github/workflows/ci.yml` alongside Linux x86_64, macOS Intel x86_64, and Windows x86_64.
  - Manual `workflow_dispatch`-only dry-run release workflow `.github/workflows/release.yml`.
  - Cross-platform clean-install smoke checker at `.github/scripts/release_smoke.py` with zero extra packages.
  - `v0.3.0` readiness and `CHANGELOG.md` audit at `docs/release-audit-v0.3.0.md` with draft notes inside the audit only.
- **Out of scope**
  - Bumping `Cargo.toml`/`Cargo.lock` from `0.2.0` to `0.3.0`.
  - Creating or pushing any tag (`v0.2.0`, `v0.3.0`, or dry-run labels) or publishing a GitHub Release.
  - Code signing, Apple notarization, or Windows Authenticode signing.
  - npm packaging or wrapper scripts.
  - Changes to `AGENTS.md`, `docs/architecture.md`, `docs/roadmap.md`, or CLI/runtime behavior.

## Four-target build matrix

`release.yml` strictly requires native builds and clean-install smoke checks across all four targets (no cross-compilation for shipped binaries). In `ci.yml`, the required `test` gate covers Linux x86_64, Windows x86_64, and macOS 15 Intel x86_64 plus a required `cargo check --locked --workspace --all-targets --target aarch64-apple-darwin` cross-check, while a separate `test-macos-arm64` job runs native Apple Silicon tests on `macos-15` in advisory mode (`continue-on-error: true`, outside `ci-gate`) so intermittent GitHub Actions macOS arm64 runner queue-capacity drops do not block unrelated PRs.

| Target triple | Runner label | Archive format | PR CI (`ci.yml`) | Release (`release.yml`) |
| --- | --- | --- | --- | --- |
| `x86_64-unknown-linux-gnu` | `ubuntu-latest` | `.tar.gz` | Required (`ci-gate`) | Required native |
| `x86_64-pc-windows-msvc` | `windows-latest` | `.zip` | Required (`ci-gate`) | Required native |
| `x86_64-apple-darwin` | `macos-15-intel` | `.tar.gz` | Required (`ci-gate`) | Required native |
| `aarch64-apple-darwin` | `macos-15` | `.tar.gz` | Required cross-check on `macos-15-intel` + advisory native `test-macos-arm64` | Required native |

Top-level `permissions: {}` and per-job `permissions: { contents: read }` remain unchanged.

## Apple Silicon macOS runner choice and verification

- **Chosen label: `macos-15`** for `aarch64-apple-darwin`. GitHub's standard GitHub-hosted runner reference lists macOS arm64 standard runners as `macos-latest`, `macos-15`, `macos-26`, and `xcode-27` (3 vCPU M1, 7 GB RAM, 14 GB SSD), while macOS Intel standard runners are `macos-15-intel` and `macos-26-intel`. The `actions/runner-images` README table likewise maps the `macOS 15 Arm64` image to `macos-15` / `macos-15-xlarge`, and the `macOS 15` x64 image to `macos-15-intel` / `macos-15-large`.
- **Verified current and supported:** `macos-15` is the GA Apple Silicon label matching the existing pinned Intel label `macos-15-intel` in `ci.yml`. Verified against the GitHub-hosted runners reference (`docs.github.com/en/actions/reference/runners/github-hosted-runners`) and `actions/runner-images` (`README.md`, macOS 15 Arm64 image table).
- **Labels avoided:** `macos-latest` moves with new major OS releases; `macos-13` is retired; `macos-14` is in retirement/deprecated status. The Intel `macos-15-intel` label is GitHub's last x86_64 macOS image and is currently supported through Fall 2027, so the packaging matrix should be revisited before then.
- **Rationale:** Pin the explicit major OS and architecture labels so CI and release packaging cannot silently drift between x86_64 and arm64, and keep both macOS architectures covered.

## Packaging format and `SHA256SUMS.txt`

- **Trigger:** `release.yml` runs only on `workflow_dispatch`. Inputs are `version_label` (string, default `v0.3.0-dry-run`) and `attest` (boolean, default `true`). There is no `push: tags` trigger, no tag creation, and no `gh release` or release-creation step.
- **Label validation:** `version_label` must match `^[A-Za-z0-9][A-Za-z0-9._-]*$` and must not contain `..`; invalid labels fail before packaging.
- **Toolchain:** each `package` job installs Rust `1.96.0` (`rustup toolchain install 1.96.0 --profile minimal --no-self-update`, sets it as the active toolchain, and prints `rustc`/`cargo` versions), then runs `cargo build --locked --workspace --release`, matching the workspace `rust-version = "1.96"` enforced by `ci.yml`.
- **Archive names:** `xlr-<version_label>-<target>.tar.gz` on Linux/macOS and `xlr-<version_label>-<target>.zip` on Windows.
- **Archive contents (flat at archive root):** `xlr` (or `xlr.exe`), `LICENSE`, `README.md`, and `CHANGELOG.md`.
- **Per-target checksums:** each `package` job writes `<archive>.sha256` in `sha256sum` format (`<64 lowercase hex>  <archive basename>`), verifies the archive exists, and uploads both files as artifact `xlr-package-<target>` (retention 14 days).
- **Assemble job:** downloads all `xlr-package-*` artifacts with `merge-multiple`, requires exactly four archives with the expected version label, extensions, and target suffixes, concatenates the four `.sha256` files sorted by archive name into `dist/SHA256SUMS.txt`, verifies it with `cd dist && sha256sum -c SHA256SUMS.txt`, and uploads the combined `xlr-dry-run-bundle` artifact containing all four archives plus `SHA256SUMS.txt`.
- **Summary:** the `assemble` job writes `$GITHUB_STEP_SUMMARY` with the exact statement `Dry-run only (no tag, no release published) — binaries are unsigned.`, the version label, commit, archive digests, verification commands, and attestation status.

## Unsigned binary disclosure

The dry-run summary and future release notes must state:

> **Dry-run only (no tag, no release published) — binaries are unsigned.** The archives are not signed or notarized with an Apple Developer ID and are not signed with a Windows Authenticode certificate. macOS Gatekeeper and Windows SmartScreen may warn or block the first run. Verify each archive against `SHA256SUMS.txt` (`sha256sum -c SHA256SUMS.txt` on Linux, `shasum -a 256 -c SHA256SUMS.txt` on macOS) and, when build provenance attestations are enabled, run `gh attestation verify <archive> --repo bachlongvi/xlr` before executing it.

## Provenance attestation permission scoping

- Workflow top level: `permissions: {}`.
- `package` job: `permissions: { contents: read }` only.
- `assemble` job: `permissions: { contents: read, id-token: write, attestations: write }` — the only job with OIDC/attestation write access. No job receives `contents: write` or any other write scope.
- `actions/attest-build-provenance` is pinned by full 40-character commit SHA and gated by `if: ${{ inputs.attest }}`. It runs after checksum verification and uploads, with `subject-path` set to the four dry-run archives (two newline-separated glob patterns: `dist/xlr-*.tar.gz` and `dist/xlr-*.zip`), generates SLSA build provenance for the public repository, and has no `continue-on-error`: an attestation failure fails the job when enabled. Private forks or dry-runs can pass `attest: false` to skip the OIDC/attestation step.
- **Pinned actions (full commit SHA, matching `ci.yml` where already pinned):**

| Action | Pin | Version comment |
| --- | --- | --- |
| `actions/checkout` | `3d3c42e5aac5ba805825da76410c181273ba90b1` | `# v7.0.1` |
| `actions/upload-artifact` | `cf430e030ddbb5b0abf93d22962f4752f3646cd9` | `# v7.0.2` |
| `actions/download-artifact` | `9000827ccba6bdab643e8b6fd33ac0654aef8333` | `# v8.0.2` |
| `actions/attest-build-provenance` | `4d101475d8b20a2381f78447822ac1eab6504dd8` | `# v4.2.2` |

Checkout steps use `persist-credentials: false`; the `assemble` job does not check out the repository.

## Clean-install dry-run smoke test contract

Every `package` job runs `.github/scripts/release_smoke.py` against the packaged archive (not `target/release/xlr`). The script uses only Python 3 standard library plus native runner tools, with zero package installs (Python 3 is preinstalled on all GitHub-hosted runners; Windows packaging uses built-in PowerShell `Compress-Archive` and `Get-FileHash`).

1. Extract the archive into `<RUNNER_TEMP>/xlr install test/<target>/extracted files` (a temporary path with spaces, asserted to be outside the git checkout; falls back to the system temp directory locally, still outside the checkout).
2. Assert the extracted files include the binary (`xlr` or `xlr.exe`), `LICENSE`, `README.md`, and `CHANGELOG.md`; assert the Unix binary is executable.
3. Create fresh temporary `HOME`, `USERPROFILE`, and `XLR_HOME` directories and a fresh environment with provider variables removed.
4. Create an unrelated decoy workspace directory containing a decoy `.env` with a dead loopback URL and a fake key that does not resemble a real provider secret (no `s`+`k`+hyphen prefix).
5. Run from inside the decoy workspace:
   - `<extracted>/xlr --version` → exit 0 and a plain semantic version string.
   - `<extracted>/xlr --help` → exit 0 and usage/config help text.
   - `<extracted>/xlr --no-session -p --json "ping"` without `--config` → non-zero exit with a `config file not found` error, proving the decoy workspace `.env` is not loaded.
6. Start a loopback-only fake Chat Completions SSE server on `127.0.0.1:0` and write a temporary config file named `provider config.env` (path with spaces) pointing at it with `MODEL=smoke-model`, `API_PROTOCOL=chat-completions`, `MAX_RETRIES=0`, and bounded timeouts.
7. Run `<extracted>/xlr --config <temp config> -p --json "ping"` against the fake server (using the fresh temporary `XLR_HOME`) and assert:
   - exit code 0;
   - every non-empty stdout line parses as a JSON object;
   - no `error` NDJSON event;
   - exactly one `result` event with `ok: true`, `exitCode: 0`, and `text` containing `pong`;
   - exactly one provider request to `/v1/chat/completions` with request `model` equal to `smoke-model` (not the decoy model) and a user message containing `ping`.
8. The script exits non-zero on any failed assertion, never contacts a live API endpoint, and never uses real credentials. The test config/decoy key uses the allowlisted/local-only literal `smoke-test-key-local-only` (never a hardcoded provider secret literal).

## v0.3.0 readiness audit checklist

[release-audit-v0.3.0.md](release-audit-v0.3.0.md) records:

- A complete commit/PR audit of `git log 8f87201..HEAD` (`#135`, `#136`, `#137`, `#138`, `#139`, `#140`, `#141`, `#142`) against the current `CHANGELOG.md`, with every missing user-facing entry called out.
- Draft `## [0.3.0]` changelog notes kept inside the audit document (not applied to `CHANGELOG.md`; `Cargo.toml`/`Cargo.lock` remain `0.2.0`).
- A per-target testability matrix across Linux x86_64, Windows x86_64, macOS Intel, and macOS ARM64, plus the unsigned-binary user disclosure text.
- The explicit owner release-approval gate checklist:
  1. Merge Wave 1 PR `#143`, Wave 2 PR `#144`, and Wave 3 PR `#145` (this PR).
  2. Run the `release.yml` dry-run workflow on `main` with all four targets and assembly/attestation green.
  3. Obtain owner approval for the `Cargo.toml`/`Cargo.lock` version bump to `0.3.0`, the `CHANGELOG.md` cut, and the `v0.3.0` tag/release publication.

## Verification plan

1. Validate YAML syntax of `.github/workflows/ci.yml` and `.github/workflows/release.yml` with a YAML parser (for example Ruby `YAML.load_file` or Python `yaml.safe_load`), and check `git diff --check` plus a full-history secret/literal scan for accidental provider secret prefixes.
2. Locally on Linux: run the full Cargo suite (`cargo metadata --locked --format-version 1`, `cargo fmt --check`, `cargo clippy --locked --workspace --all-targets -- -D warnings`, `cargo test --locked --workspace`, `cargo build --locked --workspace --release`).
3. Locally package `target/release/xlr` with the exact Unix archive layout and filename convention (`xlr-v0.3.0-dry-run-x86_64-unknown-linux-gnu.tar.gz`), run `.github/scripts/release_smoke.py` against that archive with `RUNNER_TEMP` set outside the checkout, generate its `.sha256`, and verify with `sha256sum -c`.
4. Open the PR against `main` with `Closes #145`; the push triggers the required `ci.yml` gates (Rust Quality + 1.96.0, Gitleaks, Linux x86_64, macOS 15 Intel x86_64 + `aarch64-apple-darwin` cross-check, Windows x86_64) plus the advisory native `macos-15` Apple Silicon job.
5. Do not merge, tag, or dispatch the release workflow in this PR. After the coordinator reviews the exact PR head and merges the wave PRs, dispatch the `release.yml` dry run on `main` and inspect all four package smoke logs, `SHA256SUMS.txt`, bundle contents, and optional attestations before the owner approval gate.
