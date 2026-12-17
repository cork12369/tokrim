//! Compacts CI logs from `gh run view --log` and `tkr pipe --log`.
//!
//! Processes logs line by line: resolves `\r` progress-bar overwrites, strips ANSI escape
//! codes (CSI, OSC, and charset escapes) via zero-alloc SIMD `memchr`, strips RFC3339
//! timestamps (`Z` and numeric timezone offsets), drops GitHub Actions `##[group]` /
//! `##[endgroup]` / `##[debug]` lines, groups `<job>\t<step>\t` prefixes into
//! `=== job / step ===` headers, and collapses consecutive duplicate lines into `(xN)`.

use std::borrow::Cow;
use std::fmt::Write as _;

use memchr::memchr;

use crate::transformer::{TransformContext, TransformResult, Transformer};

/// Compacts CI logs (e.g., `gh run view --log` / `--log-failed`) by removing
/// repetitive job/step prefixes, ANSI color codes, RFC3339 timestamps, and
/// consecutive duplicate lines while keeping error traces intact.
pub struct LogsTransformer;

impl Transformer for LogsTransformer {
    fn transform(&self, input: &[u8], _ctx: &TransformContext<'_>) -> TransformResult {
        let Ok(text) = std::str::from_utf8(input) else {
            return TransformResult {
                output: input.to_vec(),
                compacted: false,
            };
        };

        let mut out = String::with_capacity((text.len() * 3) / 4);
        let mut has_prev = false;
        let mut prev_line = String::with_capacity(256);
        let mut repeat_count: usize = 0;
        let mut cur_job = String::new();
        let mut cur_step = String::new();
        let mut has_scope = false;

        for raw_line in text.lines() {
            // `\r` overwrites (e.g. download progress bars) only leave the final state visible.
            let no_cr = match memchr::memrchr(b'\r', raw_line.as_bytes()) {
                Some(pos) => &raw_line[pos + 1..],
                None => raw_line,
            };
            let no_ansi = strip_ansi(no_cr);

            // `gh run view --log` prepends `<job>\t<step>\t` to every single line.
            // Emit `=== job / step ===` once per transition instead of repeating it thousands of times.
            let (scope, rest) = split_gh_log_prefix(&no_ansi);
            let rest = rest.strip_prefix('\u{feff}').unwrap_or(rest);
            let no_ts = strip_iso_timestamp(rest);
            let trimmed = no_ts.trim_end();

            if trimmed.starts_with("##[")
                && (trimmed.starts_with("##[group]")
                    || trimmed == "##[endgroup]"
                    || trimmed.starts_with("##[debug]"))
            {
                continue;
            }

            if let Some((job, step)) = scope
                && (!has_scope || cur_job.as_str() != job || cur_step.as_str() != step)
            {
                if has_prev {
                    flush_line(&mut out, &prev_line, repeat_count);
                    has_prev = false;
                    repeat_count = 0;
                }
                out.push_str("\n=== ");
                out.push_str(job);
                out.push_str(" / ");
                out.push_str(step);
                out.push_str(" ===\n");
                cur_job.clear();
                cur_job.push_str(job);
                cur_step.clear();
                cur_step.push_str(step);
                has_scope = true;
            }

            if has_prev {
                if prev_line.as_str() == trimmed && !trimmed.is_empty() {
                    repeat_count += 1;
                    continue;
                }
                flush_line(&mut out, &prev_line, repeat_count);
                repeat_count = 0;
            }
            prev_line.clear();
            prev_line.push_str(trimmed);
            has_prev = true;
        }

        if has_prev {
            flush_line(&mut out, &prev_line, repeat_count);
        }

        let compacted = out.len() != input.len() || out.as_bytes() != input;
        TransformResult {
            output: out.into_bytes(),
            compacted,
        }
    }
}

