use stratum_analytics::Engine;
use stratum_types::{
    Analytics, Anomaly, CognitivePhase, EventKind, HarnessKind, LineageEdge, Relation,
    SessionStatus, SessionSummary, TokenUsage, ToolCategory, Trajectory, TrajectoryEvent,
};

fn base_summary(harness: HarnessKind, native_id: &str, title: &str) -> SessionSummary {
    let mut s = SessionSummary::new(harness, native_id, format!("/tmp/{native_id}.jsonl"));
    s.title = title.to_string();
    s.status = SessionStatus::Completed;
    s
}

fn ev(index: u32, kind: EventKind) -> TrajectoryEvent {
    TrajectoryEvent {
        id: format!("ev-{index}"),
        index,
        turn_index: index / 2,
        timestamp_ms: Some(i64::from(index) * 1_000),
        duration_ms: Some(250),
        kind,
    }
}

fn prompt(index: u32, content: &str) -> TrajectoryEvent {
    ev(
        index,
        EventKind::UserPrompt {
            content: content.to_string(),
        },
    )
}

fn reasoning(index: u32, content: &str) -> TrajectoryEvent {
    ev(
        index,
        EventKind::Reasoning {
            content: content.to_string(),
            summary: None,
            phase: None,
            token_count: None,
        },
    )
}

fn tool_call(
    index: u32,
    call_id: &str,
    tool_name: &str,
    category: ToolCategory,
    command: Option<&str>,
    target_path: Option<&str>,
) -> TrajectoryEvent {
    ev(
        index,
        EventKind::ToolCall {
            call_id: call_id.to_string(),
            tool_name: tool_name.to_string(),
            category,
            arguments_preview: "{}".to_string(),
            command: command.map(str::to_string),
            target_path: target_path.map(str::to_string),
            spawn_hint: None,
        },
    )
}

fn tool_result(
    index: u32,
    call_id: &str,
    tool_name: &str,
    is_error: bool,
    exit_code: Option<i32>,
    output: &str,
) -> TrajectoryEvent {
    ev(
        index,
        EventKind::ToolResult {
            call_id: call_id.to_string(),
            tool_name: tool_name.to_string(),
            is_error,
            exit_code,
            output_preview: output.to_string(),
            output_byte_len: output.len(),
            has_more: false,
            diff_preview: None,
        },
    )
}

fn assistant(index: u32, content: &str) -> TrajectoryEvent {
    ev(
        index,
        EventKind::AssistantOutput {
            content: content.to_string(),
        },
    )
}

fn assert_plain_single_sentence(anomaly: &Anomaly) {
    let desc = anomaly.description.trim();
    assert!(!desc.is_empty(), "anomaly description must not be empty");
    assert!(
        !desc.contains('\n'),
        "anomaly description must be single-line: {desc:?}"
    );
    let first = desc.chars().next().unwrap();
    assert!(
        first.is_ascii_uppercase(),
        "anomaly description must start with uppercase letter: {desc:?}"
    );
    assert!(
        desc.ends_with('.'),
        "anomaly description must end with a period: {desc:?}"
    );
    // Should not contain multi-sentence splits like ". " followed by another sentence.
    assert!(
        !desc.contains(". ") && !desc.contains("! ") && !desc.contains("? "),
        "anomaly description must be ONE plain sentence, got: {desc:?}"
    );
}

#[test]
fn classifies_all_seven_cognitive_phases_with_non_sequential_indices() {
    let summary = base_summary(
        HarnessKind::Codex,
        "phases-7",
        "Fix off-by-one pagination bug in query.rs",
    );
    let events = vec![
        prompt(10, "Fix the pagination bug in crates/stratum-core/src/query.rs"),
        // 1. Orient
        reasoning(
            20,
            "Let's inspect the repository layout and read query.rs to understand how pagination works.",
        ),
        tool_call(
            30,
            "c1",
            "read",
            ToolCategory::FileRead,
            None,
            Some("crates/stratum-core/src/query.rs"),
        ),
        tool_result(40, "c1", "read", false, Some(0), "SELECT * FROM sessions LIMIT ?"),
        // 2. Hypothesize
        reasoning(
            50,
            "I suspect the pagination bug is likely caused by negative metadata rowids being counted before LIMIT.",
        ),
        // 3. Plan
        reasoning(
            60,
            "Here is the implementation plan:\n1. Filter out negative metadata rowids in search_global\n2. Add a regression test in store.rs\n3. Run cargo test to verify",
        ),
        // 4. Act
        reasoning(
            70,
            "Let's edit query.rs to apply the fix on the WHERE clause.",
        ),
        tool_call(
            80,
            "c2",
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("crates/stratum-core/src/query.rs"),
        ),
        tool_result(90, "c2", "edit", false, Some(0), "Updated query.rs"),
        // 5. Verify (fails first time)
        reasoning(100, "Let's run cargo test to verify the query change compiles."),
        tool_call(
            110,
            "c3",
            "bash",
            ToolCategory::Shell,
            Some("cargo test -p stratum-core"),
            None,
        ),
        tool_result(
            120,
            "c3",
            "bash",
            true,
            Some(101),
            "error[E0308]: mismatched types in query.rs",
        ),
        // 6. Backtrack
        reasoning(
            130,
            "Wait, actually that failed to compile because rowid is i64, not u32. Instead, let's change approach and filter in SQL.",
        ),
        tool_call(
            140,
            "c4",
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("crates/stratum-core/src/query.rs"),
        ),
        tool_result(150, "c4", "edit", false, Some(0), "Updated query.rs"),
        // Verify again (passes)
        reasoning(160, "Run cargo test again to confirm the fix passes."),
        tool_call(
            170,
            "c5",
            "bash",
            ToolCategory::Shell,
            Some("cargo test -p stratum-core"),
            None,
        ),
        tool_result(180, "c5", "bash", false, Some(0), "test result: ok. 6 passed"),
        // 7. Conclude
        reasoning(
            190,
            "All tests pass with zero warnings. Ready to summarize the changes for the user.",
        ),
        assistant(200, "Fixed global search pagination by filtering metadata rowids before LIMIT."),
    ];

    let insights = Engine.analyze(&Trajectory { summary, events });

    assert_eq!(insights.phases.get(&20), Some(&CognitivePhase::Orient));
    assert_eq!(insights.phases.get(&50), Some(&CognitivePhase::Hypothesize));
    assert_eq!(insights.phases.get(&60), Some(&CognitivePhase::Plan));
    assert_eq!(insights.phases.get(&70), Some(&CognitivePhase::Act));
    assert_eq!(insights.phases.get(&100), Some(&CognitivePhase::Verify));
    assert_eq!(insights.phases.get(&130), Some(&CognitivePhase::Backtrack));
    assert_eq!(insights.phases.get(&160), Some(&CognitivePhase::Verify));
    assert_eq!(insights.phases.get(&190), Some(&CognitivePhase::Conclude));
    assert!(
        insights.anomalies.is_empty(),
        "healthy recovery should have no anomalies"
    );
}

