use tokrim::router::JsonProfile;
use tokrim::transformer::html::HtmlTransformer;
use tokrim::transformer::json::JsonTransformer;
use tokrim::transformer::{TransformContext, Transformer};

fn s(slice: &[&str]) -> Vec<String> {
    slice.iter().map(|v| (*v).to_string()).collect()
}

fn fixture(name: &str) -> Vec<u8> {
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures");
    path.push(name);
    std::fs::read(path).expect("fixture missing")
}

#[test]
fn json_compacts_github_api_and_embedded_markdown_body() {
    let raw = fixture("gh_api_pr.json");
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["api", "repos/org/dens/pulls/42"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::GitHub,
    }
    .transform(&raw, &ctx);
    let out = String::from_utf8(res.output).expect("valid utf8");

    assert!(res.compacted);
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("must emit valid JSON");
    // Semantic fields preserved
    assert_eq!(parsed["number"], 42);
    assert_eq!(parsed["title"], "feat: add html compactor");
    assert_eq!(parsed["user"]["login"], "octocat");
    assert_eq!(parsed["html_url"], "https://github.com/org/dens/pull/42");
    // Nulls, empties, and GitHub hypermedia bloat stripped
    assert!(parsed.get("milestone").is_none());
    assert!(parsed.get("assignees").is_none());
    assert!(parsed.get("node_id").is_none());
    assert!(parsed["user"].get("followers_url").is_none());
    assert!(parsed.get("statuses_url").is_none());
    // Embedded markdown body also compacted
    let body = parsed["body"].as_str().expect("body string");
    assert!(body.contains("Adds fast HTML compaction."));
    assert!(!body.contains("bot: telemetry"));
    assert!(!body.contains("PHN2Zz4"));
    assert!(
        out.len() * 100 <= raw.len() * 50,
        "expected >=50% reduction, got {} -> {}",
        raw.len(),
        out.len()
    );
}

#[test]
fn json_compacts_http_search_api_cleanly() {
    let raw = fixture("curl_search_api.json");
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-s", "https://api.search.example/v1"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::Generic,
    }
    .transform(&raw, &ctx);
    let out = String::from_utf8(res.output).expect("valid utf8");

    assert!(res.compacted);
    let parsed: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(parsed["results"].as_array().unwrap().len(), 2);
    assert!(parsed.get("next_page_token").is_none());
    assert!(parsed.get("warnings").is_none());
    assert!(parsed.get("meta").is_none());
    assert_eq!(parsed["results"][0]["title"], "memchr - Rust");
}

#[test]
fn html_extracts_main_content_and_preserves_code_blocks() {
    let raw = fixture("curl_search.html");
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-s", "https://docs.rs/memchr"]),
    };
    let res = HtmlTransformer.transform(&raw, &ctx);
    let out = String::from_utf8(res.output).expect("valid utf8");

    assert!(res.compacted);
    // Chrome, scripts, styles, footer stripped
    assert!(!out.contains("__NEXT_DATA__"));
    assert!(!out.contains(".nav { display: flex"));
    assert!(!out.contains("Pricing"));
    assert!(!out.contains("Copyright 2026 Example Corp"));
    // Main content converted to clean markdown
    assert!(out.contains("# memchr — Fast Byte Search"));
    assert!(out.contains("searching bytes & substrings."));
    assert!(out.contains("- Zero-allocation slice scanning"));
    assert!(out.contains("[official documentation](https://docs.rs/memchr)"));
    // Code block preserved and entities decoded
    assert!(out.contains("let pos = memchr::memchr(b'x', haystack); // Option<usize>"));
    assert!(
        out.len() * 100 <= raw.len() * 55,
        "expected >=45% reduction, got {} -> {}",
        raw.len(),
        out.len()
    );
}

#[test]
fn html_handles_multibyte_utf8_inside_skipped_subtrees_without_panicking() {
    // Regression test for panic on `\u{a0}` inside `<nav>`/`<svg>`/`<script>` when skipping.
    let html = "<!DOCTYPE html><html><body><nav>Menu\u{a0}Item</nav><main><p>Real content here for testing.</p></main></body></html>";
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-s", "https://github.com/asyncapi/generator"]),
    };
    let res = HtmlTransformer.transform(html.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("Real content here for testing."));
    assert!(!out.contains("Menu"));
}

