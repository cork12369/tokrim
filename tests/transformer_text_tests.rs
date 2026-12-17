use tokrim::transformer::logs::LogsTransformer;
use tokrim::transformer::markdown::MarkdownTransformer;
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
fn markdown_compacts_gh_pr_view_and_preserves_code_and_details() {
    let raw = fixture("gh_pr_view.md");
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "view", "42"]),
    };
    let res = MarkdownTransformer.transform(&raw, &ctx);
    let out = String::from_utf8(res.output).expect("valid utf8");

    assert!(res.compacted);
    // Bloat removed
    assert!(!out.contains("bot-telemetry"));
    assert!(!out.contains("img.shields.io"));
    assert!(!out.contains("PHN2Zy"));
    assert!(!out.contains("<svg width=\"24\""));
    // <details> unfolded so review findings are visible
    assert!(out.contains("Review findings (1 critical)"));
    assert!(out.contains("stderr` should be inherited"));
    assert!(!out.contains("<details>"));
    // Code block 100% preserved
    assert!(out.contains("const SVG: &str = \"<svg><path d=\\\"M0 0\\\"/></svg>\";"));
    assert!(out.contains("<!-- keep this inside code block -->"));
    assert!(out.contains("data:image/png;base64,iVBORw0KGgoAAAANSUhEUg=="));
    // Meaningful size reduction
    assert!(
        out.len() * 100 <= raw.len() * 60,
        "expected >=40% reduction, got {} -> {}",
        raw.len(),
        out.len()
    );
}

#[test]
fn logs_compacts_ci_failure_and_keeps_compiler_error() {
    let raw = fixture("gh_run_failed.log");
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["run", "view", "100", "--log-failed"]),
    };
    let res = LogsTransformer.transform(&raw, &ctx);
    let out = String::from_utf8(res.output).expect("valid utf8");

    assert!(res.compacted);
    // Timestamps and ANSI escapes stripped
    assert!(!out.contains("2026-12-10T12:00:01"));
    assert!(!out.contains("\x1b["));
    // Repeated "Downloading crates..." deduplicated
    assert_eq!(out.matches("Downloading crates...").count(), 1);
    // Compiler error preserved verbatim
    assert!(out.contains("error[E0308]: mismatched types"));
    assert!(out.contains("expected `Pipeline`, found integer"));
    assert!(
        out.len() * 100 <= raw.len() * 65,
        "expected >=35% reduction, got {} -> {}",
        raw.len(),
        out.len()
    );
}

#[test]
fn logs_strips_gh_tab_delimited_job_step_and_bom() {
    let raw = "Build\tRun tests\t\u{feff}2026-12-10T12:10:40.1521623Z ##[group]Setup\nBuild\tRun tests\t2026-12-10T12:10:40.1550000Z Compiling dens\nBuild\tRun tests\t2026-12-10T12:10:40.1560000Z error[E0308]: mismatched types\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["run", "view", "1", "--log"]),
    };
    let res = LogsTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("=== Build / Run tests ==="));
    assert!(!out.contains("2026-12-10T12:10:40"));
    assert!(!out.contains("##[group]"));
    assert!(out.contains("error[E0308]: mismatched types"));
}

#[test]
fn markdown_unfolds_quoted_details_with_picture_and_strips_empty_alt_icons() {
    let raw = "![](https://sonarsource.github.io/passed-16px.png '') [0 New issues](https://sonarcloud.io)\n> <details>\n> <summary><strong><picture><img src=\"x\"></picture> Run configuration</strong></summary>\n> <dl><dd>\n> - Mode: Auto\n> </dd></dl>\n> </details>\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "view", "2356", "-c"]),
    };
    let res = MarkdownTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(!out.contains("passed-16px.png"));
    assert!(!out.contains("<picture>"));
    assert!(!out.contains("<dl>"));
    assert!(out.contains("### Run configuration"));
    assert!(out.contains("Mode: Auto"));
}

// ============================================================================
// 3. Spill-to-File Tests
// ============================================================================

#[test]
fn markdown_strips_bot_promo_footers_when_enabled() {
    let raw = "Real review comment.\n\nThanks for using [CodeRabbit](https://coderabbit.ai)! It's free for OSS.\n[![Add Dosu to your team](https://img.shields.io/badge/Add%20Dosu-1f6feb)](https://app.dosu.dev)\n";
    let out = tokrim::transformer::markdown::compact_with_options(raw, true);
    assert!(out.contains("Real review comment."));
    assert!(!out.contains("Thanks for using [CodeRabbit]"));
    assert!(!out.contains("Add Dosu to your team"));
}

#[test]
fn markdown_empty_input_passes_through_as_zero_bytes() {
    assert_eq!(tokrim::transformer::markdown::compact(""), "");
    assert_eq!(tokrim::transformer::markdown::compact("   \n\n"), "");
}

