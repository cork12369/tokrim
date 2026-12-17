use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use tokrim::spill::{SpillConfig, maybe_spill, prune_expired};

#[test]
fn spill_persists_raw_when_threshold_met_and_sets_0600_perms() {
    let tmp = std::env::temp_dir().join(format!("tokrim-test-spill-{}", fastrand::u64(..)));
    let cfg = SpillConfig {
        dir: tmp.clone(),
        min_raw_bytes: 4096,
        min_saved_bytes: 1024,
        max_output_bytes: 32_768,
        ttl_secs: 3600,
        ..Default::default()
    };

    let raw = vec![b'a'; 6000];
    let compacted = b"short summary\n";

    let outcome = maybe_spill(&raw, compacted, "gh", &cfg).expect("spill ok");
    let path = outcome.spill_path.expect("should spill");
    assert!(path.exists());
    assert_eq!(fs::read(&path).unwrap(), raw);

    #[cfg(unix)]
    {
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let out_str = String::from_utf8(outcome.output).unwrap();
    assert!(out_str.contains("short summary"));
    assert!(out_str.contains("[tkr: compacted"));
    assert!(out_str.contains(&path.display().to_string()));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spill_skips_small_payloads_and_caps_huge_compacted_outputs() {
    let tmp = std::env::temp_dir().join(format!("tokrim-test-cap-{}", fastrand::u64(..)));
    let cfg = SpillConfig {
        dir: tmp.clone(),
        min_raw_bytes: 4096,
        min_saved_bytes: 1024,
        max_output_bytes: 512,
        ttl_secs: 3600,
        ..Default::default()
    };

    // Small payload: no spill
    let small = maybe_spill(b"hello world", b"hello world", "gh", &cfg).unwrap();
    assert!(small.spill_path.is_none());

    // Huge compacted output (> max_output_bytes): Tier-2 soft cap + spill
    let huge_compacted = vec![b'x'; 2048];
    let capped = maybe_spill(&huge_compacted, &huge_compacted, "curl", &cfg).unwrap();
    assert!(capped.spill_path.is_some());
    assert!(
        capped.output.len() < 1024,
        "soft cap should bound output size"
    );

    // TTL cleanup (0 secs expires everything)
    let removed = prune_expired(&tmp, 0).unwrap();
    assert!(removed >= 1);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spill_tier2_prioritizes_middle_error_context_over_naive_head_tail() {
    let tmp = std::env::temp_dir().join(format!("tokrim-test-errcap-{}", fastrand::u64(..)));
    let cfg = SpillConfig {
        dir: tmp.clone(),
        min_raw_bytes: 4096,
        min_saved_bytes: 1024,
        max_output_bytes: 600,
        ttl_secs: 3600,
        ..Default::default()
    };

    // Build a log where the failure is in the exact middle (surrounded by 100+ normal lines).
    let mut log = String::new();
    for i in 0..80 {
        log.push_str(&format!("Compiling crate_{} v0.1.0\n", i));
    }
    log.push_str("error[E0308]: middle failure\n  --> src/lib.rs:42:5\n");
    for i in 80..160 {
        log.push_str(&format!("Running cleanup step {}\n", i));
    }

    let outcome = maybe_spill(log.as_bytes(), log.as_bytes(), "gh", &cfg).unwrap();
    let out_str = String::from_utf8(outcome.output).unwrap();
    assert!(outcome.spill_path.is_some());
    assert!(
        out_str.contains("error[E0308]: middle failure"),
        "Tier-2 cap must preserve middle error lines, got:\n{}",
        out_str
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn init_configures_all_agents_idempotently_and_supports_dry_run() {
    use tokrim::init::{AgentTarget, InitOutcome, apply_to_target};

    let tmp = std::env::temp_dir().join(format!("tokrim-test-init-{}", fastrand::u64(..)));
    fs::create_dir_all(&tmp).unwrap();

    // Pre-populate an existing GEMINI.md (simulating existing RTK rules)
    let gemini_dir = tmp.join(".gemini");
    fs::create_dir_all(&gemini_dir).unwrap();
    let gemini_md = gemini_dir.join("GEMINI.md");
    fs::write(&gemini_md, "## Existing Rules\n- Use rtk git\n").unwrap();

    // Dry-run does not modify anything
    let dry = apply_to_target(&tmp, AgentTarget::Agy, true).unwrap();
    assert_eq!(dry, InitOutcome::WouldModify(gemini_md.clone()));
    assert!(!fs::read_to_string(&gemini_md).unwrap().contains("tkr gh"));

    // First apply appends to existing GEMINI.md; second apply is a no-op
    let first = apply_to_target(&tmp, AgentTarget::Agy, false).unwrap();
    assert_eq!(first, InitOutcome::Appended(gemini_md.clone()));
    let content = fs::read_to_string(&gemini_md).unwrap();
    assert!(content.contains("Use rtk git"));
    assert!(content.contains("tkr gh"));

    let second = apply_to_target(&tmp, AgentTarget::Agy, false).unwrap();
    assert_eq!(second, InitOutcome::AlreadyPresent(gemini_md));

    // Cursor gets YAML frontmatter; Claude/Codex/OpenCode/Windsurf get created cleanly
    for target in [
        AgentTarget::Claude,
        AgentTarget::Codex,
        AgentTarget::OpenCode,
        AgentTarget::Cursor,
        AgentTarget::Windsurf,
    ] {
        let res = apply_to_target(&tmp, target, false).unwrap();
        assert!(matches!(res, InitOutcome::Created(_)));
        let written = fs::read_to_string(tmp.join(target.rel_path())).unwrap();
        assert!(written.contains("tkr gh"));
        if target == AgentTarget::Cursor {
            assert!(written.contains("alwaysApply: true"));
        }
    }

    let _ = fs::remove_dir_all(&tmp);
}

// ============================================================================
// 4. Real Live Binary Integration Tests (No Mocks!)
//    Run with: cargo test -- --ignored
// ============================================================================

#[test]
fn stats_records_and_aggregates_savings() {
    let tmp = std::env::temp_dir().join(format!("tokrim-test-stats-{}", fastrand::u64(..)));
    let path = tmp.join("stats.tsv");

    tokrim::stats::record_to_path(&path, 10_000, 2_000).unwrap();
    tokrim::stats::record_to_path(&path, 4_000, 1_000).unwrap();
    let summary = tokrim::stats::read_from_path(&path).unwrap();
    assert_eq!(summary.runs, 2);
    assert_eq!(summary.raw_bytes, 14_000);
    assert_eq!(summary.compacted_bytes, 3_000);

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn init_hook_installs_agy_plugin_and_merges_claude_settings_safely() {
    use tokrim::init::{AgentTarget, InitOutcome, apply_hook};

    let tmp = std::env::temp_dir().join(format!("tokrim-test-hook-init-{}", fastrand::u64(..)));
    fs::create_dir_all(&tmp).unwrap();

    // 1. Antigravity plugin install + idempotency
    let agy_first = apply_hook(&tmp, AgentTarget::Agy, false).unwrap();
    assert!(matches!(agy_first, InitOutcome::Created(_)));
    let hooks_json =
        fs::read_to_string(tmp.join(".gemini/config/plugins/tokrim/hooks.json")).unwrap();
    assert!(hooks_json.contains("tkr hook antigravity"));
    assert_eq!(
        apply_hook(&tmp, AgentTarget::Agy, false).unwrap(),
        InitOutcome::AlreadyPresent(tmp.join(".gemini/config/plugins/tokrim/hooks.json"))
    );

    // 2. Claude Code settings.json safe merge (preserving existing theme & hooks)
    let claude_dir = tmp.join(".claude");
    fs::create_dir_all(&claude_dir).unwrap();
    let settings_path = claude_dir.join("settings.json");
    fs::write(
        &settings_path,
        r#"{"theme":"dark","hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"existing-hook"}]}]}}"#,
    )
    .unwrap();

    let claude_first = apply_hook(&tmp, AgentTarget::Claude, false).unwrap();
    assert!(matches!(claude_first, InitOutcome::Appended(_)));
    let merged: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    assert_eq!(merged["theme"], "dark");
    let pre = merged["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(pre.len(), 2);
    assert_eq!(pre[0]["hooks"][0]["command"], "existing-hook");
    assert_eq!(pre[1]["hooks"][0]["command"], "tkr hook claude");

    // Idempotent on second run
    assert_eq!(
        apply_hook(&tmp, AgentTarget::Claude, false).unwrap(),
        InitOutcome::AlreadyPresent(settings_path)
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn init_project_appends_to_existing_agents_md_without_overwriting() {
    use tokrim::init::{InitOutcome, apply_to_file};

    let tmp = std::env::temp_dir().join(format!("tokrim-test-proj-{}", fastrand::u64(..)));
    fs::create_dir_all(&tmp).unwrap();
    let agents_md = tmp.join("AGENTS.md");
    fs::write(&agents_md, "# Project Rules\n- Keep tests green.\n").unwrap();

    let first = apply_to_file(&agents_md, false, false).unwrap();
    assert_eq!(first, InitOutcome::Appended(agents_md.clone()));
    let content = fs::read_to_string(&agents_md).unwrap();
    assert!(content.contains("# Project Rules"));
    assert!(content.contains("Keep tests green."));
    assert!(content.contains("tkr gh"));

    let second = apply_to_file(&agents_md, false, false).unwrap();
    assert_eq!(second, InitOutcome::AlreadyPresent(agents_md));

    let _ = fs::remove_dir_all(&tmp);
}

#[cfg(unix)]
#[test]
fn runner_is_executable_rejects_non_executable_files() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = std::env::temp_dir().join(format!("tokrim-test-exec-{}", fastrand::u64(..)));
    fs::create_dir_all(&tmp).unwrap();
    let file = tmp.join("gh");
    fs::write(&file, "#!/bin/sh\n").unwrap();

    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(!tokrim::runner::is_executable(&file));

    fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(tokrim::runner::is_executable(&file));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spill_tier2_reports_accurate_saved_percentage() {
    let tmp = std::env::temp_dir().join(format!("tokrim-test-pct-{}", fastrand::u64(..)));
    let cfg = SpillConfig {
        dir: tmp.clone(),
        min_raw_bytes: 4096,
        min_saved_bytes: 1024,
        max_output_bytes: 400,
        ttl_secs: 3600,
        ..Default::default()
    };

    let huge = vec![b'a'; 2000];
    let outcome = maybe_spill(&huge, &huge, "curl", &cfg).unwrap();
    let out_str = String::from_utf8(outcome.output).unwrap();
    assert!(!out_str.contains("(0% saved)"));
    assert!(out_str.contains("saved)"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn init_code_mode_appends_idempotently_to_existing_rules() {
    use tokrim::init::{AgentTarget, InitOutcome, apply_code_mode_to_target, apply_to_target};

    let tmp = std::env::temp_dir().join(format!("tokrim-test-cm-{}", fastrand::u64(..)));
    fs::create_dir_all(&tmp).unwrap();

    // First add base tkr rules, then append Code Mode rules
    apply_to_target(&tmp, AgentTarget::Claude, false).unwrap();
    let cm_first = apply_code_mode_to_target(&tmp, AgentTarget::Claude, false).unwrap();
    assert!(matches!(cm_first, InitOutcome::Appended(_)));

    let content = fs::read_to_string(tmp.join(AgentTarget::Claude.rel_path())).unwrap();
    assert!(content.contains("tkr gh"));
    assert!(content.contains("## Code Mode (Max Token Efficiency)"));
    assert!(content.contains("| tkr pipe"));

    // Second Code Mode run is a no-op
    let cm_second = apply_code_mode_to_target(&tmp, AgentTarget::Claude, false).unwrap();
    assert!(matches!(cm_second, InitOutcome::AlreadyPresent(_)));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn spill_respects_cap_utf8_on_overflow_false() {
    let tmp_dir = std::env::temp_dir().join(format!("tokrim-json-spill-{}", fastrand::u64(..)));
    let cfg = SpillConfig {
        dir: tmp_dir.clone(),
        min_raw_bytes: 100,
        min_saved_bytes: 10,
        max_output_bytes: 200,
        ttl_secs: 3600,
        pointer_on_stdout: false,
        cap_utf8_on_overflow: false,
        error_focused_cap: false,
    };
    let raw = vec![b'x'; 500];
    let compacted = br#"{"ok":true,"items":[1,2,3]}"#.repeat(10);
    let outcome = maybe_spill(&raw, &compacted, "curl", &cfg).unwrap();
    assert_eq!(outcome.output, compacted);
    assert!(outcome.spill_path.is_some());
    assert!(outcome.pointer.is_some());

    let _ = fs::remove_dir_all(&tmp_dir);
}

#[test]
fn spill_prose_mode_uses_full_budget_even_when_text_mentions_error() {
    let tmp = std::env::temp_dir().join(format!("tokrim-prose-cap-{}", fastrand::u64(..)));
    let cfg = SpillConfig {
        dir: tmp.clone(),
        min_raw_bytes: 4096,
        min_saved_bytes: 1024,
        max_output_bytes: 2000,
        ttl_secs: 3600,
        error_focused_cap: false,
        ..Default::default()
    };
    let mut doc = "Rust documentation paragraph about ownership and lifetimes.\n".repeat(40);
    doc.push_str("Example compiler message: error: cannot borrow as mutable.\n");
    doc.push_str(&"More documentation about iterators and traits.\n".repeat(40));

    let outcome = maybe_spill(doc.as_bytes(), doc.as_bytes(), "curl", &cfg).unwrap();
    let out_str = String::from_utf8(outcome.output).unwrap();
    assert!(!out_str.contains("skipped to error context"));
    assert!(out_str.contains("output capped"));
    assert!(out_str.len() >= 1900, "should use ~full 2KB budget, got {}", out_str.len());

    let _ = fs::remove_dir_all(&tmp);
}
