//! Compacts GitHub PR, issue, and comment Markdown while keeping code blocks intact.
//!
//! Tracks fenced code blocks (` ``` ` and `~~~`), multi-line HTML comments (`<!-- ... -->`),
//! and `<svg>` blocks across lines. Outside those blocks, it removes inline bot icons,
//! base64 images, and badge tables, and unfolds `<details><summary>` sections into `###` headings.

use std::borrow::Cow;

use memchr::memchr;

use crate::transformer::{TransformContext, TransformResult, Transformer, collapse_blank_lines};

/// Compacts GitHub PR, issue, and comment Markdown without ever altering code blocks.
pub struct MarkdownTransformer;

impl Transformer for MarkdownTransformer {
    fn transform(&self, input: &[u8], _ctx: &TransformContext<'_>) -> TransformResult {
        let Ok(text) = std::str::from_utf8(input) else {
            return TransformResult {
                output: input.to_vec(),
                compacted: false,
            };
        };
        let out = compact(text);
        let compacted = out.len() != input.len() || out.as_bytes() != input;
        TransformResult {
            output: out.into_bytes(),
            compacted,
        }
    }
}

/// Strips bot telemetry, base64 assets, inline `<svg>`, and badge
/// scaffolding while unfolding `<details>` blocks and keeping fenced code untouched.
pub fn compact(input: &str) -> String {
    let strip_footers = std::env::var_os("TOKRIM_STRIP_BOT_FOOTERS").is_some_and(|v| v == "1");
    compact_with_options(input, strip_footers)
}

/// Same as [`compact`], with explicit control over optional bot promo footer stripping.
pub fn compact_with_options(input: &str, strip_bot_footers: bool) -> String {
    if input.trim().is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(input.len());
    let mut in_fence: Option<u8> = None;
    let mut in_comment = false;
    let mut in_svg = false;

    for line in input.split_inclusive('\n') {
        let trimmed = line.trim_start();
        let tb = trimmed.as_bytes();

        // 1. Protect fenced code blocks (` ``` ` or `~~~`) so code examples/diffs are never mangled.
        if let Some(fence_b) = in_fence {
            out.push_str(line);
            if tb.len() >= 3 && tb[0] == fence_b && tb[1] == fence_b && tb[2] == fence_b {
                in_fence = None;
            }
            continue;
        }
        if !in_comment
            && !in_svg
            && tb.len() >= 3
            && ((tb[0] == b'`' && tb[1] == b'`' && tb[2] == b'`')
                || (tb[0] == b'~' && tb[1] == b'~' && tb[2] == b'~'))
        {
            in_fence = Some(tb[0]);
            out.push_str(line);
            continue;
        }

        // 2. Track multi-line HTML comments `<!-- ... -->` (often bot telemetry)
        if in_comment {
            if line.contains("-->") {
                in_comment = false;
            }
            continue;
        }
        if tb.starts_with(b"<!--") {
            if !line.contains("-->") {
                in_comment = true;
            }
            continue;
        }

        // 3. Track multi-line `<svg>...</svg>` blocks without allocating lowercase copies.
        if in_svg {
            if contains_ascii_ci(line.as_bytes(), b"</svg>") {
                in_svg = false;
            }
            continue;
        }
        if tb.len() >= 4 && tb[..4].eq_ignore_ascii_case(b"<svg") {
            if !contains_ascii_ci(line.as_bytes(), b"</svg>") {
                in_svg = true;
            }
            continue;
        }

        // 4. Strip inline comments, SVGs, `<picture>` icons, base64 data URIs, and empty-alt icons
        let cleaned = strip_inline_bloat(line);
        let cleaned_trimmed = cleaned.trim();

        if is_noise_html_line(cleaned_trimmed)
            || (strip_bot_footers && is_bot_promo_footer(cleaned_trimmed))
        {
            continue;
        }

        // 5. Unfold `<details>` / `<summary>` (even inside `> ` blockquotes)
        if let Some(unfolded) = unfold_details_line(cleaned_trimmed) {
            if !unfolded.is_empty() {
                out.push_str(&unfolded);
                if !unfolded.ends_with('\n') {
                    out.push('\n');
                }
            }
            continue;
        }

        out.push_str(&cleaned);
    }

    collapse_blank_lines(&out)
}

