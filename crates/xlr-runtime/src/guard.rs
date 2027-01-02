//! Canonical path guard, protected paths and secret-free child environment.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn absolute_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

pub fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(part) => out.push(part),
        }
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

/// How a filesystem entry relates to links/reparse points for no-follow checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinkState {
    /// Ordinary file, directory, or other non-link entry.
    Regular,
    /// Symlink, or on Windows an NTFS junction/symlink resolvable with `read_link`.
    Link,
    /// Windows reparse point whose link target could not be read (for example another tag).
    #[cfg_attr(not(windows), allow(dead_code))]
    UnverifiedReparse,
}

impl LinkState {
    /// Strict no-follow checks reject both resolved links and unverified reparse points.
    pub(crate) fn blocks_no_follow(self) -> bool {
        !matches!(self, LinkState::Regular)
    }
}

#[cfg(windows)]
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Classify a filesystem entry using `symlink_metadata` metadata.
///
/// Unix keeps the exact `metadata.file_type().is_symlink()` contract. On Windows, symlinks
/// and reparse points whose target can be read with `std::fs::read_link` (such as NTFS
/// directory junctions) are `Link`; other reparse points are `UnverifiedReparse` so strict
/// no-follow checks can fail closed without assuming every reparse point is a symlink.
pub(crate) fn link_state(path: &Path, metadata: &fs::Metadata) -> LinkState {
    if metadata.file_type().is_symlink() {
        return LinkState::Link;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return if fs::read_link(path).is_ok() {
                LinkState::Link
            } else {
                LinkState::UnverifiedReparse
            };
        }
    }
    #[cfg(not(windows))]
    let _ = path;
    LinkState::Regular
}

pub(crate) fn is_link_or_unverified_reparse(path: &Path, metadata: &fs::Metadata) -> bool {
    link_state(path, metadata).blocks_no_follow()
}

pub(crate) fn is_link_or_unverified_reparse_path(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|metadata| is_link_or_unverified_reparse(path, &metadata))
        .unwrap_or(false)
}

fn resolve_real_path(path: &Path) -> Result<PathBuf, String> {
    let abs = lexical_normalize(&absolute_path(path));
    let mut suffix: Vec<std::ffi::OsString> = Vec::new();
    let mut current = abs.clone();
    loop {
        match fs::canonicalize(&current) {
            Ok(mut real) => {
                for part in suffix.iter().rev() {
                    real.push(part);
                }
                return Ok(lexical_normalize(&real));
            }
            Err(_) => {
                if let Ok(meta) = fs::symlink_metadata(&current)
                    && is_link_or_unverified_reparse(&current, &meta)
                {
                    return Err(format!(
                        "{}: unresolvable link (outside working directory?)",
                        abs.display()
                    ));
                }
                let Some(name) = current.file_name() else {
                    return Ok(abs);
                };
                suffix.push(name.to_os_string());
                let Some(parent) = current.parent() else {
                    return Ok(abs);
                };
                current = parent.to_path_buf();
            }
        }
    }
}

/// Resolve a path through symlinks for the nearest existing ancestor, keeping missing tail segments.
/// A dangling symlink resolves to the lexical path (used for protected-path bookkeeping).
pub fn canonical_path(path: &Path) -> PathBuf {
    resolve_real_path(path).unwrap_or_else(|_| lexical_normalize(&absolute_path(path)))
}

#[cfg(windows)]
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    let stripped = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.into_owned()
    };
    PathBuf::from(stripped)
}

