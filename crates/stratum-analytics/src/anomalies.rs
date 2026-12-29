use std::collections::{BTreeMap, BTreeSet, HashMap};
use stratum_types::{Anomaly, EventKind, SessionStatus, ToolCategory, TrajectoryEvent};

use crate::util::{
    collapse_whitespace, extract_shell_command, is_execution_or_check_command,
    is_readonly_shell_command, is_result_error, is_verification_command, normalize_shell_command,
    short_path,
};

#[derive(Clone, Debug)]
struct ActionRecord<'a> {
    call_event_index: u32,
    tool_name: &'a str,
    category: ToolCategory,
    norm_cmd: String,
    target_path: Option<&'a str>,
    arguments_preview: &'a str,
    has_result: bool,
    failed: bool,
    is_verify: bool,
    is_readonly_explore: bool,
    is_check_or_exec: bool,
}

/// Detects behavioral anomalies in a trajectory:
/// - `repeated_shell_failure`: 3+ retries of the same failing shell command without edits, or 3+ consecutive failing shell calls
/// - `edit_test_loop`: 3+ consecutive edit-then-fail-verification cycles without a passing check
/// - `exploration_stall`: long read/search streaks or repetitive target re-reading without action
/// - `unverified_edit`: file edits followed by session completion/finish without running a test or build check
/// - `error_burst`: dense spike of tool failures across rapid consecutive actions
pub(crate) fn detect_anomalies(status: SessionStatus, events: &[&TrajectoryEvent]) -> Vec<Anomaly> {
    if events.is_empty() {
        return Vec::new();
    }

    let (actions, has_concluding_output_after_last_edit) = build_action_records(events);
    if actions.is_empty() {
        return Vec::new();
    }

    let mut raw_anomalies = Vec::new();
    let covered_shell_spans = detect_repeated_shell_failures(&actions, &mut raw_anomalies);
    detect_edit_test_loops(&actions, &mut raw_anomalies);
    detect_exploration_stalls(
        &actions,
        status,
        has_concluding_output_after_last_edit,
        events,
        &mut raw_anomalies,
    );
    detect_unverified_edits(
        &actions,
        status,
        has_concluding_output_after_last_edit,
        &mut raw_anomalies,
    );
    detect_error_bursts(&actions, &covered_shell_spans, &mut raw_anomalies);

    // Sort by event_index ascending, then kind ascending, and deduplicate `(kind, event_index)`
    // so React keys in Inspector (`${kind}${event_index}`) are strictly unique.
    raw_anomalies.sort_by(|a, b| {
        a.event_index
            .cmp(&b.event_index)
            .then_with(|| a.kind.cmp(&b.kind))
    });
    raw_anomalies.dedup_by(|a, b| a.kind == b.kind && a.event_index == b.event_index);
    raw_anomalies
}