#[inline]
fn contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    let n = needle_lower.len();
    if n == 0 || haystack.len() < n {
        return false;
    }
    let first = needle_lower[0];
    let mut pos = 0;
    while pos + n <= haystack.len() {
        // Fast scan for `<` or first ASCII byte.
        let hit = if first.is_ascii_alphabetic() {
            haystack[pos..]
                .iter()
                .position(|b| b.to_ascii_lowercase() == first)
        } else {
            memchr(first, &haystack[pos..])
        };
        let Some(rel) = hit else {
            return false;
        };
        let idx = pos + rel;
        if idx + n <= haystack.len() && haystack[idx..idx + n].eq_ignore_ascii_case(needle_lower) {
            return true;
        }
        pos = idx + 1;
    }
    false
}

#[inline]
fn find_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> Option<usize> {
    let n = needle_lower.len();
    if n == 0 || haystack.len() < n {
        return None;
    }
    let first = needle_lower[0];
    let mut pos = 0;
    while pos + n <= haystack.len() {
        let hit = if first.is_ascii_alphabetic() {
            haystack[pos..]
                .iter()
                .position(|b| b.to_ascii_lowercase() == first)
        } else {
            memchr(first, &haystack[pos..])
        };
        let rel = hit?;
        let idx = pos + rel;
        if idx + n <= haystack.len() && haystack[idx..idx + n].eq_ignore_ascii_case(needle_lower) {
            return Some(idx);
        }
        pos = idx + 1;
    }
    None
}

/// Removes inline HTML comments, `<svg>`, `<picture>`, layout tags, and bot noise images from one line.
/// Avoids allocating when none of the bloat patterns actually appear.
fn strip_inline_bloat(line: &str) -> Cow<'_, str> {
    let b = line.as_bytes();
    let has_lt = memchr(b'<', b).is_some();
    let has_img = line.contains("![");
    if !has_lt && !has_img {
        return Cow::Borrowed(line);
    }

    let mut cur: Cow<'_, str> = Cow::Borrowed(line);
    if has_lt {
        if cur.contains("<!--") {
            cur = Cow::Owned(strip_delimited(&cur, "<!--", "-->"));
        }
        if contains_ascii_ci(cur.as_bytes(), b"<svg") {
            cur = Cow::Owned(strip_delimited_ci(&cur, b"<svg", b"</svg>"));
        }
        if contains_ascii_ci(cur.as_bytes(), b"<picture") {
            cur = Cow::Owned(strip_delimited_ci(&cur, b"<picture", b"</picture>"));
        }
        for tag in ["<dl>", "</dl>", "<dd>", "</dd>", "<br>", "<br/>", "<br />"] {
            if cur.contains(tag) {
                cur = Cow::Owned(cur.replace(tag, ""));
            }
        }
    }
    if has_img && cur.contains("![") {
        let cleaned_img = strip_markdown_noise_images(&cur);
        if let Cow::Owned(s) = cleaned_img {
            cur = Cow::Owned(s);
        }
    }
    cur
}

/// Case-insensitively removes every span from `start_pat` through `end_pat` (both lowercase ASCII)
/// without allocating a lowercased copy of `input`.
fn strip_delimited_ci(input: &str, start_pat: &[u8], end_pat: &[u8]) -> String {
    let bytes = input.as_bytes();
    let mut res = String::with_capacity(input.len());
    let mut pos = 0;
    while let Some(rel_start) = find_ascii_ci(&bytes[pos..], start_pat) {
        let start = pos + rel_start;
        res.push_str(&input[pos..start]);
        let after_start = start + start_pat.len();
        if let Some(rel_end) = find_ascii_ci(&bytes[after_start..], end_pat) {
            pos = after_start + rel_end + end_pat.len();
        } else {
            return res;
        }
    }
    res.push_str(&input[pos..]);
    res
}

/// Case-sensitively removes every span from `start_pat` through `end_pat`.
fn strip_delimited(input: &str, start_pat: &str, end_pat: &str) -> String {
    let mut res = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find(start_pat) {
        res.push_str(&rest[..start]);
        let after_start = &rest[start + start_pat.len()..];
        if let Some(end) = after_start.find(end_pat) {
            rest = &after_start[end + end_pat.len()..];
        } else {
            return res;
        }
    }
    res.push_str(rest);
    res
}