#[test]
fn json_preserves_ssh_url_and_git_url_for_github_repos() {
    let raw = br#"{
        "name": "dens",
        "html_url": "https://github.com/org/dens",
        "ssh_url": "git@github.com:org/dens.git",
        "git_url": "git://github.com/org/dens.git",
        "followers_url": "https://api.github.com/users/org/followers"
    }"#;
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["api", "repos/org/dens"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::GitHub,
    }
    .transform(raw, &ctx);
    let parsed: serde_json::Value = serde_json::from_slice(&res.output).unwrap();
    assert_eq!(parsed["ssh_url"], "git@github.com:org/dens.git");
    assert_eq!(parsed["git_url"], "git://github.com/org/dens.git");
    assert!(parsed.get("followers_url").is_none());
}

#[test]
fn html_handles_less_than_inside_script_and_ignores_data_href() {
    let html = "<!DOCTYPE html><html><head><script>if (a < b && c < d) { console.log(1); }</script></head><body><main><p>Read the <a data-href=\"https://wrong.example\" href=\"https://docs.rs/memchr\">official docs</a> carefully.</p></main></body></html>";
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-s", "https://docs.rs/memchr"]),
    };
    let res = HtmlTransformer.transform(html.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("[official docs](https://docs.rs/memchr)"));
    assert!(!out.contains("wrong.example"));
    assert!(!out.contains("console.log"));
}

#[test]
fn json_cap_preserves_valid_json_above_budget_and_handles_nested_arrays() {
    use serde_json::{Value, json};
    use tokrim::transformer::json::cap_json_value;

    let items: Vec<Value> = (0..300)
        .map(|i| json!({"id": i, "num": format!("0.1.{}", i), "yanked": false}))
        .collect();
    let mut val = json!([
        {"meta": "small"},
        {"crate": {"id": "serde_json"}, "versions": items}
    ]);

    let out = cap_json_value(&mut val, 2048).unwrap();
    assert!(out.len() <= 2048);
    let parsed: Value = serde_json::from_slice(&out).expect("capped JSON must remain valid");
    assert_eq!(parsed[1]["crate"]["id"], "serde_json");
    assert!(parsed[1]["versions"].as_array().unwrap().len() < 300);

    let obj_items: Vec<Value> = (0..200).map(|i| json!({"id": i, "name": "item"})).collect();
    let mut obj_val = json!({"crate": "serde_json", "versions": obj_items});
    let obj_out = cap_json_value(&mut obj_val, 1024).unwrap();
    assert!(obj_out.len() <= 1024);
    let obj_parsed: Value = serde_json::from_slice(&obj_out).unwrap();
    assert_eq!(obj_parsed["_tkr_truncated"], json!(true));
}

#[test]
fn html_preserves_tables_code_langs_entities_and_spa_metadata() {
    use tokrim::transformer::html::HtmlTransformer;

    let html = r#"
    <html><body><main>
      <h1>Docs &mdash; Guide &#x2192; v2</h1>
      <pre><code class="language-rust">fn main() {}</code></pre>
      <table>
        <tr><th>Flag</th><th>Meaning</th></tr>
        <tr><td><code>-c</code></td><td>Show comments</td></tr>
      </table>
    </main></body></html>"#;
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-sL", "https://example.com"]),
    };
    let res = HtmlTransformer.transform(html.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("# Docs — Guide → v2"));
    assert!(out.contains("```rust\nfn main() {}\n```"));
    assert!(out.contains("| Flag | Meaning |\n| --- | --- |\n| `-c` | Show comments |"));

    let spa_html = r#"<html><head>
      <title>My SPA App &ndash; Dashboard</title>
      <meta name="description" content="Fast analytics for teams &amp; devs">
    </head><body><div id="root"></div></body></html>"#;
    let spa_res = HtmlTransformer.transform(spa_html.as_bytes(), &ctx);
    let spa_out = String::from_utf8(spa_res.output).unwrap();
    assert!(spa_out.contains("# My SPA App – Dashboard"));
    assert!(spa_out.contains("Fast analytics for teams & devs"));
}