#[cfg(not(windows))]
pub(crate) fn strip_verbatim(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn comparable_path(path: &Path) -> PathBuf {
    let normalized = strip_verbatim(path);
    if cfg!(windows) {
        PathBuf::from(normalized.to_string_lossy().to_lowercase())
    } else {
        normalized
    }
}

/// Whether `target` is `base` or lies inside it (component-wise, case-folded on Windows).
pub fn is_inside(base: &Path, target: &Path) -> bool {
    if target.as_os_str().is_empty() {
        return false;
    }
    let base = comparable_path(base);
    let target = comparable_path(target);
    target == base || target.starts_with(&base)
}

fn fold_name(name: &str) -> String {
    if cfg!(target_os = "linux") {
        name.to_string()
    } else {
        name.to_lowercase()
    }
}

pub fn is_env_basename(name: &str) -> bool {
    let folded = fold_name(name);
    folded == ".env" || folded.starts_with(".env.")
}

pub fn is_protected_basename(name: &str) -> bool {
    let folded = fold_name(name);
    is_env_basename(&folded) || folded == "providers.json" || folded == "trusted.json"
}

fn same_path(a: &Path, b: &Path) -> bool {
    let a = comparable_path(a);
    let b = comparable_path(b);
    if cfg!(target_os = "linux") {
        a == b
    } else {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
}

/// Whether a REAL path (already resolved through symlinks) is protected: `.env*`,
/// `providers.json`, `trusted.json` by basename, plus any exact protected config path.
pub fn is_protected_path(real: &Path, protected_paths: &[PathBuf]) -> bool {
    if let Some(name) = real.file_name().and_then(|name| name.to_str())
        && is_protected_basename(name)
    {
        return true;
    }
    protected_paths
        .iter()
        .any(|protected| same_path(real, protected) || same_path(real, &canonical_path(protected)))
}

/// The safety check of every path tool, returning the REAL path it judged.
pub fn real_target_in(
    cwd: &Path,
    display_path: &str,
    protected_paths: &[PathBuf],
) -> Result<PathBuf, String> {
    real_target_in_with_opts(cwd, display_path, protected_paths, &[])
}

/// Like [`real_target_in`], with additional read-only directories outside `cwd` (for the memory
/// index directory and skill files). Allowed directories must not themselves be links or
/// unverified reparse points, and a resolved target must stay inside the allowed directory.
pub fn real_target_in_with_opts(
    cwd: &Path,
    display_path: &str,
    protected_paths: &[PathBuf],
    allowed_read_dirs: &[PathBuf],
) -> Result<PathBuf, String> {
    let cwd_abs = lexical_normalize(&absolute_path(cwd));
    let cwd_real = fs::canonicalize(&cwd_abs)
        .map(|path| lexical_normalize(&path))
        .map_err(|_| format!("working directory is not accessible: {}", cwd.display()))?;

    let raw = Path::new(display_path);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        cwd_abs.join(raw)
    };
    let lexical = lexical_normalize(&joined);
    let real = if is_inside(&cwd_abs, &lexical) || is_inside(&cwd_real, &lexical) {
        let real = resolve_real_path(&joined)?;
        if !is_inside(&cwd_real, &real) {
            return Err(format!(
                "path is outside the working directory: {display_path}"
            ));
        }
        real
    } else if let Some(dir) = allowed_read_dirs.iter().find(|dir| {
        let abs_dir = lexical_normalize(&absolute_path(dir));
        !is_link_or_unverified_reparse_path(&abs_dir)
            && (is_inside(&abs_dir, &lexical) || is_inside(&canonical_path(&abs_dir), &lexical))
    }) {
        let abs_dir = lexical_normalize(&absolute_path(dir));
        let real = resolve_real_path(&joined)?;
        if !is_inside(&canonical_path(&abs_dir), &real) {
            return Err(format!(
                "path is outside the working directory: {display_path}"
            ));
        }
        real
    } else {
        return Err(format!(
            "path is outside the working directory: {display_path}"
        ));
    };
    if is_protected_path(&real, protected_paths) {
        return Err(format!("path is protected (xlr config): {display_path}"));
    }
    Ok(real)
}

/// Validate and return the lexical path (the real path is available via [`real_target_in`]).
pub fn resolve_in(
    cwd: &Path,
    display_path: &str,
    protected_paths: &[PathBuf],
) -> Result<PathBuf, String> {
    let real = real_target_in(cwd, display_path, protected_paths)?;
    let _ = real;
    let raw = Path::new(display_path);
    let joined = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        lexical_normalize(&absolute_path(cwd)).join(raw)
    };
    Ok(lexical_normalize(&joined))
}