#[test]
fn diff_omits_lockfiles_and_preserves_source_code_diffs() {
    use tokrim::transformer::diff::DiffTransformer;

    let raw = "\
diff --git a/Cargo.lock b/Cargo.lock
index 1111111..2222222 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1,4 +1,4 @@
 [[package]]
 name = \"serde\"
-version = \"1.0.0\"
+version = \"1.0.1\"
diff --git a/src/main.rs b/src/main.rs
index 3333333..4444444 100644
--- a/src/main.rs
+++ b/src/main.rs
@@ -1,3 +1,3 @@
-fn old() {}
+fn new() {}
";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "diff", "42"]),
    };
    let res = DiffTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(res.compacted);
    assert!(out.contains("[tkr: omitted lockfile diff Cargo.lock"));
    assert!(!out.contains("version = \"1.0.1\""));
    assert!(out.contains("diff --git a/src/main.rs b/src/main.rs"));
    assert!(out.contains("+fn new() {}"));
}

#[test]
fn list_compacts_tabular_gh_output() {
    use tokrim::transformer::list::ListTransformer;

    let raw = "42\tfeat: add tkr init\tOPEN\t\t\t2026-12-10T00:00:00Z\n43\tfix: bug\tMERGED\t\t2026-12-10T01:00:00Z\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "list"]),
    };
    let res = ListTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(res.compacted);
    assert!(out.contains("42\tfeat: add tkr init\tOPEN"));
    assert!(out.contains("43\tfix: bug\tMERGED"));
}

#[test]
fn markdown_handles_uppercase_svg_and_summary_with_attributes() {
    let raw = "<SVG width=\"16\"><path/></SVG>\n<details>\n<summary class=\"x\">Check details</summary>\nFound bug\n</details>\n";
    let out = tokrim::transformer::markdown::compact(raw);
    assert!(!out.contains("<SVG"));
    assert!(out.contains("### Check details"));
    assert!(out.contains("Found bug"));
}

#[test]
fn logs_strips_ansi_osc_hyperlinks() {
    let raw = b"\x1b]8;;https://example.com\x1b\\Click here\x1b]8;;\x1b\\\nerror: failed\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["run", "view", "1", "--log"]),
    };
    let res = LogsTransformer.transform(raw, &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("Click here"));
    assert!(!out.contains("\x1b]"));
    assert!(out.contains("error: failed"));
}

#[test]
fn list_trims_iso_timestamps_and_shrinks_piped_gh_pr_list() {
    use tokrim::transformer::list::ListTransformer;

    let raw = "2350\tfix: clear stop event\tzdantea:fix/ws\tOPEN\t2026-12-06T20:08:21Z\n\
               2347\tci: prevent duplicate prs\tuser:fix/docs\tOPEN\t2026-12-05T10:33:40Z\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "list"]),
    };
    let res = ListTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(res.compacted);
    assert!(out.len() < raw.len());
    assert!(out.contains("2026-12-06\n"));
    assert!(!out.contains("T20:08:21Z"));
}

#[test]
fn pr_checks_summarizes_passing_and_preserves_failing_with_urls() {
    use tokrim::transformer::list::ListTransformer;

    let all_green = "\
Analyze (actions)\tpass\t40s\thttps://github.com/org/repo/actions/runs/1/job/10\t\n\
Lint\tpass\t12s\thttps://github.com/org/repo/actions/runs/1/job/11\t\n\
CodeRabbit\tskipping\t0\thttps://app.coderabbit.ai/pr/1\t\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["-R", "org/repo", "pr", "checks", "2356"]),
    };
    let green_res = ListTransformer.transform(all_green.as_bytes(), &ctx);
    let green_out = String::from_utf8(green_res.output).unwrap();
    assert!(green_res.compacted);
    assert_eq!(green_out, "Checks: 2 passed, 1 skipped\n");

    let mixed = "\
Analyze (actions)\tpass\t40s\thttps://github.com/org/repo/actions/runs/1/job/10\t\n\
Unit tests (ubuntu)\tfail\t1m12s\thttps://github.com/org/repo/actions/runs/2/job/20\t\n\
Acceptance tests (py)\tpending\t0\thttps://github.com/org/repo/actions/runs/2/job/21\t\n\
CodeRabbit\tskipping\t0\thttps://app.coderabbit.ai/pr/1\t\n";
    let mixed_res = ListTransformer.transform(mixed.as_bytes(), &ctx);
    let mixed_out = String::from_utf8(mixed_res.output).unwrap();
    assert!(mixed_out.contains(
        "Unit tests (ubuntu)\tfail\t1m12s\thttps://github.com/org/repo/actions/runs/2/job/20"
    ));
    assert!(mixed_out.contains(
        "Acceptance tests (py)\tpending\t0\thttps://github.com/org/repo/actions/runs/2/job/21"
    ));
    assert!(!mixed_out.contains("job/10"));
    assert!(mixed_out.ends_with("Checks: 1 passed, 1 skipped, 2 attention\n"));
}