#[test]
fn json_github_strips_links_and_compacts_embedded_pr_repos() {
    use serde_json::{Value, json};

    let raw = serde_json::to_vec(&json!({
        "number": 2356,
        "title": "fix: handle edge case",
        "html_url": "https://github.com/org/repo/pull/2356",
        "_links": {
            "self": {"href": "https://api.github.com/repos/org/repo/pulls/2356"},
            "html": {"href": "https://github.com/org/repo/pull/2356"}
        },
        "base": {
            "ref": "main",
            "sha": "abc123",
            "repo": {
                "id": 1,
                "full_name": "org/repo",
                "html_url": "https://github.com/org/repo",
                "default_branch": "main",
                "description": "Long duplicated repo description",
                "topics": ["rust", "cli"],
                "license": {"key": "mit", "name": "MIT License"}
            }
        },
        "head": {
            "ref": "fix/edge-case",
            "sha": "def456",
            "repo": {
                "id": 2,
                "full_name": "fork/repo",
                "html_url": "https://github.com/fork/repo",
                "fork": true,
                "description": "Long duplicated fork description",
                "topics": ["rust", "cli"]
            }
        }
    }))
    .unwrap();

    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["api", "repos/org/repo/pulls/2356"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::GitHub,
    }
    .transform(&raw, &ctx);
    assert!(res.compacted);

    let parsed: Value = serde_json::from_slice(&res.output).unwrap();
    assert!(parsed.get("_links").is_none());
    assert_eq!(parsed["base"]["ref"], "main");
    assert_eq!(parsed["base"]["repo"]["full_name"], "org/repo");
    assert!(parsed["base"]["repo"].get("topics").is_none());
    assert!(parsed["base"]["repo"].get("license").is_none());
    assert_eq!(parsed["head"]["repo"]["full_name"], "fork/repo");
    assert_eq!(parsed["head"]["repo"]["fork"], true);
    assert!(parsed["head"]["repo"].get("description").is_none());
}