#[test]
fn preserves_existing_reasoning_phases_and_handles_multilingual_utf8() {
    let summary = base_summary(
        HarnessKind::DeepseekHarness,
        "utf8-ja",
        "日本語の軌跡テスト — UTF-8 境界安全性とフェーズ分類",
    );
    let events = vec![
        prompt(0, "src/lib.rs の構造を調査してテストを実行してください。"),
        ev(
            1,
            EventKind::Reasoning {
                content: "まずはディレクトリ構造を確認します。".to_string(),
                summary: None,
                phase: Some(CognitivePhase::Plan), // explicit harness phase must be preserved
                token_count: Some(40),
            },
        ),
        reasoning(
            2,
            "原因はおそらく初期化順序の不整合かもしれません。仮説を立てます。",
        ),
        reasoning(3, "cargo test でテストを実行して検証します。"),
        tool_call(
            4,
            "ja-1",
            "bash",
            ToolCategory::Shell,
            Some("cargo test"),
            None,
        ),
        tool_result(5, "ja-1", "bash", false, Some(0), "ok"),
        reasoning(6, "すべて通過しました。完了したのでまとめます。"),
        assistant(7, "問題なく完了しました。"),
    ];

    let insights = Engine.analyze(&Trajectory { summary, events });
    assert_eq!(insights.phases.get(&1), Some(&CognitivePhase::Plan));
    assert_eq!(insights.phases.get(&2), Some(&CognitivePhase::Hypothesize));
    assert_eq!(insights.phases.get(&3), Some(&CognitivePhase::Verify));
    assert_eq!(insights.phases.get(&6), Some(&CognitivePhase::Conclude));
    assert!(!insights.digest.is_empty());
    assert!(!insights.speech.is_empty());
}

#[test]
fn detects_repeated_shell_failures_with_plain_sentence_description() {
    let summary = base_summary(HarnessKind::ClaudeCode, "shell-loop", "Run unit tests");
    let events = vec![
        prompt(1, "Run the test suite"),
        tool_call(
            2,
            "s1",
            "Bash",
            ToolCategory::Shell,
            Some("export PATH=\"$HOME/.cargo/bin:$PATH\" && cargo test -p core"),
            None,
        ),
        tool_result(3, "s1", "Bash", true, Some(101), "test failed"),
        // Reading a file without editing should not clear the identical failing command counter
        tool_call(
            4,
            "r1",
            "Read",
            ToolCategory::FileRead,
            None,
            Some("src/lib.rs"),
        ),
        tool_result(5, "r1", "Read", false, Some(0), "fn main() {}"),
        tool_call(
            6,
            "s2",
            "Bash",
            ToolCategory::Shell,
            Some("cargo test -p core"),
            None,
        ),
        tool_result(
            7,
            "s2",
            "Bash",
            false,
            Some(101),
            "test failed via exit code",
        ),
        tool_call(
            8,
            "s3",
            "Bash",
            ToolCategory::Shell,
            Some("cd /repo && cargo test -p core"),
            None,
        ),
        tool_result(9, "s3", "Bash", true, Some(101), "test failed"),
        tool_call(
            10,
            "s4",
            "Bash",
            ToolCategory::Shell,
            Some("cargo test -p core"),
            None,
        ),
        tool_result(11, "s4", "Bash", true, Some(101), "test failed"),
    ];

    let insights = Engine.analyze(&Trajectory { summary, events });
    let shell_anom = insights
        .anomalies
        .iter()
        .find(|a| a.kind == "repeated_shell_failure")
        .expect("should detect repeated failing test command");

    assert_eq!(shell_anom.event_index, 2);
    assert!(shell_anom.description.contains("4 times"));
    assert_plain_single_sentence(shell_anom);
}

