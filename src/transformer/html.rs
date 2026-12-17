//! Single-pass HTML-to-Markdown compactor for `curl`, `wget`, and `tkr pipe --html`.
//!
//! First isolates `<main>`, `<article>`, or `<body>` using zero-allocation SIMD scanning,
//! then walks the HTML using `memchr` to jump between `<` and `>` boundaries safely on UTF-8.
//! Drops `<script>`, `<style>`, `<noscript>`, `<svg>`, `<nav>`, `<footer>`, `<aside>`,
//! `<iframe>`, `<template>`, and `<head>` subtrees while turning headings, lists, links,
//! tables, and `<pre><code>` blocks into compact Markdown.

use memchr::{memchr, memrchr};

use crate::transformer::{TransformContext, TransformResult, Transformer, collapse_blank_lines};

mod entities;
use entities::{decode_entities, extract_attr, extract_code_language, extract_spa_metadata};

/// HTML-to-Markdown compactor for HTTP web pages and search results.
pub struct HtmlTransformer;

impl Transformer for HtmlTransformer {
    fn transform(&self, input: &[u8], _ctx: &TransformContext<'_>) -> TransformResult {
        let Ok(raw_text) = std::str::from_utf8(input) else {
            return TransformResult {
                output: input.to_vec(),
                compacted: false,
            };
        };

        let (status_prefix, body) = split_http_headers(raw_text);
        let region = select_main_region(body);
        let mut md = html_to_markdown(region);
        if md.trim().len() < 40 {
            let meta = extract_spa_metadata(body);
            if !meta.is_empty() {
                md = meta;
            }
        }

        let out = if let Some(status) = status_prefix {
            let mut s = String::with_capacity(status.len() + 1 + md.len());
            s.push_str(status);
            s.push('\n');
            s.push_str(&md);
            s
        } else {
            md
        };

        let compacted = out.len() != input.len() || out.as_bytes() != input;
        TransformResult {
            output: out.into_bytes(),
            compacted,
        }
    }
}

/// Separates `curl -i` HTTP response headers from the HTML body, keeping only
/// the HTTP status line so the agent still sees 200/404/500 status codes.
fn split_http_headers(text: &str) -> (Option<&str>, &str) {
    if text.starts_with("HTTP/")
        && let Some(pos) = text.find("\r\n\r\n")
    {
        let status = text.lines().next();
        return (status, &text[pos + 4..]);
    }
    (None, text)
}

/// Zero-allocation region selector: prefers `<main>` or `<article>` when it
/// contains meaningful content, dropping outer navbars/sidebars before scanning.
fn select_main_region(html: &str) -> &str {
    for tag in ["main", "article", "body"] {
        if let Some(slice) = extract_tag_inner(html, tag)
            && slice.trim().len() >= 40
        {
            return slice;
        }
    }
    html
}

/// Finds the inner slice between the first `<tag...>` and its last `</tag>`
/// using SIMD `memchr`/`memrchr` with zero heap allocation.
pub(super) fn extract_tag_inner<'a>(html: &'a str, tag: &str) -> Option<&'a str> {
    let bytes = html.as_bytes();
    let tb = tag.as_bytes();
    let tlen = tb.len();

    let mut pos = 0;
    let after_open = loop {
        let rel = memchr(b'<', &bytes[pos..])?;
        let idx = pos + rel;
        let name_start = idx + 1;
        let name_end = name_start + tlen;
        if name_end < bytes.len()
            && bytes[name_start..name_end].eq_ignore_ascii_case(tb)
            && matches!(
                bytes[name_end],
                b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/'
            )
        {
            let gt_rel = memchr(b'>', &bytes[name_end..])?;
            break name_end + gt_rel + 1;
        }
        pos = name_start;
    };

    let mut end_search = bytes.len();
    while end_search > after_open {
        let idx = memrchr(b'<', &bytes[after_open..end_search])? + after_open;
        if idx + 2 + tlen < bytes.len()
            && bytes[idx + 1] == b'/'
            && bytes[idx + 2..idx + 2 + tlen].eq_ignore_ascii_case(tb)
            && matches!(
                bytes[idx + 2 + tlen],
                b'>' | b' ' | b'\t' | b'\n' | b'\r'
            )
        {
            return Some(&html[after_open..idx]);
        }
        end_search = idx;
    }
    None
}

