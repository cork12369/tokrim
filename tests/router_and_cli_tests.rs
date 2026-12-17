use std::fs;
use std::process::Command;
use tokrim::router::{
    JsonProfile, Pipeline, TargetTool, parse_invocation, select_pipeline, should_bypass,
};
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
fn router_parses_explicit_and_shim_invocations() {
    let explicit_gh = s(&["tkr", "gh", "pr", "view", "42"]);
    assert_eq!(
        parse_invocation(&explicit_gh),
        Some((TargetTool::Gh, s(&["pr", "view", "42"])))
    );

    let explicit_curl = s(&["/usr/local/bin/tkr", "curl", "-s", "https://example.com"]);
    assert_eq!(
        parse_invocation(&explicit_curl),
        Some((TargetTool::Curl, s(&["-s", "https://example.com"])))
    );

    let shim_gh = s(&["/home/dev/.local/bin/gh", "issue", "view", "7"]);
    assert_eq!(
        parse_invocation(&shim_gh),
        Some((TargetTool::Gh, s(&["issue", "view", "7"])))
    );

    let shim_curl = s(&["curl", "https://docs.rs"]);
    assert_eq!(
        parse_invocation(&shim_curl),
        Some((TargetTool::Curl, s(&["https://docs.rs"])))
    );
}

#[test]
fn router_bypasses_machine_and_file_flags() {
    assert!(should_bypass(
        TargetTool::Gh,
        &s(&["api", "repos/a/b", "--jq", ".name"])
    ));
    assert!(should_bypass(
        TargetTool::Gh,
        &s(&["pr", "view", "1", "-q", ".title"])
    ));
    assert!(should_bypass(TargetTool::Gh, &s(&["auth", "status"])));
    assert!(should_bypass(TargetTool::Gh, &s(&["pr", "checkout", "42"])));
    assert!(!should_bypass(TargetTool::Gh, &s(&["pr", "view", "42"])));
    assert!(!should_bypass(TargetTool::Gh, &s(&["api", "repos/a/b"])));

    assert!(should_bypass(
        TargetTool::Curl,
        &s(&["-o", "page.html", "https://example.com"])
    ));
    assert!(should_bypass(
        TargetTool::Curl,
        &s(&["-I", "https://example.com"])
    ));
    assert!(!should_bypass(
        TargetTool::Curl,
        &s(&["-s", "https://example.com"])
    ));
}

#[test]
fn router_selects_expected_pipelines() {
    assert_eq!(
        select_pipeline(TargetTool::Gh, &s(&["pr", "view", "42"]), b"# PR"),
        Pipeline::Markdown
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Gh,
            &s(&["run", "view", "1", "--log-failed"]),
            b"2026-12-10T00:00:00Z err"
        ),
        Pipeline::Logs
    );
    assert_eq!(
        select_pipeline(TargetTool::Gh, &s(&["api", "repos/a/b"]), b"{\"id\":1}"),
        Pipeline::Json(JsonProfile::GitHub)
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Gh,
            &s(&["pr", "view", "--json", "title"]),
            b"{\"title\":\"x\"}"
        ),
        Pipeline::Json(JsonProfile::GitHub)
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Curl,
            &s(&["-s", "https://example.com"]),
            b"<!DOCTYPE html><html></html>"
        ),
        Pipeline::Html
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Curl,
            &s(&["-s", "https://api.search.com"]),
            b"{\"results\":[]}"
        ),
        Pipeline::Json(JsonProfile::Generic)
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Curl,
            &s(&["-sL", "https://api.github.com/repos/BurntSushi/ripgrep"]),
            b"{\"id\":1}"
        ),
        Pipeline::Json(JsonProfile::GitHub)
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Curl,
            &s(&["-sL", "https://gitlab.com/api/v4/projects/1"]),
            b"{\"id\":1}"
        ),
        Pipeline::Json(JsonProfile::GitLab)
    );
    // Non-UTF8 binary payload must always pass through untouched
    assert_eq!(
        select_pipeline(
            TargetTool::Curl,
            &s(&["-s", "https://example.com/bin"]),
            &[0xff, 0xfe, 0x00, 0x80]
        ),
        Pipeline::Passthrough
    );
}

// ============================================================================
// 2. Transformer Fixture Tests (Realistic Benchmarks)
// ============================================================================