#[test]
fn detects_edit_test_failure_loop_and_ignores_resolved_two_cycle_fix() {
    let summary = base_summary(HarnessKind::Codex, "edit-loop", "Patch parser.rs");
    let mut events = vec![prompt(0, "Fix parser.rs")];
    let mut idx = 1_u32;

    for cycle in 0..3 {
        let edit_id = format!("e{cycle}");
        events.push(tool_call(
            idx,
            &edit_id,
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("crates/parser/src/parser.rs"),
        ));
        events.push(tool_result(idx + 1, &edit_id, "edit", false, Some(0), "ok"));
        idx += 2;

        // Intermediate non-verification helper command (mkdir) must not break cycle tracking
        let prep_id = format!("m{cycle}");
        events.push(tool_call(
            idx,
            &prep_id,
            "bash",
            ToolCategory::Shell,
            Some("mkdir -p /tmp/test-out"),
            None,
        ));
        events.push(tool_result(idx + 1, &prep_id, "bash", false, Some(0), ""));
        idx += 2;

        let test_id = format!("t{cycle}");
        events.push(tool_call(
            idx,
            &test_id,
            "bash",
            ToolCategory::Shell,
            Some("cargo test -p parser"),
            None,
        ));
        events.push(tool_result(
            idx + 1,
            &test_id,
            "bash",
            true,
            Some(1),
            "assertion failed",
        ));
        idx += 2;
    }

    let insights = Engine.analyze(&Trajectory { summary, events });
    let loop_anom = insights
        .anomalies
        .iter()
        .find(|a| a.kind == "edit_test_loop")
        .expect("should detect 3-cycle edit-test failure loop");
    assert_eq!(loop_anom.event_index, 1);
    assert!(loop_anom.description.contains("src/parser.rs"));
    assert_plain_single_sentence(loop_anom);

    // Control: 2 failed cycles followed by a passing test should NOT emit edit_test_loop
    let ok_summary = base_summary(HarnessKind::Codex, "two-cycle-ok", "Patch parser.rs");
    let ok_events = vec![
        tool_call(
            1,
            "e1",
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("src/parser.rs"),
        ),
        tool_result(2, "e1", "edit", false, Some(0), "ok"),
        tool_call(
            3,
            "t1",
            "bash",
            ToolCategory::Shell,
            Some("cargo test"),
            None,
        ),
        tool_result(4, "t1", "bash", true, Some(1), "fail 1"),
        tool_call(
            5,
            "e2",
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("src/parser.rs"),
        ),
        tool_result(6, "e2", "edit", false, Some(0), "ok"),
        tool_call(
            7,
            "t2",
            "bash",
            ToolCategory::Shell,
            Some("cargo test"),
            None,
        ),
        tool_result(8, "t2", "bash", true, Some(1), "fail 2"),
        tool_call(
            9,
            "e3",
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("src/parser.rs"),
        ),
        tool_result(10, "e3", "edit", false, Some(0), "ok"),
        tool_call(
            11,
            "t3",
            "bash",
            ToolCategory::Shell,
            Some("cargo test"),
            None,
        ),
        tool_result(12, "t3", "bash", false, Some(0), "ok"),
    ];
    let ok_insights = Engine.analyze(&Trajectory {
        summary: ok_summary,
        events: ok_events,
    });
    assert!(!ok_insights
        .anomalies
        .iter()
        .any(|a| a.kind == "edit_test_loop"));
}

#[test]
fn detects_exploration_thrashing_and_long_stalls() {
    // 1. Repetitive target thrashing across 6 steps
    let summary = base_summary(HarnessKind::OpenCode, "thrash-1", "Inspect store");
    let mut events = Vec::new();
    for i in 0..6_u32 {
        let cid = format!("r{i}");
        let path = if i % 2 == 0 {
            "src/store.rs"
        } else {
            "src/lib.rs"
        };
        events.push(tool_call(
            i * 2,
            &cid,
            "read",
            ToolCategory::FileRead,
            None,
            Some(path),
        ));
        events.push(tool_result(i * 2 + 1, &cid, "read", false, Some(0), "..."));
    }
    let insights = Engine.analyze(&Trajectory { summary, events });
    let stall = insights
        .anomalies
        .iter()
        .find(|a| a.kind == "exploration_stall")
        .expect("should flag repetitive file re-reading thrash");
    assert_eq!(stall.event_index, 0);
    assert_plain_single_sentence(stall);

    // 2. Long exploration streak across 11 distinct reads/searches/readonly shell commands
    let summary_long = base_summary(HarnessKind::Pi, "stall-11", "Explore workspace");
    let mut long_events = Vec::new();
    for i in 0..11_u32 {
        let cid = format!("x{i}");
        if i % 3 == 0 {
            long_events.push(tool_call(
                i * 2,
                &cid,
                "bash",
                ToolCategory::Shell,
                Some(&format!("rg pattern_{i} crates/")),
                None,
            ));
        } else {
            long_events.push(tool_call(
                i * 2,
                &cid,
                "read",
                ToolCategory::FileRead,
                None,
                Some(&format!("crates/mod_{i}.rs")),
            ));
        }
        long_events.push(tool_result(i * 2 + 1, &cid, "read", false, Some(0), "..."));
    }
    let long_insights = Engine.analyze(&Trajectory {
        summary: summary_long,
        events: long_events,
    });
    let long_stall = long_insights
        .anomalies
        .iter()
        .find(|a| a.kind == "exploration_stall")
        .expect("should flag 11-step pure exploration streak");
    assert_plain_single_sentence(long_stall);
}

#[test]
fn detects_unverified_edits_only_when_session_finishes_without_checks() {
    // Completed session with edit + passive git status + final output -> unverified_edit
    let summary = base_summary(HarnessKind::ClaudeCode, "unverified-1", "Update config.rs");
    let events = vec![
        prompt(1, "Update timeout in src/config.rs"),
        tool_call(
            2,
            "e1",
            "Edit",
            ToolCategory::FileEdit,
            None,
            Some("src/config.rs"),
        ),
        tool_result(3, "e1", "Edit", false, Some(0), "updated"),
        tool_call(
            4,
            "g1",
            "Bash",
            ToolCategory::Shell,
            Some("git status"),
            None,
        ),
        tool_result(5, "g1", "Bash", false, Some(0), "modified: src/config.rs"),
        assistant(6, "Updated timeout in src/config.rs."),
    ];
    let insights = Engine.analyze(&Trajectory {
        summary,
        events: events.clone(),
    });
    let unv = insights
        .anomalies
        .iter()
        .find(|a| a.kind == "unverified_edit")
        .expect("should detect unverified edit before completion");
    assert_eq!(unv.event_index, 2);
    assert!(unv.description.contains("src/config.rs"));
    assert_plain_single_sentence(unv);

    // Live running session that just performed FileEdit (no AssistantOutput yet) must NOT prematurely flag
    let mut running_summary =
        base_summary(HarnessKind::ClaudeCode, "live-edit", "Update config.rs");
    running_summary.status = SessionStatus::Running;
    let live_events = vec![
        prompt(1, "Update timeout in src/config.rs"),
        tool_call(
            2,
            "e1",
            "Edit",
            ToolCategory::FileEdit,
            None,
            Some("src/config.rs"),
        ),
        tool_result(3, "e1", "Edit", false, Some(0), "updated"),
    ];
    let live_insights = Engine.analyze(&Trajectory {
        summary: running_summary,
        events: live_events,
    });
    assert!(
        !live_insights
            .anomalies
            .iter()
            .any(|a| a.kind == "unverified_edit"),
        "active mid-turn edit must not be flagged before turn finishes"
    );
}

