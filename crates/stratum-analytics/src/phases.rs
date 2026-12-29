use std::collections::{BTreeMap, HashMap};
use stratum_types::{CognitivePhase, EventKind, ToolCategory, TrajectoryEvent};

use crate::util::{
    extract_shell_command, is_readonly_shell_command, is_result_error, is_verification_command,
};

const ALL_PHASES: [CognitivePhase; 7] = [
    CognitivePhase::Orient,
    CognitivePhase::Hypothesize,
    CognitivePhase::Plan,
    CognitivePhase::Act,
    CognitivePhase::Verify,
    CognitivePhase::Backtrack,
    CognitivePhase::Conclude,
];

fn idx(phase: CognitivePhase) -> usize {
    match phase {
        CognitivePhase::Orient => 0,
        CognitivePhase::Hypothesize => 1,
        CognitivePhase::Plan => 2,
        CognitivePhase::Act => 3,
        CognitivePhase::Verify => 4,
        CognitivePhase::Backtrack => 5,
        CognitivePhase::Conclude => 6,
    }
}

/// Classifies every `Reasoning` event in `trajectory` into one of the seven
/// `CognitivePhase` categories using lexical/structural signals in the reasoning
/// text combined with preceding/succeeding tool categories, error outcomes, and
/// sequential reasoning rhythm.
pub(crate) fn classify_phases(events: &[&TrajectoryEvent]) -> BTreeMap<u32, CognitivePhase> {
    let mut phases = BTreeMap::new();
    if events.is_empty() {
        return phases;
    }

    // Map tool `call_id` -> whether its result failed, and precompute last tool call position.
    let mut call_failed: HashMap<&str, bool> = HashMap::new();
    let mut last_tool_pos: Option<usize> = None;
    for (pos, event) in events.iter().enumerate() {
        match &event.kind {
            EventKind::ToolCall { call_id, .. } => {
                last_tool_pos = Some(pos);
                call_failed.entry(call_id.as_str()).or_insert(false);
            }
            EventKind::ToolResult {
                call_id,
                is_error,
                exit_code,
                ..
            } => {
                last_tool_pos = Some(pos);
                if is_result_error(*is_error, *exit_code) && !call_id.is_empty() {
                    call_failed.insert(call_id.as_str(), true);
                }
            }
            _ => {}
        }
    }

    let mut seen_any_edit = false;
    let mut seen_any_tool = false;
    let mut prev_phase: Option<CognitivePhase> = None;

    for (pos, event) in events.iter().enumerate() {
        match &event.kind {
            EventKind::ToolCall { category, .. } => {
                seen_any_tool = true;
                if *category == ToolCategory::FileEdit {
                    seen_any_edit = true;
                }
            }
            EventKind::ToolResult { .. } => {
                seen_any_tool = true;
            }
            EventKind::Reasoning {
                content,
                summary,
                phase: existing_phase,
                ..
            } => {
                if let Some(p) = existing_phase {
                    phases.insert(event.index, *p);
                    prev_phase = Some(*p);
                    continue;
                }

                let classified = score_reasoning_step(
                    events,
                    pos,
                    content,
                    summary.as_deref(),
                    seen_any_edit,
                    seen_any_tool,
                    last_tool_pos,
                    &call_failed,
                    prev_phase,
                );
                phases.insert(event.index, classified);
                prev_phase = Some(classified);
            }
            _ => {}
        }
    }

    phases
}