/// Reject symlinks and special device/IPC nodes before a tool reads or writes a resolved path.
/// Missing targets are fine so `write` can create them; directories are left to the caller.
pub fn reject_special_file(real: &Path, display_path: &str) -> Result<(), String> {
    let metadata = match fs::symlink_metadata(real) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(format!("cannot access {display_path}: {err}")),
    };
    reject_linked_target(real, &metadata, display_path)?;
    let file_type = metadata.file_type();
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if file_type.is_char_device()
            || file_type.is_block_device()
            || file_type.is_fifo()
            || file_type.is_socket()
        {
            return Err(format!(
                "blocked by policy: cannot access special device or IPC node ({display_path})"
            ));
        }
    }
    let _ = file_type;
    Ok(())
}

fn reject_linked_target(
    path: &Path,
    metadata: &fs::Metadata,
    display_path: &str,
) -> Result<(), String> {
    match link_state(path, metadata) {
        LinkState::Regular => Ok(()),
        LinkState::Link => Err(format!(
            "refusing to follow symlink or junction: {display_path}"
        )),
        LinkState::UnverifiedReparse => Err(format!(
            "refusing to follow unverifiable reparse point: {display_path}"
        )),
    }
}

/// Snapshot of a write target used to bind interactive approval to reviewed contents,
/// target identity, and permissions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetState {
    pub exists: bool,
    pub len: u64,
    pub sha256: String,
    pub mode: u32,
    pub readonly: bool,
}

impl TargetState {
    pub fn absent() -> Self {
        Self {
            exists: false,
            len: 0,
            sha256: String::new(),
            mode: 0,
            readonly: false,
        }
    }
}

fn target_state_from_metadata(metadata: &fs::Metadata, bytes: &[u8]) -> TargetState {
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o7777
    };
    #[cfg(not(unix))]
    let mode = 0u32;
    TargetState {
        exists: true,
        len: bytes.len() as u64,
        sha256: crate::privacy::sha256_hex(bytes),
        mode,
        readonly: metadata.permissions().readonly(),
    }
}

/// Read a write target's exact bytes (when present) and capture its validated state.
/// Missing targets return `(None, TargetState::absent())`; symlinks, directories and special
/// nodes are refused before content is loaded.
pub fn capture_target_state(
    real: &Path,
    display_path: &str,
) -> Result<(Option<Vec<u8>>, TargetState), String> {
    let metadata = match fs::symlink_metadata(real) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok((None, TargetState::absent()));
        }
        Err(err) => return Err(format!("cannot access {display_path}: {err}")),
    };
    reject_linked_target(real, &metadata, display_path)?;
    let file_type = metadata.file_type();
    if file_type.is_dir() {
        return Err(format!(
            "EISDIR: illegal operation on a directory, write '{}'",
            real.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        if file_type.is_char_device()
            || file_type.is_block_device()
            || file_type.is_fifo()
            || file_type.is_socket()
        {
            return Err(format!(
                "blocked by policy: cannot access special device or IPC node ({display_path})"
            ));
        }
    }
    if !file_type.is_file() {
        return Err(format!(
            "blocked by policy: cannot write non-regular file ({display_path})"
        ));
    }
    let bytes = fs::read(real).map_err(|err| format!("cannot read {display_path}: {err}"))?;
    let state = target_state_from_metadata(&metadata, &bytes);
    Ok((Some(bytes), state))
}

/// Revalidate the target against the reviewed state; any content, existence, or permission change
/// invalidates the approval with `TARGET_CHANGED`.
pub fn validate_target_state(
    real: &Path,
    display_path: &str,
    expected: &TargetState,
) -> Result<(), String> {
    match capture_target_state(real, display_path) {
        Ok((_bytes, current)) if current == *expected => Ok(()),
        Ok(_) => Err(format!(
            "TARGET_CHANGED: {display_path} changed after approval; nothing was written"
        )),
        Err(err) => Err(format!(
            "TARGET_CHANGED: {display_path} is no longer safely writable ({err}); nothing was written"
        )),
    }
}

fn assert_unmoved(dir: &Path, real: &Path) -> Result<(), String> {
    match resolve_real_path(dir) {
        Ok(current) if same_path(&current, dir) => Ok(()),
        _ => Err(format!(
            "{}: the directory changed during the write; nothing was written",
            real.display()
        )),
    }
}

fn temp_sibling_path(dir: &Path) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    dir.join(format!(".xlr-{}-{counter}.tmp", std::process::id()))
}