#[test]
fn detects_multi_tool_error_burst_as_single_merged_warning() {
    let summary = base_summary(HarnessKind::MiniSweAgent, "burst-1", "Refactor handlers");
    let events = vec![
        tool_call(
            1,
            "c1",
            "read",
            ToolCategory::FileRead,
            None,
            Some("missing.rs"),
        ),
        tool_result(2, "c1", "read", true, None, "No such file or directory"),
        tool_call(
            3,
            "c2",
            "edit",
            ToolCategory::FileEdit,
            None,
            Some("src/api.rs"),
        ),
        tool_result(4, "c2", "edit", true, None, "oldString not found"),
        tool_call(
            5,
            "c3",
            "bash",
            ToolCategory::Shell,
            Some("cargo check"),
            None,
        ),
        tool_result(6, "c3", "bash", true, Some(101), "compile error"),
        tool_call(7, "c4", "grep", ToolCategory::Search, None, None),
        tool_result(8, "c4", "grep", true, Some(2), "invalid regex"),
    ];

    let insights = Engine.analyze(&Trajectory { summary, events });
    let bursts: Vec<_> = insights
        .anomalies
        .iter()
        .filter(|a| a.kind == "error_burst")
        .collect();
    assert_eq!(
        bursts.len(),
        1,
        "overlapping burst window must merge into one warning"
    );
    assert_eq!(bursts[0].event_index, 1);
    assert_plain_single_sentence(bursts[0]);
}

#[test]
fn clusters_cohort_deterministically_and_computes_cohort_metrics_and_similarity() {
    let make_rust_fix = |id: &str, model: &str, reas: u64, out: u64, passed: bool, reward: f64| {
        let mut s = base_summary(
            HarnessKind::Codex,
            id,
            "Fix FTS5 SQLite pagination query in query.rs",
        );
        s.model = Some(model.to_string());
        s.token_usage = TokenUsage {
            input_tokens: 4_000,
            output_tokens: out,
            reasoning_tokens: reas,
            cached_tokens: 1_000,
            cost_usd: Some(0.04),
        };
        s.resolved = Some(passed);
        s.reward = Some(reward);
        let events = vec![
            prompt(
                1,
                "Fix SQLite FTS5 global search pagination in crates/stratum-core/src/query.rs",
            ),
            reasoning(
                2,
                "Let's read query.rs to inspect the SQLite FTS5 pagination query.",
            ),
            tool_call(
                3,
                "r1",
                "read",
                ToolCategory::FileRead,
                None,
                Some("crates/stratum-core/src/query.rs"),
            ),
            tool_result(4, "r1", "read", false, Some(0), "SELECT ..."),
            reasoning(
                5,
                "Let's edit query.rs to restrict negative metadata rowids.",
            ),
            tool_call(
                6,
                "e1",
                "edit",
                ToolCategory::FileEdit,
                None,
                Some("crates/stratum-core/src/query.rs"),
            ),
            tool_result(7, "e1", "edit", false, Some(0), "patched"),
            reasoning(
                8,
                "Run cargo test to verify the SQLite FTS5 pagination fix.",
            ),
            tool_call(
                9,
                "t1",
                "bash",
                ToolCategory::Shell,
                Some("cargo test -p stratum-core"),
                None,
            ),
            tool_result(10, "t1", "bash", false, Some(0), "ok"),
            assistant(11, "Fixed SQLite FTS5 pagination."),
        ];
        Trajectory { summary: s, events }
    };

    let make_pytest_loop = |id: &str, model: &str, reward: f64| {
        let mut s = base_summary(
            HarnessKind::HfDataset,
            id,
            "Debug pytest authentication token failure",
        );
        s.model = Some(model.to_string());
        // Separate reasoning > output accounting edge case (800 reasoning, 200 visible text)
        s.token_usage = TokenUsage {
            input_tokens: 2_500,
            output_tokens: 200,
            reasoning_tokens: 800,
            cached_tokens: 0,
            cost_usd: None,
        };
        s.resolved = Some(false);
        s.reward = Some(reward);
        let events = vec![
            prompt(1, "Run pytest on tests/test_oauth.py to debug JWT expiry"),
            reasoning(2, "Let's run pytest on tests/test_oauth.py."),
            tool_call(
                3,
                "p1",
                "bash",
                ToolCategory::Shell,
                Some("pytest tests/test_oauth.py"),
                None,
            ),
            tool_result(
                4,
                "p1",
                "bash",
                true,
                Some(1),
                "AssertionError: token expired",
            ),
            tool_call(
                5,
                "p2",
                "bash",
                ToolCategory::Shell,
                Some("pytest tests/test_oauth.py"),
                None,
            ),
            tool_result(
                6,
                "p2",
                "bash",
                true,
                Some(1),
                "AssertionError: token expired",
            ),
            tool_call(
                7,
                "p3",
                "bash",
                ToolCategory::Shell,
                Some("pytest tests/test_oauth.py"),
                None,
            ),
            tool_result(
                8,
                "p3",
                "bash",
                true,
                Some(1),
                "AssertionError: token expired",
            ),
        ];
        Trajectory { summary: s, events }
    };

    let r1 = make_rust_fix("r1", "gpt-6.3-astra", 600, 1_000, true, 1.0);
    let r2 = make_rust_fix("r2", "gpt-6.3-astra", 500, 1_000, true, 1.0);
    let r3 = make_rust_fix("r3", "claude-opus-5-6", 700, 1_000, true, f64::NAN); // NaN reward must be filtered
    let p1 = make_pytest_loop("p1", "qwen-coder", 0.0);
    let p2 = make_pytest_loop("p2", "qwen-coder", 0.0);

    let cohort_input = vec![r1.clone(), p1.clone(), r2.clone(), p2.clone(), r3.clone()];
    let analytics = Engine.cohort(&cohort_input);

    assert_eq!(analytics.session_count, 5);
    assert_eq!(analytics.model_counts.get("gpt-6.3-astra"), Some(&2));
    assert_eq!(analytics.model_counts.get("claude-opus-5-6"), Some(&1));
    assert_eq!(analytics.model_counts.get("qwen-coder"), Some(&2));

    // All reasoning ratios must be finite and strictly within 0.0..=1.0
    assert_eq!(analytics.reasoning_ratios.len(), 5);
    for &ratio in &analytics.reasoning_ratios {
        assert!(
            ratio.is_finite() && (0.0..=1.0).contains(&ratio),
            "invalid ratio: {ratio}"
        );
    }
    // Check separate accounting case (800 reasoning + 200 text = 0.80)
    let p1_insights = Engine.analyze(&p1);
    assert!((p1_insights.reasoning_ratio.unwrap() - 0.80).abs() < 1e-6);

    // Tool errors & anomaly counts
    assert_eq!(analytics.tool_errors.get("bash"), Some(&6));
    assert_eq!(
        analytics.anomaly_counts.get("repeated_shell_failure"),
        Some(&2)
    );

    // Rewards exclude NaN and pass_rate = 3 / 5 = 0.60
    assert_eq!(analytics.rewards.len(), 4);
    assert!(analytics.rewards.iter().all(|r| r.is_finite()));
    assert!((analytics.pass_rate.unwrap() - 0.60).abs() < 1e-6);

    // Cohort clusters: 3 Rust SQLite fixes in largest cluster, 2 Pytest loops in second cluster
    assert_eq!(analytics.clusters.len(), 2);
    assert_eq!(analytics.clusters[0].session_ids.len(), 3);
    assert_eq!(analytics.clusters[1].session_ids.len(), 2);
    assert_ne!(
        analytics.clusters[0].label, analytics.clusters[1].label,
        "cluster labels must be unique for React keys"
    );
    assert!(
        analytics.clusters[0].label.contains("fix & verification"),
        "expected fix & verification cluster label, got: {}",
        analytics.clusters[0].label
    );
    assert!(
        analytics.clusters[1]
            .label
            .to_lowercase()
            .contains("failure loop"),
        "expected failure loop cluster label, got: {}",
        analytics.clusters[1].label
    );

    // Order-independence / determinism check
    let reversed: Vec<_> = cohort_input.iter().cloned().rev().collect();
    let analytics_rev = Engine.cohort(&reversed);
    assert_eq!(analytics.clusters.len(), analytics_rev.clusters.len());
    assert_eq!(
        analytics.clusters[0].session_ids,
        analytics_rev.clusters[0].session_ids
    );
    assert_eq!(
        analytics.clusters[1].session_ids,
        analytics_rev.clusters[1].session_ids
    );

    // Nearest similar trajectories check
    let enriched = Engine.analyze_in_cohort(&r1, &cohort_input);
    assert!(!enriched.similar_sessions.is_empty());
    assert!(enriched
        .similar_sessions
        .iter()
        .all(|s| s.session_id != r1.summary.id && (0.0..=1.0).contains(&s.score)));
    assert!(
        enriched.similar_sessions[0].session_id == r2.summary.id
            || enriched.similar_sessions[0].session_id == r3.summary.id,
        "nearest neighbor to r1 should be r2 or r3, got {:?}",
        enriched.similar_sessions
    );
}