fn build_action_records<'a>(events: &[&'a TrajectoryEvent]) -> (Vec<ActionRecord<'a>>, bool) {
    let mut actions: Vec<ActionRecord> = Vec::new();
    let mut by_call_id: HashMap<&str, usize> = HashMap::new();
    let mut last_unmatched_call: Option<usize> = None;
    let mut saw_edit = false;
    let mut has_output_after_last_edit = false;

    for event in events {
        match &event.kind {
            EventKind::ToolCall {
                call_id,
                tool_name,
                category,
                arguments_preview,
                command,
                target_path,
                ..
            } => {
                let raw_cmd = if *category == ToolCategory::Shell {
                    extract_shell_command(command.as_deref(), arguments_preview)
                } else {
                    String::new()
                };
                let norm_cmd = if *category == ToolCategory::Shell {
                    normalize_shell_command(&raw_cmd)
                } else {
                    String::new()
                };
                let is_verify = (*category == ToolCategory::Shell
                    && is_verification_command(tool_name, &raw_cmd))
                    || (*category == ToolCategory::Other && is_verification_command(tool_name, ""));
                let is_readonly_explore = matches!(
                    category,
                    ToolCategory::FileRead | ToolCategory::Search | ToolCategory::Web
                ) || (*category == ToolCategory::Shell
                    && !is_verify
                    && is_readonly_shell_command(&raw_cmd));
                let is_check_or_exec = is_verify
                    || *category == ToolCategory::Subagent
                    || (*category == ToolCategory::Shell
                        && is_execution_or_check_command(tool_name, &raw_cmd));

                if *category == ToolCategory::FileEdit {
                    saw_edit = true;
                    has_output_after_last_edit = false;
                }

                let action_idx = actions.len();
                actions.push(ActionRecord {
                    call_event_index: event.index,
                    tool_name,
                    category: *category,
                    norm_cmd,
                    target_path: target_path.as_deref(),
                    arguments_preview,
                    has_result: false,
                    failed: false,
                    is_verify,
                    is_readonly_explore,
                    is_check_or_exec,
                });
                if !call_id.is_empty() {
                    by_call_id.insert(call_id.as_str(), action_idx);
                }
                last_unmatched_call = Some(action_idx);
            }
            EventKind::ToolResult {
                call_id,
                tool_name,
                is_error,
                exit_code,
                ..
            } => {
                let failed = is_result_error(*is_error, *exit_code);
                let matched_idx = if !call_id.is_empty() {
                    by_call_id.get(call_id.as_str()).copied()
                } else {
                    last_unmatched_call.filter(|&i| !actions[i].has_result)
                };

                if let Some(idx) = matched_idx {
                    actions[idx].has_result = true;
                    actions[idx].failed = failed;
                    if last_unmatched_call == Some(idx) {
                        last_unmatched_call = None;
                    }
                } else {
                    let lower_tool = tool_name.to_ascii_lowercase();
                    let category = if matches!(
                        lower_tool.as_str(),
                        "bash" | "shell" | "sh" | "zsh" | "terminal" | "exec_command" | "cmd"
                    ) {
                        ToolCategory::Shell
                    } else if lower_tool.contains("edit") || lower_tool.contains("write") {
                        ToolCategory::FileEdit
                    } else if lower_tool.contains("read") {
                        ToolCategory::FileRead
                    } else if lower_tool.contains("grep")
                        || lower_tool.contains("glob")
                        || lower_tool.contains("search")
                    {
                        ToolCategory::Search
                    } else {
                        ToolCategory::Other
                    };
                    let is_verify = is_verification_command(tool_name, "");
                    actions.push(ActionRecord {
                        call_event_index: event.index,
                        tool_name,
                        category,
                        norm_cmd: String::new(),
                        target_path: None,
                        arguments_preview: "",
                        has_result: true,
                        failed,
                        is_verify,
                        is_readonly_explore: matches!(
                            category,
                            ToolCategory::FileRead | ToolCategory::Search
                        ),
                        is_check_or_exec: is_verify || category == ToolCategory::Shell,
                    });
                }
            }
            EventKind::SubagentSpawn { .. } => {
                // If no ToolCall represented this spawn, record it as a Subagent action.
                let already_covered = actions
                    .last()
                    .is_some_and(|a| a.category == ToolCategory::Subagent);
                if !already_covered {
                    actions.push(ActionRecord {
                        call_event_index: event.index,
                        tool_name: "subagent",
                        category: ToolCategory::Subagent,
                        norm_cmd: String::new(),
                        target_path: None,
                        arguments_preview: "",
                        has_result: true,
                        failed: false,
                        is_verify: false,
                        is_readonly_explore: false,
                        is_check_or_exec: true,
                    });
                }
            }
            EventKind::AssistantOutput { content } if saw_edit && !content.trim().is_empty() => {
                has_output_after_last_edit = true;
            }
            _ => {}
        }
    }

    (actions, has_output_after_last_edit)
}

#[derive(Clone, Debug)]
struct CmdFailureStreak {
    first_action_pos: usize,
    last_action_pos: usize,
    first_event_index: u32,
    count: usize,
    is_test: bool,
}

