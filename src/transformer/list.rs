//! Compacts tabular `gh`, `glab`, and `kubectl` list outputs (`pr list`, `issue list`,
//! `run list`, `pr checks`, `kubectl get`, `kubectl events`, `kubectl top`).
//!
//! Uses single-tab (`\t`) column delimiters rather than `" | "` because modern BPE
//! tokenizers (`o200k_base`, `cl100k_base`) encode `\t` as a single token while `" | "`
//! costs 1-2 extra tokens per column boundary, erasing savings on space-padded tables.

use std::fmt::Write as _;

use crate::transformer::{TransformContext, TransformResult, Transformer, split_multi_space};

/// Compacts tabular `gh`, `glab`, and `kubectl` list and check outputs into concise lines.
pub struct ListTransformer;

impl Transformer for ListTransformer {
    fn transform(&self, input: &[u8], ctx: &TransformContext<'_>) -> TransformResult {
        let Ok(text) = std::str::from_utf8(input) else {
            return TransformResult {
                output: input.to_vec(),
                compacted: false,
            };
        };

        if text.trim().is_empty() {
            return TransformResult {
                output: Vec::new(),
                compacted: !input.is_empty(),
            };
        }

        let out = if is_pr_checks(ctx) {
            compact_pr_checks(text)
        } else if ctx.tool == "kubectl" {
            compact_whitespace_table(text)
        } else if ctx.tool == "glab" {
            compact_glab_table(text)
        } else {
            compact_table(text)
        };

        let compacted = out.len() != input.len() || out.as_bytes() != input;
        TransformResult {
            output: out.into_bytes(),
            compacted,
        }
    }
}

/// Returns true when the command is `gh pr checks`.
fn is_pr_checks(ctx: &TransformContext<'_>) -> bool {
    ctx.tool == "gh" && crate::router::gh_positional_subcommands(ctx.args) == ("pr", "checks")
}

/// Summarizes passing/skipped checks into counts while keeping any failing,
/// pending, or cancelled checks in full (including their Actions job URL).
fn compact_pr_checks(text: &str) -> String {
    let mut passed = 0usize;
    let mut skipped = 0usize;
    let mut attention_rows = Vec::new();

    for line in text.lines() {
        let cols: Vec<&str> = line
            .split('\t')
            .map(str::trim)
            .filter(|c| !c.is_empty())
            .collect();
        if cols.len() < 2 {
            if !cols.is_empty() {
                attention_rows.push(cols.join("\t"));
            }
            continue;
        }
        if cols[1].eq_ignore_ascii_case("pass") {
            passed += 1;
        } else if cols[1].eq_ignore_ascii_case("skipping")
            || cols[1].eq_ignore_ascii_case("neutral")
        {
            skipped += 1;
        } else {
            attention_rows.push(cols.join("\t"));
        }
    }

    let mut out = String::new();
    for row in &attention_rows {
        out.push_str(row);
        out.push('\n');
    }

    out.push_str("Checks: ");
    let mut any = false;
    if passed > 0 {
        let _ = write!(out, "{} passed", passed);
        any = true;
    }
    if skipped > 0 {
        if any {
            out.push_str(", ");
        }
        let _ = write!(out, "{} skipped", skipped);
        any = true;
    }
    if !attention_rows.is_empty() {
        if any {
            out.push_str(", ");
        }
        let _ = write!(out, "{} attention", attention_rows.len());
        any = true;
    }
    if !any {
        out.push_str("0 passed");
    }
    out.push('\n');
    out
}

/// Formats tab-separated list rows into compact TSV with date-only timestamps, without per-line Vecs.
fn compact_table(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let mut first = true;
        for raw_col in line.split('\t') {
            let trimmed = raw_col.trim();
            if trimmed.is_empty() {
                continue;
            }
            if !first {
                out.push('\t');
            }
            out.push_str(compact_list_cell(trimmed));
            first = false;
        }
        if !first {
            out.push('\n');
        }
    }
    out
}

/// Formats `glab` tab-separated lists while dropping duplicate `Name == Tag` or
/// `!id` prefixes (`!4785` / `group/proj!4785`) and verbose `"about "` age prefixes.
fn compact_glab_table(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cols: Vec<&str> = Vec::with_capacity(8);
    for line in text.lines() {
        cols.clear();
        for raw_col in line.split('\t') {
            let trimmed = raw_col.trim();
            if trimmed.is_empty() {
                continue;
            }
            let stripped = trimmed.strip_prefix("about ").unwrap_or(trimmed);
            cols.push(compact_list_cell(stripped));
        }
        let start = if cols.len() >= 2 && (cols[0] == cols[1] || cols[1].ends_with(cols[0])) {
            1
        } else {
            0
        };
        if start < cols.len() {
            for (idx, col) in cols[start..].iter().enumerate() {
                if idx > 0 {
                    out.push('\t');
                }
                out.push_str(col);
            }
            out.push('\n');
        }
    }
    out
}

/// Formats space-padded tables (`kubectl get`, `kubectl events`, `kubectl top`)
/// by splitting on runs of two or more spaces and joining columns with `\t`.
fn compact_whitespace_table(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let cols = split_multi_space(trimmed);
        if !cols.is_empty() {
            for (idx, col) in cols.iter().enumerate() {
                if idx > 0 {
                    out.push('\t');
                }
                out.push_str(col);
            }
            out.push('\n');
        }
    }
    out
}

/// Trims RFC3339 timestamps (`YYYY-MM-DDTHH:MM:SSZ`) down to the date (`YYYY-MM-DD`)
/// so list tables stay compact without dropping any column.
#[inline]
fn compact_list_cell(cell: &str) -> &str {
    let b = cell.as_bytes();
    if b.len() >= 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b.ends_with(b"Z")
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        return &cell[..10];
    }
    cell
}