/// Parses a raw tag slice (between `<` and `>`) without any heap allocation.
#[inline]
fn parse_tag_header<'a>(tag_raw: &str, name_buf: &'a mut [u8; 16]) -> (bool, bool, &'a str) {
    let trimmed = tag_raw.trim_ascii();
    let bytes = trimmed.as_bytes();
    if bytes.is_empty() {
        return (false, false, "");
    }
    let is_closing = bytes[0] == b'/';
    let is_self_closing = !is_closing && bytes[bytes.len() - 1] == b'/';
    let rest = if is_closing { &bytes[1..] } else { bytes };
    let mut len = 0;
    while len < rest.len() {
        let b = rest[len];
        if b.is_ascii_whitespace() || b == b'/' {
            break;
        }
        if len < name_buf.len() {
            name_buf[len] = if b.is_ascii() {
                b.to_ascii_lowercase()
            } else {
                b'?'
            };
        }
        len += 1;
    }
    let capped = len.min(name_buf.len());
    let name = std::str::from_utf8(&name_buf[..capped]).unwrap_or("");
    (is_closing, is_self_closing, name)
}

/// Mutable state tracked while scanning HTML tags into Markdown.
struct HtmlScanState<'a> {
    out: String,
    skip_until_tag: Option<&'static str>,
    skip_depth: usize,
    in_pre: bool,
    in_code: bool,
    link_href: Option<&'a str>,
    link_is_fragment: bool,
    link_text: String,
    in_cell: bool,
    cell_buf: String,
    cell_is_header: bool,
    row_has_header: bool,
    table_row: Vec<String>,
}

impl<'a> HtmlScanState<'a> {
    fn new(capacity: usize) -> Self {
        Self {
            out: String::with_capacity(capacity),
            skip_until_tag: None,
            skip_depth: 0,
            in_pre: false,
            in_code: false,
            link_href: None,
            link_is_fragment: false,
            link_text: String::new(),
            in_cell: false,
            cell_buf: String::new(),
            cell_is_header: false,
            row_has_header: false,
            table_row: Vec::new(),
        }
    }

    #[inline]
    fn push_inline_char(&mut self, ch: char) {
        if self.link_href.is_some() {
            self.link_text.push(ch);
        } else if self.in_cell {
            self.cell_buf.push(ch);
        } else {
            self.out.push(ch);
        }
    }

    fn handle_open_tag(&mut self, tag_name: &str, tag_raw: &'a str, is_self_closing: bool) {
        match tag_name {
            "script" | "style" | "noscript" | "svg" | "nav" | "footer" | "aside" | "iframe"
            | "template" | "head"
                if !is_self_closing =>
            {
                self.skip_until_tag = Some(match tag_name {
                    "script" => "script",
                    "style" => "style",
                    "noscript" => "noscript",
                    "svg" => "svg",
                    "nav" => "nav",
                    "footer" => "footer",
                    "aside" => "aside",
                    "iframe" => "iframe",
                    "template" => "template",
                    _ => "head",
                });
                self.skip_depth = 1;
            }
            "pre" => {
                self.in_pre = true;
                ensure_newline(&mut self.out);
                self.out.push_str("```\n");
            }
            "code" if self.in_pre => {
                if let Some(lang) = extract_code_language(tag_raw)
                    && self.out.ends_with("```\n")
                {
                    self.out.pop();
                    self.out.push_str(lang);
                    self.out.push('\n');
                }
            }
            "code" if !self.in_pre => {
                self.in_code = true;
                self.push_inline_char('`');
            }
            "h1" => {
                ensure_newline(&mut self.out);
                self.out.push_str("# ");
            }
            "h2" => {
                ensure_newline(&mut self.out);
                self.out.push_str("## ");
            }
            "h3" => {
                ensure_newline(&mut self.out);
                self.out.push_str("### ");
            }
            "h4" | "h5" | "h6" => {
                ensure_newline(&mut self.out);
                self.out.push_str("#### ");
            }
            "li" => {
                ensure_newline(&mut self.out);
                self.out.push_str("- ");
            }
            "tr" => {
                self.table_row.clear();
                self.row_has_header = false;
                self.in_cell = false;
            }
            "th" | "td" => {
                self.in_cell = true;
                self.cell_is_header = tag_name == "th";
                self.cell_buf.clear();
            }
            "p" | "br" | "div" | "section" => {
                if self.in_cell {
                    if !self.cell_buf.ends_with(' ') && !self.cell_buf.is_empty() {
                        self.cell_buf.push(' ');
                    }
                } else {
                    ensure_newline(&mut self.out);
                }
            }
            "a" => {
                if let Some(href) = extract_attr(tag_raw, "href")
                    && !href.starts_with("javascript:")
                    && href != "#"
                {
                    self.link_text.clear();
                    if self.in_code {
                        let target = if self.in_cell {
                            &mut self.cell_buf
                        } else {
                            &mut self.out
                        };
                        if target.ends_with('`') {
                            target.pop();
                            self.link_text.push('`');
                        }
                    }
                    self.link_is_fragment = href.starts_with('#');
                    self.link_href = Some(href);
                }
            }
            _ => {}
        }
    }