fn detect_repeated_shell_failures(
    actions: &[ActionRecord],
    out: &mut Vec<Anomaly>,
) -> Vec<(usize, usize)> {
    let mut identical_spans: Vec<(usize, usize)> = Vec::new();
    let mut by_cmd: BTreeMap<&str, CmdFailureStreak> = BTreeMap::new();

    let flush_entry =
        |streak: CmdFailureStreak, out: &mut Vec<Anomaly>, spans: &mut Vec<(usize, usize)>| {
            if streak.count >= 3 {
                spans.push((streak.first_action_pos, streak.last_action_pos));
                let description = if streak.is_test {
                    format!(
                    "The same test command failed {} times in a row without file edits in between.",
                    streak.count
                )
                } else {
                    format!(
                        "The same shell command failed {} times without any file edits in between.",
                        streak.count
                    )
                };
                out.push(Anomaly {
                    kind: "repeated_shell_failure".to_string(),
                    event_index: streak.first_event_index,
                    description,
                });
            }
        };

    for (pos, action) in actions.iter().enumerate() {
        if action.category == ToolCategory::FileEdit {
            let old = std::mem::take(&mut by_cmd);
            for (_, streak) in old {
                flush_entry(streak, out, &mut identical_spans);
            }
            continue;
        }
        if action.category == ToolCategory::Shell && !action.norm_cmd.is_empty() {
            if action.failed {
                let entry = by_cmd
                    .entry(&action.norm_cmd)
                    .or_insert_with(|| CmdFailureStreak {
                        first_action_pos: pos,
                        last_action_pos: pos,
                        first_event_index: action.call_event_index,
                        count: 0,
                        is_test: action.is_verify,
                    });
                entry.last_action_pos = pos;
                entry.count += 1;
            } else if action.has_result {
                if let Some(streak) = by_cmd.remove(action.norm_cmd.as_str()) {
                    flush_entry(streak, out, &mut identical_spans);
                }
            }
        }
    }
    for (_, streak) in by_cmd {
        flush_entry(streak, out, &mut identical_spans);
    }

    // Also detect 3+ consecutive failing shell commands even if the command text changed slightly.
    let mut all_shell_spans = identical_spans.clone();
    let mut run_start: Option<usize> = None;
    let mut run_len = 0_usize;

    let flush_consecutive = |start: usize,
                             end: usize,
                             len: usize,
                             actions: &[ActionRecord],
                             identical_spans: &[(usize, usize)],
                             all_spans: &mut Vec<(usize, usize)>,
                             out: &mut Vec<Anomaly>| {
        if len < 3 {
            return;
        }
        let already_covered = identical_spans.iter().any(|&(s, e)| s <= end && e >= start);
        if !already_covered {
            all_spans.push((start, end));
            out.push(Anomaly {
                kind: "repeated_shell_failure".to_string(),
                event_index: actions[start].call_event_index,
                description: format!(
                    "Shell commands failed {len} times in a row without a successful step."
                ),
            });
        }
    };

    for (pos, action) in actions.iter().enumerate() {
        if action.category == ToolCategory::Shell && action.failed {
            if run_start.is_none() {
                run_start = Some(pos);
            }
            run_len += 1;
        } else if let Some(start) = run_start.take() {
            flush_consecutive(
                start,
                pos - 1,
                run_len,
                actions,
                &identical_spans,
                &mut all_shell_spans,
                out,
            );
            run_len = 0;
        }
    }
    if let Some(start) = run_start {
        flush_consecutive(
            start,
            actions.len() - 1,
            run_len,
            actions,
            &identical_spans,
            &mut all_shell_spans,
            out,
        );
    }

    all_shell_spans
}

fn detect_edit_test_loops(actions: &[ActionRecord], out: &mut Vec<Anomaly>) {
    let mut cycles = 0_usize;
    let mut loop_start_event: Option<u32> = None;
    let mut edited_since_last_check = false;
    let mut files: BTreeSet<String> = BTreeSet::new();

    let flush = |cycles: usize,
                 start_event: Option<u32>,
                 files: &BTreeSet<String>,
                 out: &mut Vec<Anomaly>| {
        if cycles < 3 {
            return;
        }
        let Some(event_index) = start_event else {
            return;
        };
        let description = if files.len() == 1 {
            let file = files.iter().next().unwrap();
            format!(
                "Edited {file} and failed verification {cycles} times in a row without passing."
            )
        } else {
            format!(
                "Repeated {cycles} edit-and-test cycles in a row with failing checks each time."
            )
        };
        out.push(Anomaly {
            kind: "edit_test_loop".to_string(),
            event_index,
            description,
        });
    };

    for action in actions {
        if action.category == ToolCategory::FileEdit {
            if loop_start_event.is_none() && cycles == 0 {
                loop_start_event = Some(action.call_event_index);
            }
            edited_since_last_check = true;
            if let Some(path) = action.target_path {
                let s = short_path(path);
                if !s.is_empty() {
                    files.insert(s);
                }
            }
        } else if action.has_result && action.is_check_or_exec {
            if action.failed {
                if edited_since_last_check {
                    cycles += 1;
                    edited_since_last_check = false;
                }
            } else if action.is_verify || (cycles > 0 && action.category != ToolCategory::Subagent)
            {
                flush(cycles, loop_start_event, &files, out);
                cycles = 0;
                loop_start_event = None;
                edited_since_last_check = false;
                files.clear();
            }
        }
    }

    flush(cycles, loop_start_event, &files, out);
}

