//! CLI entrypoint for `tokrim` (`tkr`).
//!
//! `tkr` runs in two modes:
//! - Built-in commands (`init`, `doctor`, `hook`, `pipe`, `stats`, `completions`).
//! - Proxy mode (`tkr gh ...`, `tkr curl ...`, `tkr wget ...`, or symlink/shim invocation),
//!   where `tkr` runs the upstream binary, compacts captured `stdout`, optionally spills raw
//!   bytes to a `.raw` file, records savings, and preserves the upstream exit code.

use std::io::{self, Read, Write};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
use std::process::{ExitStatus, exit};

use tokrim::completions;
use tokrim::hook;
use tokrim::init;
use tokrim::router::{self, Pipeline, TargetTool};
use tokrim::runner;
use tokrim::spill::{self, SpillConfig};
use tokrim::stats;
use tokrim::transformer::describe::DescribeTransformer;
use tokrim::transformer::diff::DiffTransformer;
use tokrim::transformer::html::HtmlTransformer;
use tokrim::transformer::json::JsonTransformer;
use tokrim::transformer::list::ListTransformer;
use tokrim::transformer::logs::LogsTransformer;
use tokrim::transformer::markdown::MarkdownTransformer;
use tokrim::transformer::{TransformContext, Transformer};

fn main() {
    let argv: Vec<String> = std::env::args().collect();

    if let Some(first_arg) = argv.get(1).map(String::as_str) {
        match first_arg {
            "--version" | "-V" => {
                println!("tkr {}", env!("CARGO_PKG_VERSION"));
                exit(0);
            }
            "--help" | "-h" => {
                print_help();
                exit(0);
            }
            "init" => exit(init::run_init(&argv[2..])),
            "doctor" => exit(init::run_doctor()),
            "hook" => exit(hook::run_hook(&argv[2..])),
            "pipe" => exit(run_pipe(&argv[2..])),
            "stats" => exit(stats::run_stats(&argv[2..])),
            "completions" => exit(completions::run_completions(&argv[2..])),
            _ => {}
        }
    }

    let Some((tool, args)) = router::parse_invocation(&argv) else {
        eprintln!(
            "Usage: tkr <gh|glab|kubectl|curl|wget|pipe|init|doctor|stats|completions> [args...]"
        );
        exit(2);
    };

    exit(run_proxy(tool, &args));
}

/// Reads `stdin` from a pipe (`cmd | tkr pipe`), picks a pipeline from flags or
/// content sniffing, and writes compacted output to `stdout`.
fn run_pipe(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Usage: <cmd> | tkr pipe [--json|--html|--md|--log|--diff|--list]\n\n\
             Reads stdin, auto-detects (or uses explicit flag for) the format, and compacts stdout."
        );
        return 0;
    }

    if std::env::var_os("TOKRIM_BYPASS").is_some_and(|v| v == "1")
        || runner::stdout_is_regular_file()
    {
        let mut stdin = io::stdin().lock();
        let mut stdout = io::stdout().lock();
        if let Err(e) = io::copy(&mut stdin, &mut stdout)
            && e.kind() != io::ErrorKind::BrokenPipe
        {
            eprintln!("tkr pipe: stream error: {}", e);
            return 1;
        }
        return 0;
    }

    let mut raw = Vec::new();
    let mut stdin = io::stdin().lock();
    let mut buf = [0u8; 65_536];
    loop {
        match stdin.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if raw.len() + n > runner::MAX_CAPTURE_BYTES {
                    let mut out = io::stdout().lock();
                    if out.write_all(&raw).is_err()
                        || out.write_all(&buf[..n]).is_err()
                        || io::copy(&mut stdin, &mut out).is_err()
                    {
                        return 0;
                    }
                    return 0;
                }
                raw.extend_from_slice(&buf[..n]);
            }
            Err(e) => {
                eprintln!("tkr pipe: failed to read stdin: {}", e);
                return 1;
            }
        }
    }

    let pipeline = router::sniff_pipe_pipeline(args, &raw);
    let final_bytes = apply_pipeline(pipeline, "pipe", args, raw);

    if let Err(e) = io::stdout().write_all(&final_bytes)
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        eprintln!("tkr pipe: failed to write stdout: {}", e);
        return 1;
    }
    0
}