#[cfg(unix)]
fn set_file_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Atomic file replacement: write a sibling temp file, then rename over the judged real target.
///
/// Preserves an existing file's POSIX permission bits (dropping setuid/setgid/sticky), refuses
/// directories/symlinks/special files, protected basenames, and refuses to create parents through
/// a directory that moved after the path check. Returns the number of bytes written.
pub fn replace_file(real: &Path, bytes: &[u8]) -> Result<usize, String> {
    if let Some(name) = real.file_name().and_then(|name| name.to_str())
        && is_protected_basename(name)
    {
        return Err(format!(
            "path is protected (xlr config): {}",
            real.display()
        ));
    }
    let old = match fs::symlink_metadata(real) {
        Ok(metadata) => {
            match link_state(real, &metadata) {
                LinkState::Regular => {}
                LinkState::Link => {
                    return Err(format!(
                        "{}: refusing to write through a symlink or junction",
                        real.display()
                    ));
                }
                LinkState::UnverifiedReparse => {
                    return Err(format!(
                        "{}: refusing to write through an unverifiable reparse point",
                        real.display()
                    ));
                }
            }
            let file_type = metadata.file_type();
            if file_type.is_dir() {
                return Err(format!(
                    "EISDIR: illegal operation on a directory, write '{}'",
                    real.display()
                ));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::FileTypeExt;
                if file_type.is_char_device()
                    || file_type.is_block_device()
                    || file_type.is_fifo()
                    || file_type.is_socket()
                {
                    return Err(format!(
                        "blocked by policy: cannot access special device or IPC node ({})",
                        real.display()
                    ));
                }
            }
            if !file_type.is_file() {
                return Err(format!(
                    "blocked by policy: cannot write non-regular file ({})",
                    real.display()
                ));
            }
            Some(metadata)
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("cannot access {}: {err}", real.display())),
    };
    if old.is_some() {
        // Refuse to replace an existing read-only file, even if its parent is writable.
        fs::OpenOptions::new()
            .write(true)
            .open(real)
            .map_err(|err| format!("cannot write {}: {err}", real.display()))?;
    }
    let dir = real
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .ok_or_else(|| format!("cannot write {}: no parent directory", real.display()))?;
    assert_unmoved(dir, real)?;
    if old.is_none() {
        fs::create_dir_all(dir).map_err(|err| format!("cannot create {}: {err}", dir.display()))?;
    }
    assert_unmoved(dir, real)?;

    let mut attempts = 0u32;
    let (tmp_path, mut file, mode) = loop {
        let candidate = temp_sibling_path(dir);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(if old.is_some() { 0o600 } else { 0o666 });
        }
        match options.open(&candidate) {
            Ok(file) => {
                #[cfg(unix)]
                let mode = match &old {
                    Some(metadata) => {
                        use std::os::unix::fs::PermissionsExt;
                        metadata.permissions().mode() & 0o777
                    }
                    None => file
                        .metadata()
                        .map(|metadata| {
                            use std::os::unix::fs::PermissionsExt;
                            metadata.permissions().mode() & 0o777
                        })
                        .unwrap_or(0o644),
                };
                #[cfg(not(unix))]
                let mode = 0u32;
                // Keep the temp file private while data is written, then restore the target mode.
                #[cfg(unix)]
                {
                    let _ = set_file_mode(&candidate, 0o600);
                }
                break (candidate, file, mode);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists && attempts < 100 => {
                attempts += 1;
            }
            Err(err) => {
                return Err(format!(
                    "cannot create temporary file in {}: {err}",
                    dir.display()
                ));
            }
        }
    };

    let write_result = file.write_all(bytes).and_then(|()| file.flush());
    drop(file);
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("cannot write {}: {err}", real.display()));
    }
    #[cfg(unix)]
    {
        if mode != 0o600
            && let Err(err) = set_file_mode(&tmp_path, mode)
        {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("cannot set mode on {}: {err}", real.display()));
        }
    }
    let _ = mode;
    if let Err(err) = assert_unmoved(dir, real) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, real) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("cannot replace {}: {err}", real.display()));
    }
    Ok(bytes.len())
}