#[test]
fn handles_empty_single_step_and_missing_token_metadata_edge_cases() {
    // 1. Empty cohort
    let empty_cohort = Engine.cohort(&[]);
    assert_eq!(empty_cohort.session_count, 0);
    assert!(empty_cohort.clusters.is_empty());
    assert!(empty_cohort.pass_rate.is_none());

    // 2. Empty trajectory
    let empty_traj = Trajectory {
        summary: base_summary(HarnessKind::Codex, "empty", ""),
        events: Vec::new(),
    };
    let empty_insights = Engine.analyze(&empty_traj);
    assert!(empty_insights.phases.is_empty());
    assert!(empty_insights.anomalies.is_empty());
    assert!(empty_insights.reasoning_ratio.is_none());
    assert!(!empty_insights.digest.is_empty());
    assert!(!empty_insights.speech.is_empty());

    // 3. Single-step trajectory & singleton cohort
    let mut single_summary = base_summary(
        HarnessKind::HfDataset,
        "bench:1",
        "Explain borrow checker lifetime elision",
    );
    single_summary.subagent_count = 1;
    let single_traj = Trajectory {
        summary: single_summary,
        events: vec![
            reasoning(
                0,
                "Let's summarize Rust lifetime elision rules clearly for the user.",
            ),
            ev(
                1,
                EventKind::SubagentSpawn {
                    link: LineageEdge {
                        parent_session_id: "hf:bench:1".to_string(),
                        parent_event_index: 0,
                        child_session_id: "hf:bench:2".to_string(),
                        relation: Relation::NativeSubagent,
                        confidence: 1.0,
                        evidence_reason: "spawned helper".to_string(),
                    },
                },
            ),
            assistant(
                2,
                "Each elided reference in input gets a distinct lifetime parameter.",
            ),
        ],
    };
    let single_insights = Engine.analyze(&single_traj);
    assert_eq!(single_insights.phases.len(), 1);
    let ratio = single_insights
        .reasoning_ratio
        .expect("should estimate reasoning ratio from events when usage metadata is zero");
    assert!((0.0..=1.0).contains(&ratio) && ratio > 0.0);
    assert!(single_insights
        .digest
        .contains("delegated 1 child trajectory"));
    assert!(!single_insights.speech.contains('"') && !single_insights.speech.contains('/'));

    let single_cohort = Engine.cohort(&[single_traj]);
    assert_eq!(single_cohort.session_count, 1);
    assert_eq!(single_cohort.clusters.len(), 1);
    assert!(single_cohort.token_counts[0] > 0);
}