fn detect_exploration_stalls(
    actions: &[ActionRecord],
    status: SessionStatus,
    has_output_after_last_edit: bool,
    events: &[&TrajectoryEvent],
    out: &mut Vec<Anomaly>,
) {
    let has_final_assistant_output = events
        .iter()
        .rev()
        .find(|e| !matches!(e.kind, EventKind::SystemOrState { .. }))
        .is_some_and(|e| matches!(&e.kind, EventKind::AssistantOutput { content } if !content.trim().is_empty()));

    let mut idx = 0_usize;
    while idx < actions.len() {
        if !actions[idx].is_readonly_explore {
            idx += 1;
            continue;
        }
        let start = idx;
        let mut target_counts: BTreeMap<String, usize> = BTreeMap::new();
        while idx < actions.len() && actions[idx].is_readonly_explore {
            let key = exploration_target_key(&actions[idx]);
            if !key.is_empty() {
                *target_counts.entry(key).or_insert(0) += 1;
            }
            idx += 1;
        }
        let streak_len = idx - start;
        let max_repeat = target_counts.values().copied().max().unwrap_or(0);
        let reaches_end = idx == actions.len();
        let stalled_at_end = reaches_end
            && status != SessionStatus::Running
            && !has_final_assistant_output
            && !has_output_after_last_edit;

        if streak_len >= 6 && max_repeat >= 3 {
            out.push(Anomaly {
                kind: "exploration_stall".to_string(),
                event_index: actions[start].call_event_index,
                description: format!(
                    "Repeatedly inspected the same files or queries across {streak_len} consecutive exploration steps without acting."
                ),
            });
        } else if streak_len >= 10 {
            out.push(Anomaly {
                kind: "exploration_stall".to_string(),
                event_index: actions[start].call_event_index,
                description: format!(
                    "Spent {streak_len} consecutive steps reading and searching without making edits or running checks."
                ),
            });
        } else if stalled_at_end && streak_len >= 7 {
            out.push(Anomaly {
                kind: "exploration_stall".to_string(),
                event_index: actions[start].call_event_index,
                description: format!(
                    "Stopped after {streak_len} consecutive read and search steps without taking action or concluding."
                ),
            });
        }
    }
}

fn exploration_target_key(action: &ActionRecord) -> String {
    if let Some(path) = action.target_path {
        let trimmed = path.trim();
        if !trimmed.is_empty() {
            return format!("path:{}", trimmed.to_lowercase());
        }
    }
    if !action.norm_cmd.is_empty() {
        return format!("cmd:{}", action.norm_cmd);
    }
    let args = collapse_whitespace(action.arguments_preview).to_lowercase();
    if !args.is_empty() && args != "{}" {
        return format!("args:{args}");
    }
    String::new()
}

fn detect_unverified_edits(
    actions: &[ActionRecord],
    status: SessionStatus,
    has_concluding_output_after_last_edit: bool,
    out: &mut Vec<Anomaly>,
) {
    if status == SessionStatus::Running && !has_concluding_output_after_last_edit {
        return;
    }

    // Find the index after the last check/verification/execution step.
    let last_check_pos = actions.iter().rposition(|a| a.is_check_or_exec);
    let tail_slice = match last_check_pos {
        Some(pos) => &actions[pos + 1..],
        None => actions,
    };

    let unverified: Vec<&ActionRecord> = tail_slice
        .iter()
        .filter(|a| a.category == ToolCategory::FileEdit && (!a.has_result || !a.failed))
        .collect();

    if unverified.is_empty() {
        return;
    }

    let first_event = unverified[0].call_event_index;
    let unique_files: BTreeSet<String> = unverified
        .iter()
        .filter_map(|a| a.target_path)
        .map(short_path)
        .filter(|s| !s.is_empty())
        .collect();

    let description = if unverified.len() == 1 {
        if let Some(file) = unique_files.iter().next() {
            format!("Modified {file} and finished without running any test or build check.")
        } else {
            "Edited a file and finished without running any test or build check.".to_string()
        }
    } else if unique_files.len() == 1 {
        let file = unique_files.iter().next().unwrap();
        format!(
            "Made {} edits to {file} and finished without running any test or build check.",
            unverified.len()
        )
    } else {
        format!(
            "Made {} file edits before finishing without running any test or build check.",
            unverified.len()
        )
    };

    out.push(Anomaly {
        kind: "unverified_edit".to_string(),
        event_index: first_event,
        description,
    });
}