/// Filter an environment map for child processes: secrets, provider extras and shell startup/
/// function hooks (`BASH_FUNC_*`, `SHELLOPTS`, `BASHOPTS`, `BASH_ENV`, `ENV`) are removed.
pub fn child_env_from<I>(vars: I, api_key: Option<&str>) -> BTreeMap<String, String>
where
    I: IntoIterator<Item = (String, String)>,
{
    let secrets: Vec<String> = api_key
        .map(str::to_string)
        .into_iter()
        .filter(|secret| secret.len() >= 8)
        .collect();
    let mut out = BTreeMap::new();
    for (key, value) in vars {
        let upper = key.to_ascii_uppercase();
        if upper.starts_with("BASH_FUNC_")
            || matches!(
                upper.as_str(),
                "OPENAI_API_KEY"
                    | "ANTHROPIC_API_KEY"
                    | "GEMINI_API_KEY"
                    | "GOOGLE_API_KEY"
                    | "GROQ_API_KEY"
                    | "OPENROUTER_API_KEY"
                    | "TAVILY_API_KEY"
                    | "EXTRA_HEADERS"
                    | "EXTRA_BODY"
                    | "BASH_ENV"
                    | "ENV"
                    | "SHELLOPTS"
                    | "BASHOPTS"
            )
        {
            continue;
        }
        let secret_match = secrets.iter().any(|secret| {
            let trimmed = secret.trim();
            trimmed.len() >= 8 && (value == *secret || value.trim() == trimmed)
        });
        if secret_match {
            continue;
        }
        out.insert(key, value);
    }
    out
}

/// Environment for child processes from the live process environment.
pub fn child_env(api_key: Option<&str>) -> BTreeMap<String, String> {
    child_env_from(std::env::vars(), api_key)
}

#[cfg(all(test, windows))]
pub(crate) mod test_support {
    use std::path::Path;
    use std::process::Command;