#[test]
fn empty_stubs_do_not_claim_false_similarity_and_aliases_do_not_stutter() {
    let empty_a = Trajectory {
        summary: base_summary(HarnessKind::Codex, "stub-a", "stub-a"),
        events: Vec::new(),
    };
    let empty_b = Trajectory {
        summary: base_summary(HarnessKind::ClaudeCode, "stub-b", "stub-b"),
        events: Vec::new(),
    };
    assert!(
        Engine
            .similar_sessions(&empty_a, &[empty_a.clone(), empty_b.clone()], 5)
            .is_empty(),
        "empty trajectories with zero features must not claim similarity"
    );
    let stub_cohort = Engine.cohort(&[empty_a, empty_b]);
    assert_eq!(stub_cohort.clusters.len(), 2);
    assert_ne!(stub_cohort.clusters[0].label, stub_cohort.clusters[1].label);

    // Alias deduplication: rusqlite + sqlite in prompt must not produce "SQLite SQLite ..."
    let mut s = base_summary(
        HarnessKind::Codex,
        "sqlite-alias",
        "Optimize rusqlite sqlite query",
    );
    s.token_usage = TokenUsage {
        input_tokens: 1_000,
        output_tokens: 500,
        reasoning_tokens: 0, // Claude Code style: output_tokens > 0, reasoning_tokens == 0, with thinking
        cached_tokens: 0,
        cost_usd: None,
    };
    let t = Trajectory {
        summary: s,
        events: vec![
            prompt(0, "Optimize rusqlite sqlite connection pool"),
            reasoning(
                1,
                "Let's inspect the rusqlite connection setup and edit db.rs.",
            ),
            tool_call(
                2,
                "e1",
                "edit",
                ToolCategory::FileEdit,
                None,
                Some("src/db.rs"),
            ),
            tool_result(3, "e1", "edit", false, Some(0), "ok"),
            tool_call(
                4,
                "t1",
                "bash",
                ToolCategory::Shell,
                Some("cargo test"),
                None,
            ),
            tool_result(5, "t1", "bash", false, Some(0), "ok"),
        ],
    };
    let insights = Engine.analyze(&t);
    let ratio = insights
        .reasoning_ratio
        .expect("should estimate thinking share");
    assert!(
        ratio > 0.0 && ratio < 1.0,
        "expected (0, 1) ratio, got {ratio}"
    );

    let c = Engine.cohort(&[t]);
    assert!(
        !c.clusters[0].label.contains("SQLite SQLite")
            && !c.clusters[0].label.to_lowercase().contains("sqlite sqlite"),
        "unexpected stutter in label: {}",
        c.clusters[0].label
    );
}