#[test]
fn list_compacts_kubectl_space_padded_tables_losslessly() {
    use tokrim::transformer::list::ListTransformer;

    let raw = "\
NAME                          READY   STATUS             RESTARTS        AGE\n\
web-deployment-7d9f8b-abcde   1/1     Running            0               5d\n\
worker-0                      0/1     CrashLoopBackOff   4 (12m ago)     1h\n";
    let ctx = TransformContext {
        tool: "kubectl",
        args: &s(&["get", "pods"]),
    };
    let res = ListTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(res.compacted);
    assert!(out.len() < raw.len());
    assert!(out.contains("NAME\tREADY\tSTATUS\tRESTARTS\tAGE\n"));
    assert!(out.contains("worker-0\t0/1\tCrashLoopBackOff\t4 (12m ago)\t1h\n"));
}

#[test]
fn describe_compacts_kubectl_describe_output_losslessly() {
    use tokrim::transformer::describe::DescribeTransformer;

    let raw = concat!(
        "Name:                 coredns-abc\n",
        "Namespace:            kube-system\n",
        "Priority:             2000000000\n",
        "Annotations:          <none>\n",
        "                      kubectl.kubernetes.io/last-applied-configuration: {\"kind\":\"Pod\"}\n",
        "IP:                   \n",
        "Taints:               <none>\n",
        "Containers:\n",
        "  coredns:\n",
        "    Image:            registry.k8s.io/coredns/coredns:v1.14.2\n",
        "    Container ID:     \n",
        "Events:\n",
        "  Type    Reason     Age   From               Message\n",
        "  Normal  Scheduled  14s   default-scheduler  Successfully assigned pod\n",
    );

    let ctx = TransformContext {
        tool: "kubectl",
        args: &s(&["describe", "pod", "coredns-abc"]),
    };
    let res = DescribeTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(res.compacted);
    assert!(out.len() < raw.len());
    assert!(out.contains("Name: coredns-abc\n"));
    assert!(out.contains("  coredns:\n    Image: registry.k8s.io/coredns/coredns:v1.14.2\n"));
    assert!(out.contains("kubectl.kubernetes.io/last-applied-configuration: <omitted>\n"));
    assert!(!out.contains("<none>"));
    assert!(!out.contains("Container ID:"));
    assert!(
        out.contains(
            "  Normal | Scheduled | 14s | default-scheduler | Successfully assigned pod\n"
        )
    );
}

#[test]
fn list_deduplicates_glab_mr_and_release_columns() {
    use tokrim::transformer::list::ListTransformer;

    let raw = "\
!4785\tgitlab-org/cli!4785\tchore(deps): update\t(main) <- (renovate/jwt)\n\
v1.140.0\tv1.140.0\tabout 1 day ago\n";
    let ctx = TransformContext {
        tool: "glab",
        args: &s(&["mr", "list"]),
    };
    let res = ListTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(res.compacted);
    assert!(out.contains("gitlab-org/cli!4785\tchore(deps): update\t(main) <- (renovate/jwt)\n"));
    assert!(out.contains("v1.140.0\t1 day ago\n"));
}

#[test]
fn diff_omits_modern_lockfiles_and_generated_code() {
    use tokrim::transformer::diff::DiffTransformer;

    let raw = "\
diff --git a/uv.lock b/uv.lock
index 111..222 100644
--- a/uv.lock
+++ b/uv.lock
@@ -1,2 +1,2 @@
-version = 1
+version = 2
diff --git a/proto/api_pb2.py b/proto/api_pb2.py
index 333..444 100644
--- a/proto/api_pb2.py
+++ b/proto/api_pb2.py
@@ -1,2 +1,2 @@
-a = 1
+a = 2
";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["pr", "diff", "99"]),
    };
    let res = DiffTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(out.contains("[tkr: omitted lockfile diff uv.lock"));
    assert!(out.contains("[tkr: omitted generated diff proto/api_pb2.py"));
}

#[test]
fn logs_strips_offset_timestamps_and_debug_lines() {
    let raw = "2026-12-17T10:15:41.123+00:00 ##[debug]internal runner trace\n\
               2026-12-17T10:15:41.456+08:00 \x1b(Berror: real failure\n";
    let ctx = TransformContext {
        tool: "gh",
        args: &s(&["run", "view", "1", "--log"]),
    };
    let res = LogsTransformer.transform(raw.as_bytes(), &ctx);
    let out = String::from_utf8(res.output).unwrap();
    assert!(!out.contains("internal runner trace"));
    assert!(!out.contains("2026-12-17T10:15"));
    assert!(!out.contains("\x1b(B"));
    assert_eq!(out, "error: real failure\n");
}
