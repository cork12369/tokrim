//! Structural JSON compactor for `gh api`, `gh --json`, and HTTP JSON APIs.
//!
//! Parses JSON into `serde_json::Value`, strips empty fields (`null`, `""`, `[]`, `{}`),
//! removes GitHub/GitLab/Kubernetes API boilerplate, and serializes back to compact valid JSON.

use serde_json::{Map, Value};

use crate::router::JsonProfile;
use crate::transformer::markdown;
use crate::transformer::{TransformContext, TransformResult, Transformer};

/// Structural JSON compactor for `gh api`, `gh --json`, and HTTP APIs.
pub struct JsonTransformer {
    pub profile: JsonProfile,
}

impl Transformer for JsonTransformer {
    fn transform(&self, input: &[u8], _ctx: &TransformContext<'_>) -> TransformResult {
        let Ok(mut val) = serde_json::from_slice::<Value>(input) else {
            return TransformResult {
                output: input.to_vec(),
                compacted: false,
            };
        };

        compact_value(&mut val, self.profile);

        let max_bytes = crate::spill::default_max_output_bytes();
        match cap_json_value(&mut val, max_bytes) {
            Ok(out) => {
                let compacted = out.len() != input.len() || out != input;
                TransformResult {
                    output: out,
                    compacted,
                }
            }
            Err(_) => TransformResult {
                output: input.to_vec(),
                compacted: false,
            },
        }
    }
}