#[test]
fn json_gitlab_compacts_description_and_strips_boilerplate() {
    use serde_json::{Value, json};

    let raw = serde_json::to_vec(&json!({
        "iid": 4562,
        "title": "fix: artifact auth",
        "source_branch": "fix/auth",
        "target_branch": "main",
        "web_url": "https://gitlab.com/gitlab-org/cli/-/merge_requests/4562",
        "description": "<!-- bot-meta -->\n<details>\n<summary>Details</summary>\nFixed token refresh.\n</details>\n",
        "author": {
            "id": 99,
            "username": "dev",
            "avatar_url": "https://secure.gravatar.com/avatar/abc",
            "gravatar_id": "abc"
        },
        "_links": {
            "self": "https://gitlab.com/api/v4/projects/1/merge_requests/4562"
        },
        "time_stats": {
            "time_estimate": 0,
            "total_time_spent": 0,
            "human_time_estimate": null,
            "human_total_time_spent": null
        }
    }))
    .unwrap();

    let ctx = TransformContext {
        tool: "glab",
        args: &s(&["api", "projects/1/merge_requests/4562"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::GitLab,
    }
    .transform(&raw, &ctx);
    assert!(res.compacted);

    let parsed: Value = serde_json::from_slice(&res.output).unwrap();
    assert!(parsed.get("_links").is_none());
    assert!(parsed.get("time_stats").is_none());
    assert!(parsed["author"].get("avatar_url").is_none());
    assert!(parsed["author"].get("gravatar_id").is_none());
    assert_eq!(parsed["iid"], 4562);
    assert_eq!(parsed["source_branch"], "fix/auth");
    assert_eq!(
        parsed["web_url"],
        "https://gitlab.com/gitlab-org/cli/-/merge_requests/4562"
    );
    let desc = parsed["description"].as_str().unwrap();
    assert!(!desc.contains("<!-- bot-meta -->"));
    assert!(desc.contains("### Details"));
    assert!(desc.contains("Fixed token refresh."));
}

#[test]
fn json_kubernetes_strips_managed_fields_and_last_applied_annotation() {
    use serde_json::{Value, json};

    let raw = serde_json::to_vec(&json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": {
            "name": "web-0",
            "namespace": "prod",
            "uid": "1234-5678",
            "resourceVersion": "99999",
            "generation": 2,
            "labels": {"app": "web"},
            "annotations": {
                "kubectl.kubernetes.io/last-applied-configuration": "{\"huge\":\"manifest\"}",
                "prometheus.io/scrape": "true"
            },
            "managedFields": [
                {"manager": "kubectl-client-side-apply", "operation": "Update", "fieldsV1": {"a": 1}}
            ]
        },
        "status": {
            "phase": "Running"
        }
    }))
    .unwrap();

    let ctx = TransformContext {
        tool: "kubectl",
        args: &s(&["get", "pod", "web-0", "-o", "json"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::Kubernetes,
    }
    .transform(&raw, &ctx);
    assert!(res.compacted);

    let parsed: Value = serde_json::from_slice(&res.output).unwrap();
    assert_eq!(parsed["metadata"]["name"], "web-0");
    assert_eq!(parsed["metadata"]["namespace"], "prod");
    assert_eq!(parsed["metadata"]["labels"]["app"], "web");
    assert_eq!(
        parsed["metadata"]["annotations"]["prometheus.io/scrape"],
        "true"
    );
    assert!(
        parsed["metadata"]["annotations"]
            .get("kubectl.kubernetes.io/last-applied-configuration")
            .is_none()
    );
    assert!(parsed["metadata"].get("managedFields").is_none());
    assert!(parsed["metadata"].get("uid").is_none());
    assert!(parsed["metadata"].get("resourceVersion").is_none());
    assert_eq!(parsed["status"]["phase"], "Running");
}

#[test]
fn html_strips_rustdoc_section_anchor_glyphs() {
    use tokrim::transformer::html::HtmlTransformer;

    let html = r##"<html><body><main>
      <h2>Struct Foo <a href="#struct-foo">§</a></h2>
      <p>See <a href="https://docs.rs">docs.rs</a> for details.</p>
    </main></body></html>"##;
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-sL", "https://docs.rs"]),
    };
    let res = HtmlTransformer.transform(html.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(!out.contains("[§]"));
    assert!(out.contains("[docs.rs](https://docs.rs)"));
}

#[test]
fn html_strips_fragment_urls_dedupes_self_links_and_fixes_code_links() {
    let html = r##"<html><body><main>
      <h1><a href="#manifest">The Manifest Format</a></h1>
      <p>Use <code><a href="memmem/index.html">memmem</a></code> and see <a href="https://example.com">https://example.com</a>.</p>
    </main></body></html>"##;
    let ctx = TransformContext {
        tool: "curl",
        args: &s(&["-sL", "https://docs.rs"]),
    };
    let res = HtmlTransformer.transform(html.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("# The Manifest Format"));
    assert!(!out.contains("(#manifest)"));
    assert!(out.contains("[`memmem`](memmem/index.html)"));
    assert!(!out.contains("``[memmem]"));
    assert!(out.contains("see https://example.com."));
    assert!(!out.contains("[https://example.com](https://example.com)"));
}

#[test]
fn json_top_level_array_truncation_emits_explicit_sentinel() {
    use serde_json::{Value, json};
    use tokrim::transformer::json::cap_json_value;

    let mut val = Value::Array(
        (0..40)
            .map(|i| json!({"number": i, "title": format!("Issue title number {} with padding text", i)}))
            .collect(),
    );
    let out = cap_json_value(&mut val, 512).unwrap();
    assert!(out.len() <= 512);
    let parsed: Value = serde_json::from_slice(&out).unwrap();
    let arr = parsed.as_array().unwrap();
    let sentinel = arr.last().unwrap();
    assert_eq!(sentinel["_tkr_truncated"], json!(true));
    assert_eq!(sentinel["total"], json!(40));
    assert_eq!(sentinel["shown"].as_u64().unwrap() as usize, arr.len() - 1);
}

#[test]
fn json_github_strips_zero_reactions_and_redundant_api_url() {
    use serde_json::{Value, json};

    let raw = serde_json::to_vec(&json!({
        "number": 8925,
        "title": "feat: better runtime",
        "url": "https://api.github.com/repos/tokio-rs/tokio/issues/8925",
        "html_url": "https://github.com/tokio-rs/tokio/issues/8925",
        "locked": false,
        "author_association": "NONE",
        "user": {
            "login": "dev",
            "url": "https://api.github.com/users/dev",
            "html_url": "https://github.com/dev",
            "site_admin": false
        },
        "reactions": {
            "url": "https://api.github.com/repos/tokio-rs/tokio/issues/8925/reactions",
            "total_count": 0, "+1": 0, "-1": 0, "laugh": 0, "heart": 0
        },
        "sub_issues_summary": {"total": 0, "completed": 0, "percent_completed": 0}
    }))
    .unwrap();
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["api", "repos/tokio-rs/tokio/issues/8925"]),
    };
    let res = JsonTransformer {
        profile: JsonProfile::GitHub,
    }
    .transform(&raw, &ctx);
    let parsed: Value = serde_json::from_slice(&res.output).unwrap();
    assert!(parsed.get("url").is_none());
    assert!(parsed.get("reactions").is_none());
    assert!(parsed.get("locked").is_none());
    assert!(parsed.get("author_association").is_none());
    assert!(parsed.get("sub_issues_summary").is_none());
    assert!(parsed["user"].get("url").is_none());
    assert!(parsed["user"].get("site_admin").is_none());
    assert_eq!(parsed["html_url"], "https://github.com/tokio-rs/tokio/issues/8925");
}