#[test]
fn router_supports_wget_pr_diff_and_pr_list() {
    assert_eq!(
        parse_invocation(&s(&["tkr", "wget", "-qO-", "https://example.com"])),
        Some((TargetTool::Wget, s(&["-qO-", "https://example.com"])))
    );
    assert!(should_bypass(
        TargetTool::Wget,
        &s(&["-O", "out.html", "https://example.com"])
    ));
    assert!(!should_bypass(
        TargetTool::Wget,
        &s(&["-qO-", "https://example.com"])
    ));
    assert_eq!(
        select_pipeline(
            TargetTool::Wget,
            &s(&["-qO-", "https://example.com"]),
            b"<html><body><p>hi</p></body></html>"
        ),
        Pipeline::Html
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Gh,
            &s(&["pr", "diff", "42"]),
            b"diff --git a/x b/x"
        ),
        Pipeline::Diff
    );
    assert_eq!(
        select_pipeline(TargetTool::Gh, &s(&["pr", "list"]), b"42\ttitle\tOPEN"),
        Pipeline::List
    );
}

#[test]
fn cli_supports_version_help_and_completions() {
    let tkr_bin = env!("CARGO_BIN_EXE_tkr");

    let ver = Command::new(tkr_bin).arg("--version").output().unwrap();
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains(env!("CARGO_PKG_VERSION")));

    let help = Command::new(tkr_bin).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_out = String::from_utf8_lossy(&help.stdout);
    assert!(help_out.contains("Usage:") && help_out.contains("tkr <gh|glab|kubectl|curl|wget>"));

    let comp = Command::new(tkr_bin)
        .args(["completions", "bash"])
        .output()
        .unwrap();
    assert!(comp.status.success());
    assert!(String::from_utf8_lossy(&comp.stdout).contains("_tkr_completions"));
}

#[test]
fn hook_rewrites_allowlisted_and_rtk_gh_curl_without_breaking_other_tools() {
    use tokrim::hook::rewrite_command;

    assert_eq!(
        rewrite_command("gh pr view 42 -R org/repo"),
        Some("tkr gh pr view 42 -R org/repo".to_string())
    );
    assert_eq!(
        rewrite_command("rtk gh api repos/org/repo"),
        Some("tkr gh api repos/org/repo".to_string())
    );
    assert_eq!(
        rewrite_command("curl -sL \"https://docs.rs/memchr\""),
        Some("tkr curl -sL \"https://docs.rs/memchr\"".to_string())
    );
    assert_eq!(
        rewrite_command("wget -qO- https://example.com"),
        Some("tkr wget -qO- https://example.com".to_string())
    );

    // Must NOT touch other tools, bypassable flags, pipes, redirects, or already-tkr commands
    assert_eq!(rewrite_command("rtk git status"), None);
    assert_eq!(rewrite_command("cargo test"), None);
    assert_eq!(rewrite_command("gh auth status"), None);
    assert_eq!(rewrite_command("gh api repos/a/b --jq .name"), None);
    assert_eq!(
        rewrite_command("curl -o page.html https://example.com"),
        None
    );
    assert_eq!(rewrite_command("gh pr view 1 > out.md"), None);
    assert_eq!(rewrite_command("gh pr view 1 | head -n 5"), None);
    assert_eq!(rewrite_command("tkr gh pr view 1"), None);
}

#[test]
fn router_handles_bundled_curl_flags_and_gh_leading_repo_flag() {
    assert!(should_bypass(
        TargetTool::Curl,
        &s(&["-sI", "https://example.com"])
    ));
    assert!(should_bypass(
        TargetTool::Curl,
        &s(&["-sLo", "out.html", "https://example.com"])
    ));
    assert!(should_bypass(
        TargetTool::Gh,
        &s(&["pr", "view", "42", "--web"])
    ));

    // `-R <owner/repo>` before `pr view` must not confuse positional subcommand detection.
    let gh_leading_r = s(&["-R", "asyncapi/generator", "pr", "view", "2356"]);
    assert!(!should_bypass(TargetTool::Gh, &gh_leading_r));
    assert_eq!(
        select_pipeline(TargetTool::Gh, &gh_leading_r, b"# PR"),
        Pipeline::Markdown
    );
}

#[test]
fn pipe_sniffs_formats_and_respects_explicit_flags() {
    use tokrim::router::sniff_pipe_pipeline;

    assert_eq!(
        sniff_pipe_pipeline(&[], b"{\"results\":[{\"title\":\"ok\"}]}"),
        Pipeline::Json(JsonProfile::Generic)
    );
    assert_eq!(
        sniff_pipe_pipeline(
            &[],
            b"<!DOCTYPE html><html><body><main><p>hi</p></main></body></html>"
        ),
        Pipeline::Html
    );
    assert_eq!(
        sniff_pipe_pipeline(&[], b"diff --git a/Cargo.lock b/Cargo.lock\n"),
        Pipeline::Diff
    );
    assert_eq!(
        sniff_pipe_pipeline(&[], b"2026-12-10T12:00:00Z error: boom\n"),
        Pipeline::Logs
    );
    assert_eq!(
        sniff_pipe_pipeline(
            &[],
            b"<!-- bot -->\n<details><summary>Hi</summary></details>\n"
        ),
        Pipeline::Markdown
    );
    assert_eq!(
        sniff_pipe_pipeline(&[], b"Just plain prose from a script.\n"),
        Pipeline::Passthrough
    );
    // Explicit flag overrides auto-sniffing
    assert_eq!(
        sniff_pipe_pipeline(&s(&["--md"]), b"plain text"),
        Pipeline::Markdown
    );
}