/// Wraps an upstream `gh`, `curl`, or `wget` command: passes through when bypassed
/// or redirected to a regular file, and otherwise captures, compacts, and spills `stdout`.
fn run_proxy(tool: TargetTool, args: &[String]) -> i32 {
    let Some(upstream) = runner::find_upstream_binary(tool.as_str()) else {
        eprintln!("tkr: upstream binary '{}' not found in PATH", tool.as_str());
        return 127;
    };

    if runner::stdout_is_regular_file() || router::should_bypass(tool, args) {
        return match runner::execute_passthrough(&upstream, args) {
            Ok(status) => exit_code_from_status(status),
            Err(e) => {
                eprintln!("tkr: failed to execute '{}': {}", upstream.display(), e);
                1
            }
        };
    }

    let exec = match runner::execute_and_capture(&upstream, args) {
        Ok(out) => out,
        Err(e) => {
            eprintln!("tkr: failed to execute '{}': {}", upstream.display(), e);
            return 1;
        }
    };

    if exec.streamed_passthrough {
        return exit_code_from_status(exec.status);
    }

    let pipeline = router::select_pipeline(tool, args, &exec.stdout);
    let final_bytes = apply_pipeline(pipeline, tool.as_str(), args, exec.stdout);

    if let Err(e) = io::stdout().write_all(&final_bytes)
        && e.kind() != io::ErrorKind::BrokenPipe
    {
        eprintln!("tkr: failed to write stdout: {}", e);
        return 1;
    }

    exit_code_from_status(exec.status)
}

/// Runs the selected [`Transformer`] on `raw`, applies [`spill::maybe_spill`], and
/// records byte savings in `stats.tsv`.
///
/// For `Pipeline::Json(_)`, `cfg.pointer_on_stdout` is set to `false` so `stdout`
/// stays valid JSON and any spill pointer is printed to `stderr`.
fn apply_pipeline(pipeline: Pipeline, tool: &str, args: &[String], raw: Vec<u8>) -> Vec<u8> {
    if pipeline == Pipeline::Passthrough {
        return raw;
    }

    let ctx = TransformContext { tool, args };
    let transformed = match pipeline {
        Pipeline::Markdown => MarkdownTransformer.transform(&raw, &ctx),
        Pipeline::Logs => LogsTransformer.transform(&raw, &ctx),
        Pipeline::Describe => DescribeTransformer.transform(&raw, &ctx),
        Pipeline::Diff => DiffTransformer.transform(&raw, &ctx),
        Pipeline::List => ListTransformer.transform(&raw, &ctx),
        Pipeline::Json(profile) => JsonTransformer { profile }.transform(&raw, &ctx),
        Pipeline::Html => HtmlTransformer.transform(&raw, &ctx),
        Pipeline::Passthrough => unreachable!(),
    };

    let mut cfg = SpillConfig::default();
    if matches!(pipeline, Pipeline::Json(_)) {
        cfg.pointer_on_stdout = false;
        cfg.cap_utf8_on_overflow = false;
    } else if matches!(pipeline, Pipeline::Html | Pipeline::Markdown) {
        // Don't let words like "error:" inside docs/articles trigger CI-log error slicing.
        cfg.error_focused_cap = false;
    }
    let out_bytes = match spill::maybe_spill(&raw, &transformed.output, tool, &cfg) {
        Ok(outcome) => {
            if !cfg.pointer_on_stdout
                && let Some(ptr) = outcome.pointer
            {
                eprintln!("{}", ptr);
            }
            outcome.output
        }
        Err(_) => transformed.output,
    };

    let _ = stats::record_to_path(&stats::default_stats_path(), raw.len(), out_bytes.len());
    out_bytes
}

/// Converts a process [`ExitStatus`] into a shell exit code (`128 + signal` on Unix).
fn exit_code_from_status(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(sig) = status.signal() {
        return 128 + sig;
    }
    1
}

/// Prints top-level `tkr --help` usage text.
fn print_help() {
    println!(
        "tkr {} — trim noisy gh, glab, kubectl, curl, and wget output for AI coding agents\n\n\
         Usage:\n  \
           tkr <gh|glab|kubectl|curl|wget> [args...]\n  \
           tkr <COMMAND>\n\n\
         Commands:\n  \
           gh           Wrap GitHub CLI (pr/issue/run/api/diff/list/checks)\n  \
           glab         Wrap GitLab CLI (mr/issue/ci/api/release/repo)\n  \
           kubectl      Wrap Kubernetes CLI (get/describe/logs/events/top)\n  \
           curl         Wrap curl HTTP requests (HTML/JSON)\n  \
           wget         Wrap wget stdout requests (-O- / -qO-)\n  \
           pipe         Auto-compact stdin from scripts (JSON/HTML/Diff/Logs/MD)\n  \
           init         Add tkr rules to AI agent global or project configs\n  \
           doctor       Verify upstream binaries and agent configurations\n  \
           stats        Show cumulative bytes and tokens saved\n  \
           completions  Generate shell completion scripts\n\n\
         Options:\n  \
           -h, --help     Print help\n  \
           -V, --version  Print version",
        env!("CARGO_PKG_VERSION")
    );
}