    fn handle_close_tag(&mut self, tag_name: &str) {
        match tag_name {
            "pre" => {
                self.in_pre = false;
                ensure_newline(&mut self.out);
                self.out.push_str("```\n");
            }
            "code" if !self.in_pre && self.in_code => {
                self.in_code = false;
                self.push_inline_char('`');
            }
            "th" | "td" if self.in_cell => {
                self.in_cell = false;
                if self.cell_is_header {
                    self.row_has_header = true;
                }
                let cell = self.cell_buf.trim().replace('|', "\\|");
                self.table_row.push(cell);
                self.cell_buf.clear();
            }
            "tr" => {
                if self.in_cell {
                    self.in_cell = false;
                    let cell = self.cell_buf.trim().replace('|', "\\|");
                    self.table_row.push(cell);
                    self.cell_buf.clear();
                }
                if !self.table_row.is_empty() {
                    ensure_newline(&mut self.out);
                    self.out.push_str("| ");
                    for (idx, cell) in self.table_row.iter().enumerate() {
                        if idx > 0 {
                            self.out.push_str(" | ");
                        }
                        self.out.push_str(cell);
                    }
                    self.out.push_str(" |\n");
                    if self.row_has_header {
                        self.out.push('|');
                        for _ in &self.table_row {
                            self.out.push_str(" --- |");
                        }
                        self.out.push('\n');
                    }
                    self.table_row.clear();
                    self.row_has_header = false;
                }
            }
            "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "p" | "li" | "div" => {
                if !self.in_cell {
                    ensure_newline(&mut self.out);
                }
            }
            "a" => {
                if let Some(href) = self.link_href.take() {
                    let is_frag = self.link_is_fragment;
                    self.link_is_fragment = false;
                    if self.in_code && self.link_text.starts_with('`') {
                        self.link_text.push('`');
                        self.in_code = false;
                    }
                    let label = self.link_text.trim();
                    let is_anchor_glyph = is_frag && matches!(label, "§" | "¶" | "#");
                    if !label.is_empty() && !is_anchor_glyph {
                        let target = if self.in_cell {
                            &mut self.cell_buf
                        } else {
                            &mut self.out
                        };
                        if is_frag || label == href {
                            target.push_str(label);
                        } else {
                            target.push('[');
                            target.push_str(label);
                            target.push_str("](");
                            target.push_str(href);
                            target.push(')');
                        }
                    }
                    self.link_text.clear();
                }
            }
            _ => {}
        }
    }
}