#[test]
fn parses_json_arguments_command_and_avoids_overlapping_shell_warnings() {
    let summary = base_summary(HarnessKind::Pi, "json-cmd", "Run checks");
    let make_json_shell = |index: u32, call_id: &str, json_args: &str| {
        ev(
            index,
            EventKind::ToolCall {
                call_id: call_id.to_string(),
                tool_name: "bash".to_string(),
                category: ToolCategory::Shell,
                arguments_preview: json_args.to_string(),
                command: None,
                target_path: None,
                spawn_hint: None,
            },
        )
    };
    let events = vec![
        make_json_shell(1, "b0", r#"{"command":"cargo build"}"#),
        tool_result(2, "b0", "bash", true, Some(101), "build error"),
        make_json_shell(3, "t1", r#"{"command":"pytest -q"}"#),
        tool_result(4, "t1", "bash", true, Some(1), "failed"),
        make_json_shell(5, "t2", r#"{"command":"pytest -q"}"#),
        tool_result(6, "t2", "bash", true, Some(1), "failed"),
        make_json_shell(7, "t3", r#"{"command":"pytest -q"}"#),
        tool_result(8, "t3", "bash", true, Some(1), "failed"),
    ];

    let insights = Engine.analyze(&Trajectory { summary, events });
    let shell_warnings: Vec<_> = insights
        .anomalies
        .iter()
        .filter(|a| a.kind == "repeated_shell_failure")
        .collect();
    assert_eq!(
        shell_warnings.len(),
        1,
        "overlapping shell failure streak should emit one warning, got {shell_warnings:?}"
    );
    assert_eq!(shell_warnings[0].event_index, 3);
    assert_plain_single_sentence(shell_warnings[0]);
}

#[test]
fn formats_multi_warning_digest_grammatically_and_strips_markdown_symbols_in_speech() {
    let summary = base_summary(
        HarnessKind::ClaudeCode,
        "multi-warn-tts",
        "[WIP] Refactor ~legacy~ [parser_core.rs](crates/parser/src/parser_core.rs)",
    );
    let mut events = vec![prompt(
        0,
        "Inspect crates/parser/src/ and update [parser_core.rs](src/parser_core.rs) ~old~ logic",
    )];

    // 10 consecutive exploration reads -> triggers `exploration_stall` ("Spent 10 consecutive steps...")
    for i in 0..10_u32 {
        let cid = format!("r{i}");
        let base = 1 + i * 2;
        events.push(tool_call(
            base,
            &cid,
            "Read",
            ToolCategory::FileRead,
            None,
            Some(&format!("crates/parser/src/mod_{i}.rs")),
        ));
        events.push(tool_result(
            base + 1,
            &cid,
            "Read",
            false,
            Some(0),
            "pub fn f() {}",
        ));
    }

    // Follow with an unverified FileEdit + concluding AssistantOutput -> triggers `unverified_edit`
    events.push(tool_call(
        21,
        "e1",
        "Edit",
        ToolCategory::FileEdit,
        None,
        Some("crates/parser/src/parser_core.rs"),
    ));
    events.push(tool_result(22, "e1", "Edit", false, Some(0), "updated"));
    events.push(assistant(23, "Updated parser_core.rs."));

    let insights = Engine.analyze(&Trajectory { summary, events });
    assert_eq!(insights.anomalies.len(), 2);
    assert!(
        insights
            .digest
            .contains("Flagged 2 warnings, including: spent 10 consecutive steps"),
        "expected grammatical multi-warning digest, got: {}",
        insights.digest
    );
    assert!(
        !insights.digest.contains("including that "),
        "digest must not use ungrammatical 'including that' template: {}",
        insights.digest
    );

    for forbidden in ['[', ']', '~', '`', '"', '*', '#', '(', ')', '/', '_'] {
        assert!(
            !insights.speech.contains(forbidden),
            "speech readout must strip {forbidden:?}, got: {}",
            insights.speech
        );
    }
}

#[test]
fn clusters_1000_diverse_sessions_rapidly_and_deterministically() {
    use std::collections::BTreeSet;
    use std::time::{Duration, Instant};

    let mut cohort: Vec<Trajectory> = Vec::with_capacity(1_000);

    // Group A (12 sessions): SQLite FTS5 pagination fix & verification
    for i in 0..12 {
        let id = format!("sqlite-fix-{i:02}");
        let summary = base_summary(
            HarnessKind::Codex,
            &id,
            "Fix SQLite FTS5 pagination query in query.rs",
        );
        let events = vec![
            prompt(
                1,
                "Fix SQLite FTS5 pagination offset in crates/core/src/query.rs",
            ),
            reasoning(
                2,
                "Let's read query.rs and patch the SQLite FTS5 pagination query.",
            ),
            tool_call(
                3,
                "e1",
                "edit",
                ToolCategory::FileEdit,
                None,
                Some("crates/core/src/query.rs"),
            ),
            tool_result(4, "e1", "edit", false, Some(0), "patched"),
            tool_call(
                5,
                "t1",
                "bash",
                ToolCategory::Shell,
                Some("cargo test -p stratum-core"),
                None,
            ),
            tool_result(6, "t1", "bash", false, Some(0), "ok"),
        ];
        cohort.push(Trajectory { summary, events });
    }

    // Group B (8 sessions): Repeated Pytest OAuth failure loop
    for i in 0..8 {
        let id = format!("pytest-oauth-{i:02}");
        let summary = base_summary(
            HarnessKind::HfDataset,
            &id,
            "Debug pytest OAuth JWT signature validation",
        );
        let events = vec![
            prompt(1, "Run pytest on tests/test_oauth_jwt.py"),
            tool_call(
                2,
                "p1",
                "bash",
                ToolCategory::Shell,
                Some("pytest tests/test_oauth_jwt.py"),
                None,
            ),
            tool_result(
                3,
                "p1",
                "bash",
                true,
                Some(1),
                "AssertionError: invalid signature",
            ),
            tool_call(
                4,
                "p2",
                "bash",
                ToolCategory::Shell,
                Some("pytest tests/test_oauth_jwt.py"),
                None,
            ),
            tool_result(
                5,
                "p2",
                "bash",
                true,
                Some(1),
                "AssertionError: invalid signature",
            ),
            tool_call(
                6,
                "p3",
                "bash",
                ToolCategory::Shell,
                Some("pytest tests/test_oauth_jwt.py"),
                None,
            ),
            tool_result(
                7,
                "p3",
                "bash",
                true,
                Some(1),
                "AssertionError: invalid signature",
            ),
        ];
        cohort.push(Trajectory { summary, events });
    }

    // Group C (6 sessions): React TypeScript timeline component edits
    for i in 0..6 {
        let id = format!("react-timeline-{i:02}");
        let summary = base_summary(
            HarnessKind::OpenCode,
            &id,
            "Polish React TypeScript TimelineView virtualization",
        );
        let events = vec![
            prompt(
                1,
                "Improve React TypeScript virtualization in ui/src/TimelineView.tsx",
            ),
            reasoning(2, "Let's update TimelineView.tsx and run vitest."),
            tool_call(
                3,
                "e1",
                "edit",
                ToolCategory::FileEdit,
                None,
                Some("ui/src/TimelineView.tsx"),
            ),
            tool_result(4, "e1", "edit", false, Some(0), "updated"),
            tool_call(
                5,
                "v1",
                "bash",
                ToolCategory::Shell,
                Some("pnpm test"),
                None,
            ),
            tool_result(6, "v1", "bash", false, Some(0), "ok"),
        ];
        cohort.push(Trajectory { summary, events });
    }

    // Remaining 974 sessions: mutually distinct sparse trajectories so ~977 medoids are seeded.
    let harnesses = [
        HarnessKind::Codex,
        HarnessKind::ClaudeCode,
        HarnessKind::OpenCode,
        HarnessKind::Pi,
        HarnessKind::MiniSweAgent,
        HarnessKind::DeepseekHarness,
        HarnessKind::HfDataset,
    ];
    let syll_a = [
        "zeph", "quor", "vint", "krel", "morb", "plax", "drin", "svel", "twor", "glim", "brac",
        "fend", "halv", "juxt", "knop", "lurm",
    ];
    let syll_b = [
        "ashi", "bexo", "cyra", "duno", "ephi", "faro", "gyla", "huxo", "ivra", "joko", "kyla",
        "lumo", "myra", "nexo", "orbi", "pyra",
    ];
    let syll_c = [
        "quant", "risp", "stov", "trux", "ulva", "vorn", "wisp", "xylo", "yawn", "zest", "burl",
        "cove", "dusk", "flax", "gale", "haze",
    ];

    for idx in 0..(1_000 - cohort.len()) {
        let a = syll_a[idx % syll_a.len()];
        let b = syll_b[(idx / syll_a.len()) % syll_b.len()];
        let c = syll_c[(idx / (syll_a.len() * syll_b.len())) % syll_c.len()];
        let tok1 = format!("{a}{b}{idx}");
        let tok2 = format!("{b}{c}{idx}");
        let tok3 = format!("{c}{a}{idx}");
        let ext = ["rs", "py", "ts", "go", "rb", "zig", "sql", "toml"][idx % 8];
        let harness = harnesses[idx % harnesses.len()];
        let id = format!("diverse-{idx:04}");
        let file = format!("pkg_{tok1}/{tok2}.{ext}");
        let cmd = format!("tool_{tok3} --target {tok1}");
        let summary = base_summary(harness, &id, &format!("Investigate {tok1} {tok2} {tok3}"));
        let events = vec![
            prompt(1, &format!("Analyze {tok1} {tok2} behavior in {file}")),
            tool_call(
                2,
                "c1",
                &format!("op_{idx}"),
                if idx % 2 == 0 {
                    ToolCategory::FileRead
                } else {
                    ToolCategory::Shell
                },
                Some(&cmd),
                Some(&file),
            ),
            tool_result(3, "c1", &format!("op_{idx}"), false, Some(0), &tok3),
        ];
        cohort.push(Trajectory { summary, events });
    }

    assert_eq!(cohort.len(), 1_000);

    let t0 = Instant::now();
    let analytics = Engine.cohort(&cohort);
    let elapsed = t0.elapsed();

    assert!(
        elapsed < Duration::from_secs(3),
        "1,000-session diverse cohort took too long: {elapsed:?}"
    );
    assert_eq!(analytics.session_count, 1_000);
    assert_eq!(analytics.clusters.len(), 12);
    assert_eq!(analytics.clusters[0].session_ids.len(), 12);
    assert_eq!(analytics.clusters[1].session_ids.len(), 8);
    assert_eq!(analytics.clusters[2].session_ids.len(), 6);

    let unique_labels: BTreeSet<&str> = analytics
        .clusters
        .iter()
        .map(|c| c.label.as_str())
        .collect();
    assert_eq!(
        unique_labels.len(),
        analytics.clusters.len(),
        "all cluster labels must be unique"
    );

    // Verify strict permutation determinism on reversed 1,000-session input
    let reversed: Vec<Trajectory> = cohort.iter().cloned().rev().collect();
    let analytics_rev = Engine.cohort(&reversed);
    let pairs_fwd: Vec<(&str, &[String])> = analytics
        .clusters
        .iter()
        .map(|c| (c.label.as_str(), c.session_ids.as_slice()))
        .collect();
    let pairs_rev: Vec<(&str, &[String])> = analytics_rev
        .clusters
        .iter()
        .map(|c| (c.label.as_str(), c.session_ids.as_slice()))
        .collect();
    assert_eq!(pairs_fwd, pairs_rev);
}

#[test]
fn direct_engine_call_bounds_clustering_to_recent_sessions() {
    let trajectories: Vec<_> = (0..=stratum_types::COHORT_SAMPLE_LIMIT)
        .map(|i| {
            let mut summary = base_summary(HarnessKind::Codex, &i.to_string(), "same benchmark");
            summary.started_at_ms = i as i64;
            Trajectory {
                summary,
                events: vec![],
            }
        })
        .collect();
    let cohort = Engine.cohort(&trajectories);
    assert_eq!(cohort.session_count, trajectories.len());
    let members = &cohort.clusters[0].session_ids;
    assert_eq!(members.len(), stratum_types::COHORT_SAMPLE_LIMIT);
    assert!(!members.contains(&trajectories[0].summary.id));
}

#[test]
fn profiles_bound_features_and_preserve_order_independent_similarity() {
    let summary = base_summary(HarnessKind::Codex, "large", "Diagnose failed builds");
    let mut events = vec![reasoning(0, "Inspect the test failures")];
    for i in 1..=256 {
        events.push(tool_call(
            i,
            &i.to_string(),
            "read",
            ToolCategory::FileRead,
            None,
            Some(&format!("src/module{i}.rs")),
        ));
    }
    events.push(tool_result(
        257,
        "1",
        "read",
        false,
        Some(1),
        "permission denied",
    ));
    let (insights, target) = Engine.precompute(&summary, &events);
    assert!(insights.similar_sessions.is_empty());
    assert_eq!(target.phase_counts.values().sum::<u64>(), 1);
    assert_eq!(target.tool_errors["read"], 1);
    assert_eq!(target.signature.terms.len(), 96);
    assert!(target
        .signature
        .terms
        .windows(2)
        .all(|pair| pair[0].0 < pair[1].0));
    assert!(target.signature.files.len() <= 4);
    assert!(target.signature.topic_candidates.len() <= 12);

    events.reverse();
    let (_, mut other) = Engine.precompute(&summary, &events);
    assert_eq!(target.signature.minhash, other.signature.minhash);
    assert_eq!(target.signature.terms, other.signature.terms);
    other.id = "codex:copy".into();
    let candidates = [other, target.clone()];
    let neighbors = Engine.similar_profiles(&target, &candidates, 5);
    assert_eq!(neighbors.len(), 1);
    assert_eq!(neighbors[0].session_id, "codex:copy");
    assert!((neighbors[0].score - 1.0).abs() < 1e-5);
    let cohort = Engine.cohort_profiles(&candidates);
    assert_eq!(cohort.clusters.len(), 1);
    assert_eq!(cohort.tool_errors["read"], 2);
}

#[test]
fn very_long_failure_run_is_one_burst() {
    let summary = base_summary(HarnessKind::Codex, "burst", "Inspect failures");
    let events: Vec<_> = (0..5_000)
        .map(|i| {
            let tool = if i % 2 == 0 { "compile" } else { "upload" };
            tool_result(i, "", tool, true, None, "failed")
        })
        .collect();
    let (insights, profile) = Engine.precompute(&summary, &events);
    assert_eq!(profile.anomaly_counts["error_burst"], 1);
    assert_eq!(profile.tool_errors["compile"], 2_500);
    assert_eq!(insights.anomalies[0].event_index, 0);
    assert!(insights.anomalies[0].description.contains("5000"));
}
