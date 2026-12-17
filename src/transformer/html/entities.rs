//! HTML entity decoding, tag attribute extraction, and SPA metadata helpers.

use std::borrow::Cow;
use memchr::memchr;

use super::extract_tag_inner;

/// Case-insensitively extracts an attribute value (`attr="val"`, `attr='val'`, or unquoted)
/// from a raw tag without allocating temporary lowercased strings.
pub(super) fn extract_attr<'a>(tag_raw: &'a str, attr: &str) -> Option<&'a str> {
    let bytes = tag_raw.as_bytes();
    let attr_b = attr.as_bytes();
    let n = attr_b.len();
    if bytes.len() <= n {
        return None;
    }

    let mut pos = 0;
    while pos + n < bytes.len() {
        let Some(eq_rel) = memchr(b'=', &bytes[pos..]) else {
            return None;
        };
        let eq = pos + eq_rel;
        if eq >= n {
            let start = eq - n;
            let prev_ok = start == 0 || bytes[start - 1].is_ascii_whitespace();
            if prev_ok && bytes[start..eq].eq_ignore_ascii_case(attr_b) {
                let rest = tag_raw[eq + 1..].trim_start();
                let first = *rest.as_bytes().first()?;
                if first == b'"' || first == b'\'' {
                    let inner = &rest[1..];
                    let end = memchr(first, inner.as_bytes())?;
                    return Some(&inner[..end]);
                } else {
                    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                    return Some(&rest[..end]);
                }
            }
        }
        pos = eq + 1;
    }
    None
}

/// Extracts `language-xxx` or `lang-xxx` from `<code class="...">`.
pub(super) fn extract_code_language(tag_raw: &str) -> Option<&str> {
    let class_attr = extract_attr(tag_raw, "class")?;
    for token in class_attr.split_whitespace() {
        if let Some(lang) = token
            .strip_prefix("language-")
            .or_else(|| token.strip_prefix("lang-"))
            && !lang.is_empty()
            && lang
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'+'))
        {
            return Some(lang);
        }
    }
    None
}

/// Extracts `<title>` and `<meta name="description">` / `og:description` for JS-rendered SPAs.
pub(super) fn extract_spa_metadata(html: &str) -> String {
    let mut parts = Vec::new();

    if let Some(title) = extract_tag_inner(html, "title") {
        let clean = decode_entities(title.trim());
        if !clean.trim().is_empty() {
            parts.push(format!("# {}", clean.trim()));
        }
    }

    let bytes = html.as_bytes();
    let mut pos = 0;
    while pos < bytes.len() {
        let Some(lt_rel) = memchr(b'<', &bytes[pos..]) else {
            break;
        };
        let start = pos + lt_rel;
        if start + 5 <= bytes.len()
            && bytes[start + 1..start + 5].eq_ignore_ascii_case(b"meta")
            && matches!(
                bytes.get(start + 5).copied(),
                Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'>')
            )
        {
            let Some(gt_rel) = memchr(b'>', &bytes[start..]) else {
                break;
            };
            let tag_raw = &html[start + 1..start + gt_rel];
            let name = extract_attr(tag_raw, "name")
                .or_else(|| extract_attr(tag_raw, "property"))
                .unwrap_or("");
            if (name.eq_ignore_ascii_case("description")
                || name.eq_ignore_ascii_case("og:description"))
                && let Some(content) = extract_attr(tag_raw, "content")
            {
                let clean = decode_entities(content.trim());
                if !clean.trim().is_empty() {
                    parts.push(clean.trim().to_string());
                }
            }
            pos = start + gt_rel + 1;
        } else {
            pos = start + 1;
        }
    }

    if parts.is_empty() {
        String::new()
    } else {
        parts.join("\n\n") + "\n"
    }
}

/// Decodes common named and numeric HTML entities without allocating when `&` is absent.
pub(super) fn decode_entities(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first_amp) = memchr(b'&', bytes) else {
        return Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..first_amp]);
    let mut rest = &s[first_amp..];
    while let Some(amp) = memchr(b'&', rest.as_bytes()) {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let search_lim = after.len().min(11);
        if let Some(semi) = memchr(b';', &after.as_bytes()[..search_lim]) {
            let tok = &after[..semi];
            if let Some(ch) = decode_entity_token(tok) {
                out.push_str(ch);
                rest = &after[semi + 1..];
                continue;
            }
            if let Some(ch) = decode_numeric_entity(tok) {
                out.push(ch);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    Cow::Owned(out)
}

fn decode_numeric_entity(tok: &str) -> Option<char> {
    let num_str = tok.strip_prefix('#')?;
    let code = if let Some(hex) = num_str
        .strip_prefix('x')
        .or_else(|| num_str.strip_prefix('X'))
    {
        u32::from_str_radix(hex, 16).ok()?
    } else {
        num_str.parse::<u32>().ok()?
    };
    if code == 0 {
        return None;
    }
    char::from_u32(code)
}

fn decode_entity_token(tok: &str) -> Option<&'static str> {
    match tok {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" | "#39" | "#x27" | "#X27" => Some("'"),
        "nbsp" | "ensp" | "emsp" => Some(" "),
        "mdash" => Some("—"),
        "ndash" => Some("–"),
        "hellip" => Some("…"),
        "rsquo" | "lsquo" => Some("'"),
        "rdquo" | "ldquo" => Some("\""),
        "rarr" => Some("→"),
        "larr" => Some("←"),
        "copy" => Some("©"),
        "reg" => Some("®"),
        "trade" => Some("™"),
        "times" => Some("×"),
        "middot" => Some("·"),
        "bull" => Some("•"),
        _ => None,
    }
}