/// Serializes `val` and structurally trims the largest arrays when needed so the
/// output fits within `max_bytes` while remaining valid JSON.
///
/// Uses proportional estimation instead of naive repeated halving so large arrays
/// converge in ~2 serializations and utilize the byte budget cleanly, and emits a
/// truncation marker for both top-level objects and truncated top-level arrays.
pub fn cap_json_value(val: &mut Value, max_bytes: usize) -> serde_json::Result<Vec<u8>> {
    let mut out = serde_json::to_vec(val)?;
    if out.len() <= max_bytes {
        return Ok(out);
    }

    let orig_top_array_len = val.as_array().map(Vec::len);
    let mut truncated = false;
    while out.len() > max_bytes {
        if !shrink_largest_array(val, out.len(), max_bytes) {
            break;
        }
        truncated = true;
        out = serde_json::to_vec(val)?;
    }

    if truncated && max_bytes > 48 {
        match val {
            Value::Object(map) => {
                map.insert("_tkr_truncated".to_string(), Value::Bool(true));
                let marked = serde_json::to_vec(map)?;
                if marked.len() <= max_bytes {
                    return Ok(marked);
                }
                map.remove("_tkr_truncated");
            }
            Value::Array(arr) => {
                // Only append a top-level sentinel if the top-level array itself was shortened.
                if let Some(orig_len) = orig_top_array_len
                    && arr.len() < orig_len
                {
                    let mut sentinel = Map::with_capacity(3);
                    sentinel.insert("_tkr_truncated".to_string(), Value::Bool(true));
                    sentinel.insert("shown".to_string(), Value::from(arr.len()));
                    sentinel.insert("total".to_string(), Value::from(orig_len));
                    arr.push(Value::Object(sentinel));
                    let marked = serde_json::to_vec(arr)?;
                    if marked.len() <= max_bytes {
                        return Ok(marked);
                    }
                    // Pop sentinel + one element so the sentinel fits cleanly inside `max_bytes`.
                    arr.pop();
                    if arr.len() > 1 {
                        arr.pop();
                        let mut sentinel = Map::with_capacity(3);
                        sentinel.insert("_tkr_truncated".to_string(), Value::Bool(true));
                        sentinel.insert("shown".to_string(), Value::from(arr.len()));
                        sentinel.insert("total".to_string(), Value::from(orig_len));
                        arr.push(Value::Object(sentinel));
                        let marked = serde_json::to_vec(arr)?;
                        if marked.len() <= max_bytes {
                            return Ok(marked);
                        }
                        arr.pop();
                    }
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

/// Finds the largest multi-element array anywhere in `val` and trims it proportionally
/// toward `max_bytes` (with a safety margin so most inputs converge in 1-2 passes).
fn shrink_largest_array(val: &mut Value, cur_bytes: usize, max_bytes: usize) -> bool {
    let Some(arr) = find_largest_array_mut(val) else {
        return false;
    };
    let len = arr.len();
    if len <= 1 {
        return false;
    }
    // Proportional target (~92% of budget) capped at `len - 1` so we always make progress.
    let target = (len as u128 * max_bytes as u128 * 92 / (cur_bytes as u128 * 100)) as usize;
    let keep = target.clamp(1, len - 1);
    arr.truncate(keep);
    true
}

/// Single-pass mutable search returning the largest `Vec<Value>` in the JSON tree.
fn find_largest_array_mut(val: &mut Value) -> Option<&mut Vec<Value>> {
    match val {
        Value::Array(arr) => {
            let mut best_idx: Option<usize> = None;
            let mut best_len = arr.len();
            for (idx, item) in arr.iter().enumerate() {
                let l = largest_array_len(item);
                if l > best_len {
                    best_len = l;
                    best_idx = Some(idx);
                }
            }
            if let Some(idx) = best_idx {
                find_largest_array_mut(&mut arr[idx])
            } else {
                Some(arr)
            }
        }
        Value::Object(map) => {
            let mut best_key: Option<usize> = None;
            let mut best_len = 0;
            for (idx, child) in map.values().enumerate() {
                let l = largest_array_len(child);
                if l > best_len {
                    best_len = l;
                    best_key = Some(idx);
                }
            }
            let target_idx = best_key?;
            let child = map.values_mut().nth(target_idx)?;
            find_largest_array_mut(child)
        }
        _ => None,
    }
}

fn largest_array_len(val: &Value) -> usize {
    match val {
        Value::Array(arr) => {
            let child_max = arr.iter().map(largest_array_len).max().unwrap_or(0);
            arr.len().max(child_max)
        }
        Value::Object(map) => map.values().map(largest_array_len).max().unwrap_or(0),
        _ => 0,
    }
}

/// Recursively cleans a JSON value in place according to `profile`.
fn compact_value(val: &mut Value, profile: JsonProfile) {
    match val {
        Value::Object(map) => {
            let has_html_url = profile == JsonProfile::GitHub && map.contains_key("html_url");
            let old = std::mem::take(map);
            for (key, mut child) in old {
                if profile == JsonProfile::GitHub {
                    if is_github_noise_key(&key) {
                        continue;
                    }
                    // When an object already carries `html_url`, the sibling API `url`
                    // (e.g. `https://api.github.com/users/...`) is pure hypermedia duplication.
                    if key == "url" && has_html_url {
                        continue;
                    }
                }
                if profile == JsonProfile::GitLab && is_gitlab_noise_key(&key) {
                    continue;
                }
                if profile == JsonProfile::Kubernetes && is_k8s_noise_key(&key) {
                    continue;
                }
                if profile == JsonProfile::Kubernetes
                    && key == "annotations"
                    && let Value::Object(ref mut ann) = child
                {
                    ann.remove("kubectl.kubernetes.io/last-applied-configuration");
                }
                if profile == JsonProfile::GitHub
                    && key == "body"
                    && let Value::String(ref mut s) = child
                {
                    *s = markdown::compact(s);
                }
                if profile == JsonProfile::GitLab
                    && (key == "description" || key == "body")
                    && let Value::String(ref mut s) = child
                {
                    *s = markdown::compact(s);
                }
                if profile == JsonProfile::GitHub
                    && (key == "base" || key == "head")
                    && let Value::Object(ref mut branch_map) = child
                {
                    compact_embedded_repo(branch_map);
                }
                if profile == JsonProfile::GitHub && key == "reactions" {
                    if compact_github_reactions(&mut child) {
                        continue;
                    }
                }
                compact_value(&mut child, profile);
                if profile == JsonProfile::GitHub && is_github_default_noise(&key, &child) {
                    continue;
                }
                if profile == JsonProfile::GitLab && is_gitlab_default_noise(&key, &child) {
                    continue;
                }
                if !is_empty_value(&child) {
                    map.insert(key, child);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr.iter_mut() {
                compact_value(item, profile);
            }
            arr.retain(|item| !is_empty_value(item));
        }
        Value::String(s) if profile == JsonProfile::Generic && s.contains("  ") => {
            collapse_whitespace_in_place(s);
        }
        _ => {}
    }
}

/// Collapses runs of whitespace in `s` into single spaces without allocating an intermediate `Vec`.
fn collapse_whitespace_in_place(s: &mut String) {
    let mut out = String::with_capacity(s.len());
    let mut first = true;
    for part in s.split_whitespace() {
        if !first {
            out.push(' ');
        }
        out.push_str(part);
        first = false;
    }
    *s = out;
}

/// Returns true for `null`, empty arrays, empty objects, and whitespace-only strings.
fn is_empty_value(v: &Value) -> bool {
    match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        Value::String(s) => s.trim().is_empty(),
        _ => false,
    }
}

/// Compacts a GitHub `reactions` object: returns `true` if `total_count == 0` (drop entirely);
/// otherwise removes its hypermedia `url` and all zero-count emoji keys.
fn compact_github_reactions(val: &mut Value) -> bool {
    let Some(map) = val.as_object_mut() else {
        return false;
    };
    if map.get("total_count").and_then(Value::as_u64) == Some(0) {
        return true;
    }
    map.remove("url");
    map.retain(|k, v| k == "total_count" || v.as_u64() != Some(0));
    map.is_empty()
}

/// Returns true for GitHub zero-count or default-false boilerplate fields.
fn is_github_default_noise(key: &str, val: &Value) -> bool {
    match key {
        "site_admin" | "locked" | "default" => val.as_bool() == Some(false),
        "author_association" => val.as_str() == Some("NONE"),
        "sub_issues_summary" => val
            .as_object()
            .is_some_and(|m| m.get("total").and_then(Value::as_u64) == Some(0)),
        "issue_dependencies_summary" => val.as_object().is_some_and(|m| {
            m.get("blocked_by").and_then(Value::as_u64) == Some(0)
                && m.get("blocking").and_then(Value::as_u64) == Some(0)
        }),
        _ => false,
    }
}

/// Trims the duplicated full `repo` object inside a GitHub PR's `base` or `head`
/// down to essential repository identity fields (`id`, `full_name`, `html_url`,
/// `private`, `fork`, `default_branch`).
fn compact_embedded_repo(branch_map: &mut serde_json::Map<String, Value>) {
    if let Some(Value::Object(repo_map)) = branch_map.get_mut("repo") {
        let old = std::mem::take(repo_map);
        for (k, v) in old {
            if matches!(
                k.as_str(),
                "id" | "full_name" | "html_url" | "private" | "fork" | "default_branch"
            ) {
                repo_map.insert(k, v);
            }
        }
    }
}

/// Returns true for Kubernetes boilerplate metadata fields that bloat AI context
/// (`managedFields`, `selfLink`, `uid`, `resourceVersion`, `generation`).
fn is_k8s_noise_key(key: &str) -> bool {
    matches!(
        key,
        "managedFields" | "selfLink" | "uid" | "resourceVersion" | "generation"
    )
}

/// Returns true for GitLab API avatar and hypermedia boilerplate keys.
fn is_gitlab_noise_key(key: &str) -> bool {
    matches!(key, "avatar_url" | "gravatar_id" | "_links")
}

/// Returns true for GitLab zero-count or default-false boilerplate fields.
fn is_gitlab_default_noise(key: &str, val: &Value) -> bool {
    match key {
        "time_stats" => is_zero_time_stats(val),
        "task_completion_status" => val.as_object().is_some_and(|m| {
            m.get("count").and_then(Value::as_u64) == Some(0)
                && m.get("completed_count").and_then(Value::as_u64) == Some(0)
        }),
        "locked" | "imported" => val.as_bool() == Some(false),
        "imported_from" => val.as_str() == Some("none"),
        _ => false,
    }
}

/// Returns true when a GitLab `time_stats` object has zero estimate and zero spent time.
fn is_zero_time_stats(val: &Value) -> bool {
    let Some(map) = val.as_object() else {
        return false;
    };
    let est = map
        .get("time_estimate")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let spent = map
        .get("total_time_spent")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    est == 0 && spent == 0 && map.len() <= 2
}

/// Returns true for GitHub API metadata keys (`node_id`, `avatar_url`, `_links`, `user_view_type`,
/// and secondary `*_url` fields).
fn is_github_noise_key(key: &str) -> bool {
    if matches!(
        key,
        "node_id" | "gravatar_id" | "avatar_url" | "_links" | "user_view_type"
    ) {
        return true;
    }
    if key.ends_with("_url")
        && !matches!(
            key,
            "html_url" | "diff_url" | "patch_url" | "clone_url" | "ssh_url" | "git_url"
        )
    {
        return true;
    }
    false
}