/// Splits a `gh run view --log` line into `((job, step), rest)` on its first two tabs.
#[inline]
fn split_gh_log_prefix(line: &str) -> (Option<(&str, &str)>, &str) {
    let bytes = line.as_bytes();
    if let Some(t1) = memchr(b'\t', bytes)
        && let Some(t2_rel) = memchr(b'\t', &bytes[t1 + 1..])
    {
        let t2 = t1 + 1 + t2_rel;
        return (Some((&line[..t1], &line[t1 + 1..t2])), &line[t2 + 1..]);
    }
    (None, line)
}

/// Writes a buffered line and appends `(xN)` when consecutive duplicates were collapsed.
#[inline]
fn flush_line(out: &mut String, line: &str, repeat_count: usize) {
    out.push_str(line);
    if repeat_count > 0 {
        let _ = write!(out, " (x{})", repeat_count + 1);
    }
    out.push('\n');
}

/// Zero-allocation fast-path ANSI stripper for CSI (`\x1b[...`), OSC (`\x1b]...\x07` / `\x1b\\`),
/// and 2-byte charset sequences (`\x1b(B`). Borrows directly when no ESC byte is present.
fn strip_ansi(input: &str) -> Cow<'_, str> {
    let bytes = input.as_bytes();
    let Some(first_esc) = memchr(0x1b, bytes) else {
        return Cow::Borrowed(input);
    };

    let mut out = String::with_capacity(input.len());
    out.push_str(&input[..first_esc]);
    let mut i = first_esc;

    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() {
            match bytes[i + 1] {
                b'[' => {
                    i += 2;
                    while i < bytes.len() && !(0x40..=0x7e).contains(&bytes[i]) {
                        i += 1;
                    }
                    if i < bytes.len() {
                        i += 1;
                    }
                }
                b']' => {
                    i += 2;
                    while i < bytes.len() {
                        if bytes[i] == 0x07 {
                            i += 1;
                            break;
                        }
                        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                            i += 2;
                            break;
                        }
                        i += 1;
                    }
                }
                b'(' | b')' if i + 2 < bytes.len() => {
                    i += 3;
                }
                _ => {
                    out.push('\x1b');
                    i += 1;
                }
            }
            let seg_start = i;
            match memchr(0x1b, &bytes[i..]) {
                Some(rel) => {
                    out.push_str(&input[seg_start..i + rel]);
                    i += rel;
                }
                None => {
                    out.push_str(&input[seg_start..]);
                    break;
                }
            }
        } else {
            let seg_start = i;
            i += 1;
            match memchr(0x1b, &bytes[i..]) {
                Some(rel) => {
                    out.push_str(&input[seg_start..i + rel]);
                    i += rel;
                }
                None => {
                    out.push_str(&input[seg_start..]);
                    break;
                }
            }
        }
    }
    Cow::Owned(out)
}

/// Returns true when `line` begins with an RFC3339 timestamp (`YYYY-MM-DDTHH:MM:SS...`).
#[inline]
pub(crate) fn starts_with_rfc3339_timestamp(line: &str) -> bool {
    let b = line.as_bytes();
    b.len() >= 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[0..4].iter().all(u8::is_ascii_digit)
}

/// Strips leading GitHub Actions / RFC3339 timestamps like `2026-12-10T12:00:01.1000000Z `
/// or `2026-12-10T12:00:01.123+00:00 `.
#[inline]
fn strip_iso_timestamp(line: &str) -> &str {
    if !starts_with_rfc3339_timestamp(line) {
        return line;
    }
    let b = line.as_bytes();
    let mut i = 19;
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && b[i] == b'Z' {
        i += 1;
    } else if i + 6 <= b.len()
        && (b[i] == b'+' || b[i] == b'-')
        && b[i + 3] == b':'
        && b[i + 1].is_ascii_digit()
        && b[i + 2].is_ascii_digit()
        && b[i + 4].is_ascii_digit()
        && b[i + 5].is_ascii_digit()
    {
        i += 6;
    } else {
        return line;
    }
    line[i..].strip_prefix(' ').unwrap_or(&line[i..])
}