/// Strips `![...](data:image/...;base64,...)` and empty-alt icon images `![](...)`
/// commonly emitted by SonarQube, CodeRabbit, and coverage bots.
fn strip_markdown_noise_images(input: &str) -> Cow<'_, str> {
    let mut res: Option<String> = None;
    let mut rest = input;
    let mut copied_until = 0usize;

    while let Some(rel) = rest.find("![") {
        let after_bang = &rest[rel..];
        if let Some(close_bracket) = after_bang.find("](") {
            let alt = &after_bang[2..close_bracket];
            let after_paren = &after_bang[close_bracket + 2..];
            let is_base64 =
                after_paren.starts_with("data:image/") && after_paren.contains(";base64,");
            let is_empty_alt_icon = alt.trim().is_empty();
            if (is_base64 || is_empty_alt_icon)
                && let Some(close_paren) = after_paren.find(')')
            {
                let buf = res.get_or_insert_with(|| {
                    let mut s = String::with_capacity(input.len());
                    s.push_str(&input[..copied_until]);
                    s
                });
                buf.push_str(&rest[..rel]);
                rest = &after_paren[close_paren + 1..];
                copied_until = input.len() - rest.len();
                continue;
            }
        }
        if let Some(buf) = res.as_mut() {
            buf.push_str(&rest[..rel + 2]);
        }
        rest = &rest[rel + 2..];
        copied_until = input.len() - rest.len();
    }

    if let Some(mut buf) = res {
        buf.push_str(rest);
        Cow::Owned(buf)
    } else {
        Cow::Borrowed(input)
    }
}

/// Returns true when a line only contains HTML table/layout scaffolding or shield badges.
fn is_noise_html_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return false;
    }
    let unquoted = trimmed.trim_start_matches('>').trim();
    // Fast short-circuit: 95%+ of markdown lines don't start with `<`.
    if !unquoted.starts_with('<') {
        return false;
    }
    let ub = unquoted.as_bytes();
    if ub.len() <= 8 {
        for tag in [
            "<table>", "</table>", "<tr>", "</tr>", "<tbody>", "</tbody>", "<thead>", "</thead>",
            "<dl>", "</dl>", "<dd>", "</dd>", "<br>", "<br/>",
        ] {
            if unquoted.eq_ignore_ascii_case(tag) {
                return true;
            }
        }
    }
    if ((ub.len() >= 3 && (ub[..3].eq_ignore_ascii_case(b"<td") || ub[..3].eq_ignore_ascii_case(b"<th")))
        || (ub.len() >= 5 && ub[..5].eq_ignore_ascii_case(b"<img ")))
        && (contains_ascii_ci(ub, b"img.shields.io") || contains_ascii_ci(ub, b"badge"))
    {
        return true;
    }
    false
}

/// Converts `<details>`/`</details>` lines to empty lines and `<summary>...</summary>` to `### ...`.
fn unfold_details_line(trimmed: &str) -> Option<String> {
    if trimmed.is_empty() {
        return None;
    }
    let unquoted = trimmed.trim_start_matches('>').trim();
    if !unquoted.starts_with('<') {
        return None;
    }
    let ub = unquoted.as_bytes();
    if unquoted.eq_ignore_ascii_case("<details>")
        || unquoted.eq_ignore_ascii_case("</details>")
        || (ub.len() >= 9 && ub[..9].eq_ignore_ascii_case(b"<details "))
    {
        return Some(String::new());
    }
    if ub.len() >= 19
        && (ub[..9].eq_ignore_ascii_case(b"<summary>") || ub[..9].eq_ignore_ascii_case(b"<summary "))
        && ub[ub.len() - 10..].eq_ignore_ascii_case(b"</summary>")
        && let Some(gt) = memchr(b'>', ub)
    {
        let inner = &unquoted[gt + 1..unquoted.len() - "</summary>".len()];
        let clean = strip_inline_html_tags(inner);
        return Some(format!("### {}\n", clean.trim()));
    }
    None
}

/// Matches repetitive bot promotional footer lines (enabled via `TOKRIM_STRIP_BOT_FOOTERS=1`).
fn is_bot_promo_footer(trimmed: &str) -> bool {
    let b = trimmed.as_bytes();
    contains_ascii_ci(b, b"thanks for using [coderabbit]")
        || contains_ascii_ci(b, b"add dosu to your team")
        || contains_ascii_ci(b, b"see analysis details on sonarqube cloud")
}

/// Removes inline `<tag>` markers from text (used to clean `<summary>` titles).
fn strip_inline_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}