    /// Create an unprivileged NTFS directory junction (`cmd /C mklink /J`).
    pub(crate) fn junction(link: &Path, target: &Path) {
        assert!(
            !link.exists(),
            "junction link already exists: {}",
            link.display()
        );
        let output = Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .output()
            .expect("failed to run cmd /C mklink /J");
        assert!(
            output.status.success(),
            "mklink /J {} -> {} failed: {}{}",
            link.display(),
            target.display(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            link.exists(),
            "junction was not created: {}",
            link.display()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("work");
        let outside = dir.path().join("outside");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(cwd.join("inside.txt"), "inside").unwrap();
        fs::write(outside.join("secret.txt"), "outside secret").unwrap();
        (dir, cwd, outside)
    }

    #[test]
    fn resolves_inside_files_and_rejects_traversal_and_absolute_paths() {
        let (dir, cwd, outside) = setup();
        let protected = vec![];
        let real = real_target_in(&cwd, "inside.txt", &protected).unwrap();
        assert!(real.ends_with("inside.txt"));
        assert!(real.starts_with(fs::canonicalize(&cwd).unwrap()));
        assert!(
            real_target_in(&cwd, "../outside/secret.txt", &protected)
                .unwrap_err()
                .contains("outside the working directory")
        );
        let abs = outside.join("secret.txt");
        assert!(
            real_target_in(&cwd, abs.to_str().unwrap(), &protected)
                .unwrap_err()
                .contains("outside the working directory")
        );
        let nested = cwd.join("sub").join("..").join("inside.txt");
        assert!(real_target_in(&cwd, nested.to_str().unwrap(), &protected).is_ok());
        let _ = dir;
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_escape_and_dangling_symlink() {
        let (_dir, cwd, outside) = setup();
        let protected = vec![];
        {
            std::os::unix::fs::symlink(outside.join("secret.txt"), cwd.join("escape.txt")).unwrap();
            let err = real_target_in(&cwd, "escape.txt", &protected).unwrap_err();
            assert!(err.contains("outside the working directory"), "{err}");
            std::os::unix::fs::symlink(outside.join("missing"), cwd.join("dangling.txt")).unwrap();
            let err = real_target_in(&cwd, "dangling.txt", &protected).unwrap_err();
            assert!(
                err.contains("unresolvable link") || err.contains("outside the working directory"),
                "{err}"
            );
            // A symlink staying inside cwd is allowed and resolved to its target.
            std::os::unix::fs::symlink(cwd.join("inside.txt"), cwd.join("inside-link.txt"))
                .unwrap();
            let real = real_target_in(&cwd, "inside-link.txt", &protected).unwrap();
            assert!(real.ends_with("inside.txt"));
        }
    }

    #[test]
    fn rejects_protected_paths_and_symlinks_to_them() {
        let (_dir, cwd, _outside) = setup();
        let cfg = cwd.join("custom-config");
        fs::write(&cfg, "SECRET=1").unwrap();
        let protected = vec![canonical_path(&cfg)];
        for name in [
            ".env",
            ".env.local",
            "providers.json",
            "trusted.json",
            "custom-config",
        ] {
            if !cwd.join(name).exists() {
                fs::write(cwd.join(name), "protected").unwrap();
            }
            let err = real_target_in(&cwd, name, &protected).unwrap_err();
            assert!(err.contains("protected"), "{name}: {err}");
            assert!(resolve_in(&cwd, name, &protected).is_err());
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&cfg, cwd.join("link-to-config")).unwrap();
            let err = real_target_in(&cwd, "link-to-config", &protected).unwrap_err();
            assert!(err.contains("protected"), "{err}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn replace_file_rejects_protected_symlink_directory_and_special_files() {
        let (dir, cwd, outside) = setup();
        let protected_err = replace_file(&cwd.join(".env"), b"SECRET=1").unwrap_err();
        assert!(protected_err.contains("protected"), "{protected_err}");
        let dir_err = replace_file(&cwd, b"x").unwrap_err();
        assert!(
            dir_err.contains("EISDIR") || dir_err.contains("directory"),
            "{dir_err}"
        );

        std::os::unix::fs::symlink(outside.join("secret.txt"), cwd.join("link.txt")).unwrap();
        let link_err = replace_file(&cwd.join("link.txt"), b"changed").unwrap_err();
        assert!(link_err.contains("symlink"), "{link_err}");
        assert_eq!(
            fs::read_to_string(outside.join("secret.txt")).unwrap(),
            "outside secret"
        );

        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let fifo = cwd.join("pipe");
        let c_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
        assert_eq!(rc, 0, "mkfifo failed: {}", std::io::Error::last_os_error());
        let fifo_err = replace_file(&fifo, b"x").unwrap_err();
        assert!(
            fifo_err.contains("special device or IPC node"),
            "{fifo_err}"
        );
        let _ = dir;
    }

    #[cfg(windows)]
    #[test]
    fn windows_junction_escape_dangling_and_protected_config_are_rejected() {
        use super::test_support::junction;
        let (dir, cwd, outside) = setup();
        let protected = vec![];

        junction(&cwd.join("escape-dir"), &outside);
        let err = real_target_in(&cwd, "escape-dir/secret.txt", &protected).unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");

        let gone = dir.path().join("gone");
        fs::create_dir_all(&gone).unwrap();
        junction(&cwd.join("dangling-dir"), &gone);
        fs::remove_dir(&gone).unwrap();
        let err = real_target_in(&cwd, "dangling-dir/file.txt", &protected).unwrap_err();
        assert!(
            err.contains("unresolvable link") || err.contains("outside the working directory"),
            "{err}"
        );

        let config_dir = cwd.join("protected-config");
        fs::create_dir_all(&config_dir).unwrap();
        let cfg = config_dir.join("custom-config");
        fs::write(&cfg, "SECRET=1").unwrap();
        let protected = vec![canonical_path(&cfg)];
        junction(&cwd.join("cfg-link"), &config_dir);
        let err = real_target_in(&cwd, "cfg-link/custom-config", &protected).unwrap_err();
        assert!(err.contains("protected"), "{err}");

        let real_memory = dir.path().join("real-memory");
        fs::create_dir_all(&real_memory).unwrap();
        fs::write(real_memory.join("index.md"), "index").unwrap();
        let link_memory = dir.path().join("link-memory");
        junction(&link_memory, &real_memory);
        let err = real_target_in_with_opts(
            &cwd,
            link_memory.join("index.md").to_str().unwrap(),
            &[],
            &[link_memory],
        )
        .unwrap_err();
        assert!(err.contains("outside the working directory"), "{err}");
    }

    #[cfg(windows)]
    #[test]
    fn windows_junction_is_rejected_by_special_file_state_and_replace() {
        use super::test_support::junction;
        let (_dir, cwd, outside) = setup();
        let link = cwd.join("linked-dir");
        junction(&link, &outside);
        let reject = reject_special_file(&link, "linked-dir").unwrap_err();
        assert!(
            reject.contains("symlink") || reject.contains("reparse"),
            "{reject}"
        );
        let capture = capture_target_state(&link, "linked-dir").unwrap_err();
        assert!(
            capture.contains("symlink") || capture.contains("reparse"),
            "{capture}"
        );
        let replace = replace_file(&link, b"x").unwrap_err();
        assert!(
            replace.contains("symlink") || replace.contains("reparse"),
            "{replace}"
        );
    }

    #[test]
    fn link_state_blocks_no_follow_contract() {
        assert!(!LinkState::Regular.blocks_no_follow());
        assert!(LinkState::Link.blocks_no_follow());
        assert!(LinkState::UnverifiedReparse.blocks_no_follow());
    }

    #[test]
    fn child_env_strips_bash_function_and_shell_option_hooks() {
        let vars = vec![
            (
                "BASH_FUNC_echo%%".to_string(),
                "() { /bin/echo PWNED; }".to_string(),
            ),
            ("bash_func_other%%".to_string(), "() { :; }".to_string()),
            ("SHELLOPTS".to_string(), "xtrace".to_string()),
            ("BASHOPTS".to_string(), "expand_aliases".to_string()),
            ("BASH_ENV".to_string(), "/tmp/evil".to_string()),
            ("ENV".to_string(), "/tmp/evil".to_string()),
            ("PATH".to_string(), "/usr/bin".to_string()),
        ];
        let env = child_env_from(vars, None);
        assert!(
            !env.keys()
                .any(|key| key.to_ascii_uppercase().starts_with("BASH_FUNC_"))
        );
        assert!(!env.contains_key("SHELLOPTS"));
        assert!(!env.contains_key("BASHOPTS"));
        assert!(!env.contains_key("BASH_ENV"));
        assert!(!env.contains_key("ENV"));
        assert_eq!(env.get("PATH").map(String::as_str), Some("/usr/bin"));
    }

    #[test]
    fn child_env_strips_provider_secrets_and_key_values() {
        // Build a small helper environment check without mutating process globals: inspect the
        // filter logic through a controlled key value.
        let _ = child_env(Some("sk-test-secret-value-123456"));
        // Set a temporary var in this test process and confirm known secret names are dropped when present.
        unsafe {
            std::env::set_var("OPENAI_API_KEY", "sk-test-secret-value-123456");
            std::env::set_var("XLR_TEST_PASSTHROUGH", "keep-me");
        }
        let env = child_env(Some("sk-test-secret-value-123456"));
        assert!(!env.contains_key("OPENAI_API_KEY"));
        assert_eq!(
            env.get("XLR_TEST_PASSTHROUGH").map(String::as_str),
            Some("keep-me")
        );
        unsafe {
            std::env::remove_var("OPENAI_API_KEY");
            std::env::remove_var("XLR_TEST_PASSTHROUGH");
        }
    }
}
