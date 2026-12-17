//! Compacts `gh pr diff` output by replacing lockfile and generated hunks with one-line summaries.
//!
//! Source code diffs pass through unchanged using zero-copy chunk slicing.

use std::fmt::Write as _;

use memchr::memchr_iter;

use crate::transformer::{TransformContext, TransformResult, Transformer};

/// Compacts `gh pr diff` output by omitting lockfile and generated-file hunks
/// while keeping all source-code diffs intact.
pub struct DiffTransformer;

impl Transformer for DiffTransformer {
    fn transform(&self, input: &[u8], _ctx: &TransformContext<'_>) -> TransformResult {
        let Ok(text) = std::str::from_utf8(input) else {
            return TransformResult {
                output: input.to_vec(),
                compacted: false,
            };
        };

        let mut out = String::with_capacity(text.len() / 2 + 256);
        let mut chunk_start = 0usize;
        let mut current_file: Option<&str> = None;
        let mut offset = 0usize;

        for line in text.split_inclusive('\n') {
            if let Some(rest) = line.strip_prefix("diff --git ") {
                if offset > chunk_start {
                    flush_chunk(&mut out, &text[chunk_start..offset], current_file);
                }
                chunk_start = offset;
                current_file = extract_diff_path(rest);
            }
            offset += line.len();
        }
        if offset > chunk_start {
            flush_chunk(&mut out, &text[chunk_start..offset], current_file);
        }

        let compacted = out.len() != input.len() || out.as_bytes() != input;
        TransformResult {
            output: out.into_bytes(),
            compacted,
        }
    }
}

/// Emits either a one-line summary (for lockfiles/generated artifacts) or the full `diff --git` chunk.
fn flush_chunk(out: &mut String, chunk: &str, path: Option<&str>) {
    if chunk.is_empty() {
        return;
    }
    if let Some(p) = path {
        if is_lockfile_path(p) {
            let line_count = count_lines(chunk);
            let _ = writeln!(out, "[tkr: omitted lockfile diff {} ({} lines)]", p, line_count);
            return;
        }
        if is_generated_noise_path(p) {
            let line_count = count_lines(chunk);
            let _ = writeln!(
                out,
                "[tkr: omitted generated diff {} ({} lines)]",
                p, line_count
            );
            return;
        }
    }
    out.push_str(chunk);
}

#[inline]
fn count_lines(s: &str) -> usize {
    let b = s.as_bytes();
    let nl = memchr_iter(b'\n', b).count();
    if b.is_empty() || b[b.len() - 1] == b'\n' {
        nl
    } else {
        nl + 1
    }
}

/// Parses the destination file path from the remainder of a `diff --git` header line without allocating.
#[inline]
fn extract_diff_path(rest: &str) -> Option<&str> {
    let b_part = rest.split_whitespace().nth(1)?;
    Some(b_part.strip_prefix("b/").unwrap_or(b_part))
}

/// Returns true when the filename matches a known dependency lockfile.
fn is_lockfile_path(path: &str) -> bool {
    let filename = path.rsplit('/').next().unwrap_or(path);
    matches!(
        filename,
        "Cargo.lock"
            | "package-lock.json"
            | "yarn.lock"
            | "pnpm-lock.yaml"
            | "poetry.lock"
            | "uv.lock"
            | "composer.lock"
            | "Gemfile.lock"
            | "go.sum"
            | "bun.lockb"
            | "bun.lock"
            | "flake.lock"
            | "deno.lock"
            | "Podfile.lock"
            | "Package.resolved"
            | "gradle.lockfile"
            | "mix.lock"
            | "packages.lock.json"
    )
}

/// Returns true when the path is a minified bundle, source map, snapshot, or generated code artifact.
fn is_generated_noise_path(path: &str) -> bool {
    path.ends_with(".min.js")
        || path.ends_with(".min.css")
        || path.ends_with(".js.map")
        || path.ends_with(".css.map")
        || path.ends_with(".d.ts.map")
        || path.ends_with(".snap")
        || path.ends_with(".pb.go")
        || path.ends_with(".pb.rs")
        || path.ends_with("_pb2.py")
        || path.ends_with(".generated.ts")
        || path.ends_with(".g.dart")
        || path.ends_with(".freezed.dart")
}