/// Converts an HTML fragment into clean Markdown while skipping noise subtrees.
fn html_to_markdown(html: &str) -> String {
    let mut state = HtmlScanState::new((html.len() / 4).max(256));
    let bytes = html.as_bytes();
    let mut i = 0;
    let mut name_buf = [0u8; 16];

    while i < bytes.len() {
        if let Some(end_tag) = state.skip_until_tag {
            if end_tag == "script" || end_tag == "style" {
                if let Some(end_pos) = find_closing_tag_ci(&html[i..], end_tag) {
                    i += end_pos;
                    state.skip_until_tag = None;
                    state.skip_depth = 0;
                    continue;
                } else {
                    break;
                }
            }
            let Some(lt_rel) = memchr(b'<', &bytes[i..]) else {
                break;
            };
            i += lt_rel;
            let Some(gt_rel) = memchr(b'>', &bytes[i..]) else {
                break;
            };
            let tag_raw = &html[i + 1..i + gt_rel];
            i += gt_rel + 1;

            let (is_closing, is_self_closing, name) = parse_tag_header(tag_raw, &mut name_buf);
            if name == end_tag {
                if is_closing {
                    state.skip_depth = state.skip_depth.saturating_sub(1);
                    if state.skip_depth == 0 {
                        state.skip_until_tag = None;
                    }
                } else if !is_self_closing {
                    state.skip_depth += 1;
                }
            }
            continue;
        }

        if bytes[i] == b'<' {
            if bytes[i..].starts_with(b"<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                } else {
                    break;
                }
            }
            let Some(gt_rel) = memchr(b'>', &bytes[i..]) else {
                break;
            };
            let tag_raw = &html[i + 1..i + gt_rel];
            i += gt_rel + 1;

            let (is_closing, is_self_closing, tag_name) = parse_tag_header(tag_raw, &mut name_buf);
            if !is_closing {
                state.handle_open_tag(tag_name, tag_raw, is_self_closing);
            } else {
                state.handle_close_tag(tag_name);
            }
            continue;
        }

        let next_lt = memchr(b'<', &bytes[i..])
            .map(|p| i + p)
            .unwrap_or(bytes.len());
        let decoded = decode_entities(&html[i..next_lt]);

        if state.link_href.is_some() {
            state.link_text.push_str(&decoded);
        } else if state.in_cell {
            push_collapsed_text(&mut state.cell_buf, &decoded);
        } else if state.in_pre || state.in_code {
            state.out.push_str(&decoded);
        } else {
            push_collapsed_text(&mut state.out, &decoded);
        }
        i = next_lt;
    }

    collapse_blank_lines(&state.out)
}

/// Zero-allocation SIMD scanner for closing `</tag>` inside raw-text `<script>` / `<style>`.
fn find_closing_tag_ci(haystack: &str, tag: &str) -> Option<usize> {
    let bytes = haystack.as_bytes();
    let tb = tag.as_bytes();
    let tlen = tb.len();
    let mut from = 0;

    while from + 2 + tlen < bytes.len() {
        let rel = memchr(b'<', &bytes[from..])?;
        let pos = from + rel;
        if pos + 2 + tlen < bytes.len()
            && bytes[pos + 1] == b'/'
            && bytes[pos + 2..pos + 2 + tlen].eq_ignore_ascii_case(tb)
        {
            let after = pos + 2 + tlen;
            if let Some(gt_rel) = memchr(b'>', &bytes[after..]) {
                if bytes[after..after + gt_rel]
                    .iter()
                    .all(|b| b.is_ascii_whitespace())
                {
                    return Some(after + gt_rel + 1);
                }
            } else {
                return None;
            }
        }
        from = pos + 1;
    }
    None
}

/// Appends `text` to `out` while collapsing consecutive whitespace into single spaces.
fn push_collapsed_text(out: &mut String, text: &str) {
    let mut prev_space = out.ends_with(' ') || out.ends_with('\n') || out.is_empty();
    let bytes = text.as_bytes();
    let mut seg_start = 0;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_whitespace() {
                if seg_start < i {
                    out.push_str(&text[seg_start..i]);
                    prev_space = false;
                }
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                seg_start = i;
            } else {
                i += 1;
            }
        } else {
            let ch = text[i..].chars().next().unwrap();
            let clen = ch.len_utf8();
            if ch.is_whitespace() {
                if seg_start < i {
                    out.push_str(&text[seg_start..i]);
                    prev_space = false;
                }
                if !prev_space {
                    out.push(' ');
                    prev_space = true;
                }
                i += clen;
                seg_start = i;
            } else {
                i += clen;
            }
        }
    }
    if seg_start < bytes.len() {
        out.push_str(&text[seg_start..]);
    }
}

#[inline]
fn ensure_newline(out: &mut String) {
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
}