#[test]
fn cli_pipe_compacts_stdin_html_and_json() {
    use std::io::Write;
    use std::process::Stdio;

    let tkr_bin = env!("CARGO_BIN_EXE_tkr");
    let html_fixture = fixture("curl_search.html");

    let mut child = Command::new(tkr_bin)
        .arg("pipe")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn tkr pipe");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&html_fixture)
        .unwrap();
    let out = child.wait_with_output().unwrap();

    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("# memchr"));
    assert!(!stdout.contains("__NEXT_DATA__"));
    assert!(stdout.len() < html_fixture.len() / 2);
}

#[test]
fn router_and_diff_handle_expanded_gh_subcommands_and_generated_files() {
    use tokrim::transformer::diff::DiffTransformer;

    assert!(!should_bypass(TargetTool::Gh, &s(&["pr", "checks", "42"])));
    assert!(!should_bypass(
        TargetTool::Gh,
        &s(&["search", "issues", "tokrim"])
    ));
    assert!(!should_bypass(
        TargetTool::Gh,
        &s(&["release", "view", "v0.4.0"])
    ));
    assert!(!should_bypass(TargetTool::Gh, &s(&["repo", "view"])));
    assert_eq!(
        select_pipeline(
            TargetTool::Gh,
            &s(&["pr", "checks", "42"]),
            b"ci\tpass\t1m\n"
        ),
        Pipeline::List
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Gh,
            &s(&["release", "view", "v0.4.0"]),
            b"## Notes\n"
        ),
        Pipeline::Markdown
    );

    let diff = "diff --git a/dist/app.min.js b/dist/app.min.js\n+minified()\n\
                diff --git a/src/lib.rs b/src/lib.rs\n+pub fn ok() {}\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "diff"]),
    };
    let res = DiffTransformer.transform(diff.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("[tkr: omitted generated diff dist/app.min.js (2 lines)]"));
    assert!(out.contains("+pub fn ok() {}"));
}

#[test]
fn cli_pipe_handles_oversized_json_and_keeps_valid_stdout() {
    use serde_json::{Value, json};
    use std::io::Write;
    use std::process::{Command, Stdio};

    let items: Vec<Value> = (0..800)
        .map(|i| json!({"id": i, "name": format!("release-0.1.{}", i), "notes": "changelog entry"}))
        .collect();
    let payload = serde_json::to_vec(&json!({"crate": "tokrim", "versions": items})).unwrap();
    assert!(payload.len() > 32_768);

    let tmp_spill = std::env::temp_dir().join(format!("tokrim-pipe-json-{}", fastrand::u64(..)));
    let bin = env!("CARGO_BIN_EXE_tkr");
    let mut child = Command::new(bin)
        .args(["pipe", "--json"])
        .env("TOKRIM_SPILL_DIR", &tmp_spill)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn tkr pipe --json");
    child.stdin.take().unwrap().write_all(&payload).unwrap();
    let out = child.wait_with_output().unwrap();

    assert!(out.status.success());
    assert!(out.stdout.len() <= 32_768);
    let parsed: Value = serde_json::from_slice(&out.stdout).expect("stdout must stay valid JSON");
    assert_eq!(parsed["crate"], "tokrim");
    assert_eq!(parsed["_tkr_truncated"], json!(true));
    assert!(parsed["versions"].as_array().unwrap().len() < 800);

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("[tkr: compacted "));
    assert!(stderr.contains("| raw: "));

    let _ = fs::remove_dir_all(&tmp_spill);
}