#[allow(clippy::too_many_arguments)]
fn score_reasoning_step(
    events: &[&TrajectoryEvent],
    pos: usize,
    content: &str,
    summary: Option<&str>,
    seen_any_edit: bool,
    seen_any_tool: bool,
    last_tool_pos: Option<usize>,
    call_failed: &HashMap<&str, bool>,
    prev_phase: Option<CognitivePhase>,
) -> CognitivePhase {
    let mut scores = [0.0_f32; 7];

    // 1. Preceding episode context (back to previous Reasoning or UserPrompt)
    let mut immediately_after_prompt = false;
    let mut prev_had_error = false;
    let mut prev_had_edit = false;
    let mut prev_had_passing_verify = false;
    let mut prev_had_explore = false;
    let mut prev_tools_seen = 0_usize;

    for prev_pos in (0..pos).rev() {
        match &events[prev_pos].kind {
            EventKind::Reasoning { .. } => break,
            EventKind::UserPrompt { .. } => {
                if prev_tools_seen == 0 {
                    immediately_after_prompt = true;
                }
                break;
            }
            EventKind::ToolResult {
                tool_name,
                is_error,
                exit_code,
                ..
            } => {
                prev_tools_seen += 1;
                if is_result_error(*is_error, *exit_code) {
                    prev_had_error = true;
                } else if tool_name.to_ascii_lowercase().contains("test") {
                    prev_had_passing_verify = true;
                }
            }
            EventKind::ToolCall {
                call_id,
                tool_name,
                category,
                command,
                arguments_preview,
                ..
            } => {
                prev_tools_seen += 1;
                let failed = call_failed.get(call_id.as_str()).copied().unwrap_or(false);
                match category {
                    ToolCategory::FileEdit => prev_had_edit = true,
                    ToolCategory::FileRead | ToolCategory::Search | ToolCategory::Web => {
                        prev_had_explore = true;
                    }
                    ToolCategory::Shell => {
                        let cmd = extract_shell_command(command.as_deref(), arguments_preview);
                        if is_verification_command(tool_name, &cmd) && !failed {
                            prev_had_passing_verify = true;
                        } else if is_readonly_shell_command(&cmd) {
                            prev_had_explore = true;
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    if immediately_after_prompt || (!seen_any_tool && prev_phase.is_none()) {
        scores[idx(CognitivePhase::Orient)] += 1.8;
        scores[idx(CognitivePhase::Plan)] += 0.9;
    }
    if prev_had_error {
        scores[idx(CognitivePhase::Backtrack)] += 3.2;
        scores[idx(CognitivePhase::Hypothesize)] += 1.7;
    }
    if prev_had_edit && !prev_had_error {
        scores[idx(CognitivePhase::Verify)] += 1.6;
    }
    if prev_had_passing_verify && !prev_had_error {
        scores[idx(CognitivePhase::Conclude)] += 2.0;
    }
    if prev_had_explore && !prev_had_error {
        scores[idx(CognitivePhase::Hypothesize)] += 0.7;
        scores[idx(CognitivePhase::Plan)] += 0.7;
        scores[idx(CognitivePhase::Orient)] += 0.5;
    }

    // 2. Succeeding episode context (forward to next Reasoning or UserPrompt)
    let mut next_has_edit_or_mutate = false;
    let mut next_has_verify = false;
    let mut next_has_explore = false;
    let mut next_call_count = 0_usize;
    let mut next_has_output = false;

    for next_event in &events[pos + 1..] {
        match &next_event.kind {
            EventKind::Reasoning { .. } | EventKind::UserPrompt { .. } => break,
            EventKind::AssistantOutput { content } => {
                if !content.trim().is_empty() {
                    next_has_output = true;
                }
            }
            EventKind::SubagentSpawn { .. } => {
                next_call_count += 1;
                next_has_edit_or_mutate = true;
            }
            EventKind::ToolCall {
                tool_name,
                category,
                command,
                arguments_preview,
                ..
            } => {
                next_call_count += 1;
                match category {
                    ToolCategory::FileEdit | ToolCategory::Subagent => {
                        next_has_edit_or_mutate = true;
                    }
                    ToolCategory::FileRead | ToolCategory::Search | ToolCategory::Web => {
                        next_has_explore = true;
                    }
                    ToolCategory::Shell => {
                        let cmd = extract_shell_command(command.as_deref(), arguments_preview);
                        let cmd_lower = cmd.to_ascii_lowercase();
                        if is_verification_command(tool_name, &cmd)
                            || (seen_any_edit
                                && (cmd_lower.starts_with("git diff")
                                    || cmd_lower.starts_with("git status")))
                        {
                            next_has_verify = true;
                        } else if is_readonly_shell_command(&cmd) {
                            next_has_explore = true;
                        } else {
                            next_has_edit_or_mutate = true;
                        }
                    }
                    ToolCategory::Other => {
                        if is_verification_command(tool_name, "") {
                            next_has_verify = true;
                        } else {
                            next_has_edit_or_mutate = true;
                        }
                    }
                }
            }
            _ => {}
        }
    }

    let any_future_tools = last_tool_pos.is_some_and(|last| last > pos);
    if next_call_count == 0 {
        if !any_future_tools && (seen_any_tool || next_has_output && pos > 0) {
            scores[idx(CognitivePhase::Conclude)] += 3.4;
        } else if next_has_output && !seen_any_tool {
            // Single-turn tool-less response: lightly favor Conclude unless text is planning/hypothesizing.
            scores[idx(CognitivePhase::Conclude)] += 1.4;
        }
    } else {
        if next_has_verify {
            scores[idx(CognitivePhase::Verify)] += 3.3;
        }
        if next_has_edit_or_mutate {
            scores[idx(CognitivePhase::Act)] += 2.9;
        }
        if next_has_explore && !next_has_edit_or_mutate && !next_has_verify {
            scores[idx(CognitivePhase::Orient)] += if !seen_any_edit { 2.8 } else { 1.9 };
            if prev_had_error {
                scores[idx(CognitivePhase::Hypothesize)] += 1.1;
            }
        }
    }

    // 3. Structural & lexical cues in reasoning text
    let raw_text = match summary {
        Some(s) if !s.trim().is_empty() && !content.trim().is_empty() => {
            format!("{content}\n{s}")
        }
        Some(s) if content.trim().is_empty() => s.to_string(),
        _ => content.to_string(),
    };
    let lower = raw_text.to_lowercase();

    if has_structured_list(&raw_text) {
        scores[idx(CognitivePhase::Plan)] += 3.6;
    }

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Orient)],
        &lower,
        &[
            ("let's inspect", 1.8),
            ("let us inspect", 1.8),
            ("inspect the", 1.5),
            ("explore the", 1.6),
            ("examine the", 1.5),
            ("read the", 1.3),
            ("search for", 1.5),
            ("locate ", 1.4),
            ("find where", 1.6),
            ("understand how", 1.6),
            ("understand the", 1.4),
            ("look at ", 1.2),
            ("check the codebase", 1.8),
            ("repository layout", 1.8),
            ("directory structure", 1.8),
            ("orient", 1.5),
            ("確認し", 1.4),
            ("調査", 1.5),
            ("読んで", 1.3),
            ("探す", 1.3),
        ],
    );

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Hypothesize)],
        &lower,
        &[
            ("hypothes", 2.8),
            ("i suspect", 2.6),
            ("suspect that", 2.5),
            ("suspect the", 2.4),
            ("root cause", 2.6),
            ("likely caused", 2.5),
            ("probably because", 2.4),
            ("might be caused", 2.4),
            ("might be due", 2.3),
            ("could be because", 2.4),
            ("could be that", 2.2),
            ("that explains why", 2.5),
            ("would explain why", 2.5),
            ("the bug is because", 2.4),
            ("seems to happen when", 2.2),
            ("theory", 1.8),
            ("perhaps ", 1.4),
            ("maybe ", 1.3),
            ("仮説", 2.6),
            ("原因は", 2.2),
            ("おそらく", 1.8),
            ("かもしれ", 1.6),
        ],
    );

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Plan)],
        &lower,
        &[
            ("implementation plan", 3.0),
            ("here is the plan", 2.8),
            ("here's the plan", 2.8),
            ("our plan", 2.4),
            ("my plan", 2.4),
            ("plan:", 2.6),
            ("steps:", 2.4),
            ("strategy:", 2.4),
            ("approach:", 2.2),
            ("roadmap", 2.0),
            ("step 1", 2.2),
            ("step 2", 2.2),
            ("first, we will", 2.0),
            ("first, let's", 1.5),
            ("then we will", 1.8),
            ("after that, we", 1.6),
            ("we need to:", 2.0),
            ("計画", 2.4),
            ("方針", 2.0),
            ("手順", 2.0),
        ],
    );

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Act)],
        &lower,
        &[
            ("let's implement", 2.2),
            ("now implement", 2.0),
            ("let's edit", 2.2),
            ("let's update", 2.0),
            ("let's modify", 2.0),
            ("apply the patch", 2.2),
            ("apply the fix", 2.2),
            ("write the implementation", 2.2),
            ("update the file", 2.0),
            ("add the function", 1.8),
            ("wire up", 1.6),
            ("make the change", 1.8),
            ("spawn a subagent", 1.8),
            ("実装し", 2.0),
            ("編集し", 1.8),
            ("変更を適用", 2.0),
        ],
    );

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Verify)],
        &lower,
        &[
            ("verify", 2.2),
            ("run cargo test", 2.6),
            ("run the tests", 2.5),
            ("run tests", 2.4),
            ("cargo clippy", 2.3),
            ("cargo check", 2.2),
            ("pytest", 2.0),
            ("vitest", 2.0),
            ("typecheck", 2.2),
            ("test suite", 2.0),
            ("confirm the fix", 2.4),
            ("check if it compiles", 2.4),
            ("make sure all tests", 2.4),
            ("validate that", 2.0),
            ("検証", 2.2),
            ("テストを実行", 2.4),
        ],
    );

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Backtrack)],
        &lower,
        &[
            ("backtrack", 3.0),
            ("that failed", 2.6),
            ("didn't work", 2.6),
            ("did not work", 2.6),
            ("still failing", 2.4),
            ("failed to compile", 2.5),
            ("compilation failed", 2.5),
            ("wrong approach", 2.8),
            ("wrong file", 2.4),
            ("my mistake", 2.5),
            ("wait, actually", 2.6),
            ("wait —", 1.8),
            ("wait,", 1.6),
            ("instead, let's", 2.5),
            ("let's revert", 2.8),
            ("roll back", 2.6),
            ("try a different", 2.6),
            ("change approach", 2.6),
            ("pivot to", 2.4),
            ("失敗し", 2.2),
            ("やり直", 2.6),
            ("別の方針", 2.6),
            ("間違え", 2.2),
        ],
    );

    add_lexical_matches(
        &mut scores[idx(CognitivePhase::Conclude)],
        &lower,
        &[
            ("all tests pass", 2.8),
            ("tests are passing", 2.6),
            ("everything passes", 2.6),
            ("zero warnings", 2.2),
            ("ready to summarize", 2.8),
            ("ready to report", 2.6),
            ("in summary", 2.5),
            ("in conclusion", 2.8),
            ("task is complete", 2.8),
            ("all done", 2.4),
            ("wrap up", 2.4),
            ("summarize the changes", 2.6),
            ("completed all", 2.2),
            ("すべて通過", 2.6),
            ("完了しま", 2.4),
            ("まとめ", 2.0),
        ],
    );

    // 4. Rhythm transition coherence bonus
    if let Some(prev) = prev_phase {
        match prev {
            CognitivePhase::Orient => {
                scores[idx(CognitivePhase::Hypothesize)] += 0.35;
                scores[idx(CognitivePhase::Plan)] += 0.35;
            }
            CognitivePhase::Hypothesize => {
                scores[idx(CognitivePhase::Plan)] += 0.35;
                scores[idx(CognitivePhase::Act)] += 0.30;
            }
            CognitivePhase::Plan => {
                scores[idx(CognitivePhase::Act)] += 0.40;
            }
            CognitivePhase::Act => {
                scores[idx(CognitivePhase::Verify)] += 0.40;
            }
            CognitivePhase::Verify => {
                if prev_had_error {
                    scores[idx(CognitivePhase::Backtrack)] += 0.45;
                } else {
                    scores[idx(CognitivePhase::Conclude)] += 0.40;
                }
            }
            CognitivePhase::Backtrack => {
                scores[idx(CognitivePhase::Hypothesize)] += 0.30;
                scores[idx(CognitivePhase::Plan)] += 0.30;
                scores[idx(CognitivePhase::Act)] += 0.30;
            }
            CognitivePhase::Conclude => {}
        }
    }

    // Pick highest scoring phase deterministically
    let mut best_phase = CognitivePhase::Orient;
    let mut best_score = f32::NEG_INFINITY;
    for phase in ALL_PHASES {
        let s = scores[idx(phase)];
        if s > best_score {
            best_score = s;
            best_phase = phase;
        }
    }

    if best_score <= 0.0 {
        if !any_future_tools && seen_any_tool {
            CognitivePhase::Conclude
        } else {
            CognitivePhase::Orient
        }
    } else {
        best_phase
    }
}

fn add_lexical_matches(score: &mut f32, lower_text: &str, patterns: &[(&str, f32)]) {
    let mut added = 0.0_f32;
    for (pat, weight) in patterns {
        if lower_text.contains(pat) {
            added += *weight;
        }
    }
    // Cap pure lexical score so a repetitive paragraph doesn't overwhelm clear structural errors.
    *score += added.min(6.0);
}

fn has_structured_list(text: &str) -> bool {
    let mut numbered = 0_usize;
    let mut bullets = 0_usize;
    for raw_line in text.lines() {
        let line = raw_line.trim_start();
        if line.starts_with("- ") || line.starts_with("* ") {
            bullets += 1;
        } else if let Some(first_tok) = line.split_whitespace().next() {
            if let Some(num_part) = first_tok
                .strip_suffix('.')
                .or_else(|| first_tok.strip_suffix(')'))
            {
                if !num_part.is_empty()
                    && num_part.len() <= 2
                    && num_part.chars().all(|c| c.is_ascii_digit())
                {
                    numbered += 1;
                }
            }
        }
    }
    numbered >= 2 || bullets >= 3
}
