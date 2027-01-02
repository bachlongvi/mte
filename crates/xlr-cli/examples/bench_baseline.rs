//! Offline performance baseline harness for the release `xlr` binary.
//!
//! Run with:
//! `cargo run --locked --release --example bench_baseline -- --binary target/release/xlr --json-out docs/evidence/bench-baseline.json --md-out docs/evidence/bench-baseline.md`

#[path = "bench_support/mod.rs"]
mod bench_support;

use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "\
bench_baseline — offline performance baseline harness

usage:
  cargo run --locked --release --example bench_baseline -- [options]

options:
  --binary <path>     Release binary to measure (default: target/release/xlr or xlr.exe)
  --json-out <path>   JSON report output (default: bench-baseline.json)
  --md-out <path>     Markdown report output (default: bench-baseline.md)
  --samples <n>       Warm startup samples per probe, 1..=50 (default: 7)
  --help, -h          Show this help text

The harness is fully offline: it builds a synthetic fixture in a temporary directory, starts a
loopback fake HTTP/SSE provider, and never calls a live provider API.
";

struct CliArgs {
    binary: PathBuf,
    json_out: PathBuf,
    md_out: PathBuf,
    warm_samples: usize,
}

fn parse_args() -> Result<Option<CliArgs>, String> {
    let default_binary = if cfg!(windows) {
        "target/release/xlr.exe"
    } else {
        "target/release/xlr"
    };
    let mut parsed = CliArgs {
        binary: PathBuf::from(default_binary),
        json_out: PathBuf::from("bench-baseline.json"),
        md_out: PathBuf::from("bench-baseline.md"),
        warm_samples: bench_support::DEFAULT_WARM_SAMPLES,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            return Ok(None);
        }
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name.to_string(), Some(value.to_string())),
            None => (arg, None),
        };
        let next_value =
            |args: &mut std::iter::Skip<std::env::Args>, inline: Option<String>| match inline {
                Some(value) => Ok::<String, String>(value),
                None => args
                    .next()
                    .ok_or_else(|| format!("Option '{name}' needs a value")),
            };
        match name.as_str() {
            "--binary" => parsed.binary = PathBuf::from(next_value(&mut args, inline)?),
            "--json-out" => parsed.json_out = PathBuf::from(next_value(&mut args, inline)?),
            "--md-out" => parsed.md_out = PathBuf::from(next_value(&mut args, inline)?),
            "--samples" => {
                let raw = next_value(&mut args, inline)?;
                let samples: usize = raw.parse().map_err(|_| {
                    format!("Option '--samples' needs a positive integer, got {raw}")
                })?;
                if samples == 0 || samples > 50 {
                    return Err("Option '--samples' must be between 1 and 50".to_string());
                }
                parsed.warm_samples = samples;
            }
            other => return Err(format!("Unknown option: {other}")),
        }
    }
    Ok(Some(parsed))
}

fn main() -> ExitCode {
    let parsed = match parse_args() {
        Ok(Some(parsed)) => parsed,
        Ok(None) => {
            print!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("Error: {message}");
            return ExitCode::from(2);
        }
    };
    let options = bench_support::BenchOptions {
        binary: parsed.binary,
        warm_samples: parsed.warm_samples,
    };
    let report = match bench_support::run_benchmark(&options) {
        Ok(report) => report,
        Err(message) => {
            eprintln!("Error: {message}");
            return ExitCode::from(1);
        }
    };
    if let Err(message) =
        bench_support::write_report_files(&report, Some(&parsed.json_out), Some(&parsed.md_out))
    {
        eprintln!("Error: {message}");
        return ExitCode::from(1);
    }
    print!("{}", report.to_markdown());
    ExitCode::SUCCESS
}