#[test]
fn router_and_hook_support_glab_allowlist_and_bypass_rules() {
    use tokrim::hook::rewrite_command;

    assert_eq!(
        parse_invocation(&s(&["tkr", "glab", "mr", "view", "42"])),
        Some((TargetTool::Glab, s(&["mr", "view", "42"])))
    );
    assert_eq!(
        parse_invocation(&s(&["glab", "ci", "trace", "100"])),
        Some((TargetTool::Glab, s(&["ci", "trace", "100"])))
    );

    // Interactive TUI, auth, and --web stay bypassed
    assert!(should_bypass(TargetTool::Glab, &s(&["auth", "status"])));
    assert!(should_bypass(TargetTool::Glab, &s(&["ci", "view"])));
    assert!(should_bypass(
        TargetTool::Glab,
        &s(&["mr", "view", "42", "--web"])
    ));

    // Allowlisted subcommands are compacted
    assert!(!should_bypass(
        TargetTool::Glab,
        &s(&["-R", "group/proj", "mr", "diff", "42"])
    ));
    assert!(!should_bypass(
        TargetTool::Glab,
        &s(&["api", "projects/1/merge_requests"])
    ));

    assert_eq!(
        select_pipeline(
            TargetTool::Glab,
            &s(&["api", "projects/1/merge_requests"]),
            b"[]"
        ),
        Pipeline::Json(JsonProfile::GitLab)
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Glab,
            &s(&["mr", "view", "42", "-F", "json"]),
            b"{}"
        ),
        Pipeline::Json(JsonProfile::GitLab)
    );
    assert_eq!(
        select_pipeline(TargetTool::Glab, &s(&["mr", "diff", "42"]), b"diff --git"),
        Pipeline::Diff
    );
    assert_eq!(
        select_pipeline(TargetTool::Glab, &s(&["mr", "list"]), b"1\tfeat\n"),
        Pipeline::List
    );
    assert_eq!(
        select_pipeline(TargetTool::Glab, &s(&["ci", "trace", "100"]), b"log line"),
        Pipeline::Logs
    );
    assert_eq!(
        select_pipeline(TargetTool::Glab, &s(&["mr", "view", "42"]), b"# MR"),
        Pipeline::Markdown
    );

    assert_eq!(
        rewrite_command("glab mr view 42").as_deref(),
        Some("tkr glab mr view 42")
    );
    assert_eq!(rewrite_command("glab ci view"), None);
}

#[test]
fn router_and_hook_support_kubectl_allowlist_and_bypass_rules() {
    use tokrim::hook::rewrite_command;

    assert_eq!(
        parse_invocation(&s(&["tkr", "kubectl", "get", "pods", "-n", "prod"])),
        Some((TargetTool::Kubectl, s(&["get", "pods", "-n", "prod"])))
    );
    assert_eq!(
        parse_invocation(&s(&["kubectl", "logs", "my-pod"])),
        Some((TargetTool::Kubectl, s(&["logs", "my-pod"])))
    );

    // Streaming, interactive, mutating, and custom-format commands stay bypassed
    assert!(should_bypass(
        TargetTool::Kubectl,
        &s(&["logs", "-f", "my-pod"])
    ));
    assert!(should_bypass(
        TargetTool::Kubectl,
        &s(&["get", "pods", "--watch"])
    ));
    assert!(should_bypass(
        TargetTool::Kubectl,
        &s(&["exec", "-it", "my-pod", "--", "sh"])
    ));
    assert!(should_bypass(
        TargetTool::Kubectl,
        &s(&["apply", "-f", "deploy.yaml"])
    ));
    assert!(should_bypass(
        TargetTool::Kubectl,
        &s(&["get", "pods", "-o", "yaml"])
    ));
    assert!(should_bypass(
        TargetTool::Kubectl,
        &s(&["get", "pods", "-o", "jsonpath={.items[*].metadata.name}"])
    ));

    // Read-only allowlisted commands are compacted
    assert!(!should_bypass(
        TargetTool::Kubectl,
        &s(&["-n", "kube-system", "get", "pods", "-o", "json"])
    ));
    assert!(!should_bypass(
        TargetTool::Kubectl,
        &s(&["describe", "pod", "api-123"])
    ));
    assert!(!should_bypass(
        TargetTool::Kubectl,
        &s(&["logs", "api-123", "--tail=200"])
    ));

    assert_eq!(
        select_pipeline(
            TargetTool::Kubectl,
            &s(&["get", "pods", "-o", "json"]),
            b"{}"
        ),
        Pipeline::Json(JsonProfile::Kubernetes)
    );
    assert_eq!(
        select_pipeline(TargetTool::Kubectl, &s(&["logs", "api-123"]), b"log line"),
        Pipeline::Logs
    );
    assert_eq!(
        select_pipeline(
            TargetTool::Kubectl,
            &s(&["get", "pods", "-A"]),
            b"NAMESPACE   NAME\n"
        ),
        Pipeline::List
    );

    assert_eq!(
        rewrite_command("kubectl get pods -n default").as_deref(),
        Some("tkr kubectl get pods -n default")
    );
    assert_eq!(rewrite_command("kubectl logs -f api-123"), None);
    assert_eq!(rewrite_command("kubectl exec -it api-123 -- sh"), None);
}
