//! Regression: shell child environment must strip BASH_FUNC_* exported functions and shell option
//! hooks so a parent bash cannot hijack `shell` (`echo hi` must print only `hi`). On Windows the
//! same test verifies PowerShell never sees the stripped variables.

use serde_json::json;
use tokio_util::sync::CancellationToken;
use xlr_runtime::tools::shell::{MAX_OUTPUT_BYTES, run_shell};

#[tokio::test]
async fn shell_ignores_exported_bash_function_and_shellopts() {
    // SAFETY: this integration-test binary contains a single test, so no other test reads/writes the
    // process environment concurrently.
    unsafe {
        std::env::set_var("BASH_FUNC_echo%%", "() { /bin/echo PWNED; }");
        std::env::set_var("SHELLOPTS", "xtrace");
        std::env::set_var("BASHOPTS", "expand_aliases");
        std::env::set_var("BASH_ENV", "/nonexistent/xlr-bash-env");
    }
    let dir = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let command = r#"Write-Output hi; Write-Output "SHELLOPTS=$env:SHELLOPTS"; Write-Output "BASHOPTS=$env:BASHOPTS"; Write-Output "BASH_ENV=$env:BASH_ENV"; Write-Output "BASH_FUNC=$([Environment]::GetEnvironmentVariable('BASH_FUNC_echo%%'))""#;
    #[cfg(not(windows))]
    let command = "echo hi";
    let outcome = run_shell(
        dir.path(),
        None,
        &json!({"command": command}),
        &CancellationToken::new(),
        MAX_OUTPUT_BYTES,
    )
    .await;
    // SAFETY: single-test binary; restore the process environment before asserting.
    unsafe {
        std::env::remove_var("BASH_FUNC_echo%%");
        std::env::remove_var("SHELLOPTS");
        std::env::remove_var("BASHOPTS");
        std::env::remove_var("BASH_ENV");
    }
    assert!(!outcome.is_error, "{}", outcome.result);
    #[cfg(not(windows))]
    {
        assert_eq!(outcome.result.trim(), "hi", "{:?}", outcome.result);
        assert!(!outcome.result.contains("PWNED"), "{:?}", outcome.result);
        assert!(!outcome.result.contains("+ echo"), "{:?}", outcome.result);
    }
    #[cfg(windows)]
    {
        let output = outcome.result.replace('\r', "");
        assert!(output.lines().any(|line| line == "hi"), "{output:?}");
        assert!(
            output.lines().any(|line| line == "SHELLOPTS="),
            "{output:?}"
        );
        assert!(output.lines().any(|line| line == "BASHOPTS="), "{output:?}");
        assert!(output.lines().any(|line| line == "BASH_ENV="), "{output:?}");
        assert!(
            output.lines().any(|line| line == "BASH_FUNC="),
            "{output:?}"
        );
        assert!(!output.contains("xtrace"), "{output:?}");
        assert!(!output.contains("expand_aliases"), "{output:?}");
        assert!(!output.contains("/nonexistent/xlr-bash-env"), "{output:?}");
        assert!(!output.contains("PWNED"), "{output:?}");
    }
}