fn detect_error_bursts(
    actions: &[ActionRecord],
    covered_shell_spans: &[(usize, usize)],
    out: &mut Vec<Anomaly>,
) {
    let completed: Vec<(usize, &ActionRecord)> = actions
        .iter()
        .enumerate()
        .filter(|(_, a)| a.has_result)
        .collect();
    if completed.len() < 3 {
        return;
    }

    let mut raw_windows: Vec<(usize, usize)> = Vec::new();

    // Condition A: 3+ consecutive failures across >= 2 distinct tools or categories
    for start in 0..completed.len().saturating_sub(2) {
        // Only inspect a maximal run once. Its suffixes would be merged into
        // the same burst and cost quadratic time on very long failure runs.
        if start > 0 && completed[start - 1].1.failed {
            continue;
        }
        if completed[start].1.failed
            && completed[start + 1].1.failed
            && completed[start + 2].1.failed
        {
            let mut end = start + 2;
            while end + 1 < completed.len() && completed[end + 1].1.failed {
                end += 1;
            }
            if mixed_failures(&completed[start..=end]) {
                raw_windows.push((start, end));
            }
        }
    }

    // Condition B: >= 4 errors within a sliding window of up to 6 completed actions
    for start in 0..completed.len() {
        let max_end = (start + 5).min(completed.len() - 1);
        if max_end < start + 3 || !completed[start].1.failed {
            continue;
        }
        for end in (start + 3)..=max_end {
            if !completed[end].1.failed {
                continue;
            }
            let slice = &completed[start..=end];
            let err_count = slice.iter().filter(|(_, a)| a.failed).count();
            if err_count >= 4 {
                let orig_start = completed[start].0;
                let orig_end = completed[end].0;
                let purely_same_shell = !mixed_failures(slice)
                    && covered_shell_spans
                        .iter()
                        .any(|&(s, e)| s <= orig_start && e >= orig_end);
                if !purely_same_shell || err_count >= 5 {
                    raw_windows.push((start, end));
                }
            }
        }
    }

    if raw_windows.is_empty() {
        return;
    }

    // Merge overlapping burst windows so each error burst emits a single clean warning.
    raw_windows.sort_by_key(|&(s, e)| (s, e));
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (s, e) in raw_windows {
        if let Some(last) = merged.last_mut() {
            if s <= last.1 + 1 {
                last.1 = last.1.max(e);
                continue;
            }
        }
        merged.push((s, e));
    }

    for (s, e) in merged {
        let slice = &completed[s..=e];
        let err_count = slice.iter().filter(|(_, a)| a.failed).count();
        let span_len = slice.len();
        let description = if err_count == span_len {
            format!("Encountered {err_count} consecutive tool errors across rapid actions.")
        } else {
            format!("Encountered {err_count} tool errors within {span_len} consecutive actions.")
        };
        out.push(Anomaly {
            kind: "error_burst".to_string(),
            event_index: completed[s].1.call_event_index,
            description,
        });
    }
}

fn mixed_failures(slice: &[(usize, &ActionRecord)]) -> bool {
    let mut failed = slice.iter().map(|(_, a)| a).filter(|a| a.failed);
    let Some(first) = failed.next() else {
        return false;
    };
    failed.any(|a| {
        if first.category != a.category {
            true
        } else if a.category == ToolCategory::Shell
            && (!a.norm_cmd.is_empty() || !first.norm_cmd.is_empty())
        {
            first.norm_cmd != a.norm_cmd
        } else {
            !first.tool_name.eq_ignore_ascii_case(a.tool_name)
        }
    })
}
