use crate::util;
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
use stratum_types::{EventKind, HarnessAdapter, HarnessKind, ParseBatch, SessionStatus};

pub struct MiniSweAgentAdapter;

impl HarnessAdapter for MiniSweAgentAdapter {
    fn harness(&self) -> HarnessKind {
        HarnessKind::MiniSweAgent
    }

    fn discover(&self) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for root in crate::mini_swe_roots() {
            files.extend(util::collect_matching(&root, &|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().ends_with(".traj.json"))
            })?);
        }
        files.sort();
        files.dedup();
        Ok(files)
    }

    fn parse(
        &self,
        path: &Path,
        offset: u64,
        _previous: &[stratum_types::SessionSummary],
    ) -> Result<ParseBatch> {
        ensure!(offset == 0, "mini-swe-agent snapshots restart at byte zero");
        ensure!(
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".traj.json")),
            "not a mini-swe-agent trajectory"
        );
        let root = util::read_json(path)?;
        parse_trajectory(root, path).map(|session| ParseBatch {
            sessions: vec![session],
            next_offset: 0,
        })
    }
}

fn parse_trajectory(mut root: Value, path: &Path) -> Result<stratum_types::ParsedSession> {
    // Snapshot keys may appear in any order. Consume the messages as we go so
    // their raw values can move into payloads instead of cloning the trajectory.
    let object = root
        .as_object_mut()
        .context("mini-swe-agent trajectory must be an object")?;
    let Some(Value::Array(messages)) = object.remove("messages") else {
        anyhow::bail!("mini-swe-agent messages must be an array");
    };
    let root = &root;
    let format = root
        .get("trajectory_format")
        .and_then(Value::as_str)
        .unwrap_or_default();
    ensure!(
        format.is_empty() || format.starts_with("mini-swe-agent-"),
        "unsupported mini-swe-agent trajectory format"
    );
    let fallback_id = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .trim_end_matches(".traj.json")
        .to_owned();
    let native_id = util::string(root.get("instance_id"))
        .or_else(|| util::string(util::nested(root, &["info", "id"])))
        .unwrap_or(fallback_id);
    let mut session = util::new_session(HarnessKind::MiniSweAgent, native_id, path);
    let info = root.get("info");
    session.summary.title = util::string(info.and_then(|info| info.get("title")))
        .unwrap_or_else(|| session.summary.native_id.clone());
    session.summary.cwd = [
        &["info", "config", "environment", "cwd"][..],
        &["info", "config", "env", "cwd"][..],
        &["info", "cwd"][..],
    ]
    .into_iter()
    .find_map(|path| util::string(util::nested(root, path)));
    session.summary.model = [
        &["info", "config", "model", "model_name"][..],
        &["info", "config", "model", "name"][..],
        &["info", "model", "name"][..],
    ]
    .into_iter()
    .find_map(|path| util::string(util::nested(root, path)));
    session.summary.resolved = info
        .and_then(|info| info.get("resolved"))
        .and_then(Value::as_bool);
    session.summary.reward = info
        .and_then(|info| info.get("reward"))
        .and_then(Value::as_f64)
        .or_else(|| util::nested(root, &["info", "scores", "reward"]).and_then(Value::as_f64))
        .or_else(|| util::nested(root, &["info", "scores", "score"]).and_then(Value::as_f64));
    if let Some(cost) =
        util::nested(root, &["info", "model_stats", "instance_cost"]).and_then(Value::as_f64)
    {
        session.summary.token_usage.cost_usd = Some(cost);
    }
    let exit_status = util::string(info.and_then(|info| info.get("exit_status")))
        .unwrap_or_default()
        .to_ascii_lowercase();
    session.summary.status = if exit_status.contains("submit")
        || exit_status.contains("success")
        || exit_status.contains("finish")
    {
        SessionStatus::Completed
    } else if exit_status.contains("error") || exit_status.contains("fail") {
        SessionStatus::Failed
    } else if exit_status.contains("limit") || exit_status.contains("interrupt") {
        SessionStatus::Interrupted
    } else {
        SessionStatus::Unknown
    };

    let mut tool_names = HashMap::<String, String>::new();
    let mut legacy_calls = Vec::<(String, String)>::new();
    for (message_index, message) in messages.into_iter().enumerate() {
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let content = util::content_text(message.get("content"));
        match role {
            "system" => {
                util::push(
                    &mut session,
                    EventKind::SystemOrState {
                        label: "system".into(),
                        detail: content,
                    },
                    None,
                    None,
                    Some(message),
                );
            }
            "user" => {
                if let Some((call_id, tool_name)) = legacy_calls.first().cloned() {
                    legacy_calls.remove(0);
                    util::push(
                        &mut session,
                        util::tool_result(
                            call_id,
                            tool_name,
                            content,
                            message
                                .get("is_error")
                                .or_else(|| message.get("isError"))
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                            None,
                            None,
                        ),
                        None,
                        None,
                        Some(message),
                    );
                } else {
                    util::push(
                        &mut session,
                        EventKind::UserPrompt { content },
                        None,
                        None,
                        Some(message),
                    );
                }
            }
            "assistant" => {
                parse_usage(&message, &mut session);
                if let Some(reasoning) = util::string(
                    message
                        .get("reasoning_content")
                        .or_else(|| message.get("thinking")),
                ) {
                    if !reasoning.is_empty() {
                        util::push(
                            &mut session,
                            EventKind::Reasoning {
                                content: reasoning,
                                summary: None,
                                phase: None,
                                token_count: None,
                            },
                            None,
                            None,
                            Some(message.clone()),
                        );
                    }
                }
                let native_calls = message.get("tool_calls").and_then(Value::as_array);
                if !content.is_empty() && (native_calls.is_some() || format == "mini-swe-agent-1.1")
                {
                    util::push(
                        &mut session,
                        EventKind::AssistantOutput {
                            content: content.clone(),
                        },
                        None,
                        None,
                        Some(message.clone()),
                    );
                }
                if let Some(calls) = native_calls {
                    for (tool_index, call) in calls.iter().enumerate() {
                        let function = call.get("function").unwrap_or(call);
                        let call_id = util::string(call.get("id"))
                            .unwrap_or_else(|| format!("mini-call-{message_index}-{tool_index}"));
                        let name =
                            util::string(function.get("name")).unwrap_or_else(|| "tool".into());
                        let arguments = function.get("arguments").or_else(|| function.get("input"));
                        let owned_arguments;
                        let arguments = match arguments {
                            Some(Value::String(text)) => match util::parse_json(text.as_bytes()) {
                                Ok(value) => {
                                    owned_arguments = value;
                                    Some(&owned_arguments)
                                }
                                Err(_) => arguments,
                            },
                            _ => arguments,
                        };
                        tool_names.insert(call_id.clone(), name.clone());
                        util::push(
                            &mut session,
                            util::tool_call(call_id, name, arguments),
                            None,
                            None,
                            Some(message.clone()),
                        );
                    }
                } else if format != "mini-swe-agent-1.1" {
                    parse_legacy_assistant(
                        &content,
                        &message,
                        message_index,
                        &mut legacy_calls,
                        &mut session,
                    );
                }
            }
            "tool" => {
                let call_id = util::string(
                    message
                        .get("tool_call_id")
                        .or_else(|| message.get("toolCallId")),
                )
                .unwrap_or_default();
                let tool_name = util::string(message.get("name"))
                    .or_else(|| tool_names.get(&call_id).cloned())
                    .unwrap_or_else(|| "tool".into());
                let is_error = message
                    .get("is_error")
                    .or_else(|| message.get("isError"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                util::push(
                    &mut session,
                    util::tool_result(
                        call_id,
                        tool_name,
                        content,
                        is_error,
                        message
                            .get("exit_code")
                            .and_then(Value::as_i64)
                            .and_then(|value| i32::try_from(value).ok()),
                        None,
                    ),
                    None,
                    None,
                    Some(message),
                );
            }
            _ => {}
        }
    }
    if !exit_status.is_empty() {
        util::push(
            &mut session,
            EventKind::SystemOrState {
                label: "exit_status".into(),
                detail: exit_status,
            },
            None,
            None,
            info.cloned(),
        );
    }
    util::finish(&mut session);
    Ok(session)
}

fn parse_usage(message: &Value, session: &mut stratum_types::ParsedSession) {
    let usage =
        util::nested(message, &["extra", "response", "usage"]).or_else(|| message.get("usage"));
    let Some(usage) = usage else { return };
    let tokens = &mut session.summary.token_usage;
    tokens.input_tokens += usage
        .get("prompt_tokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    tokens.output_tokens += usage
        .get("completion_tokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    tokens.reasoning_tokens += usage
        .get("reasoning_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    tokens.cached_tokens += usage
        .get("cached_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
}

fn parse_legacy_assistant(
    content: &str,
    message: &Value,
    message_index: usize,
    calls: &mut Vec<(String, String)>,
    session: &mut stratum_types::ParsedSession,
) {
    let (thought, commands) = split_bash_blocks(content);
    if !thought.is_empty() {
        util::push(
            session,
            EventKind::Reasoning {
                content: thought,
                summary: None,
                phase: None,
                token_count: None,
            },
            None,
            None,
            Some(message.clone()),
        );
    }
    if commands.is_empty()
        && !content.trim().is_empty()
        && !content
            .trim_start()
            .to_ascii_lowercase()
            .starts_with("thought")
    {
        util::push(
            session,
            EventKind::AssistantOutput {
                content: content.to_owned(),
            },
            None,
            None,
            Some(message.clone()),
        );
    }
    for (command_index, command) in commands.into_iter().enumerate() {
        let call_id = format!("bash-{message_index}-{command_index}");
        calls.push((call_id.clone(), "bash".into()));
        let arguments = json!({"command": command});
        util::push(
            session,
            util::tool_call(call_id, "bash".into(), Some(&arguments)),
            None,
            None,
            Some(message.clone()),
        );
    }
}

pub(crate) fn split_bash_blocks(content: &str) -> (String, Vec<String>) {
    let mut thought = Vec::new();
    let mut commands = Vec::new();
    let mut lines = content.lines().peekable();
    while let Some(line) = lines.next() {
        if line.trim().eq_ignore_ascii_case("```bash") {
            let mut command = Vec::new();
            for line in lines.by_ref() {
                if line.trim() == "```" {
                    break;
                }
                command.push(line);
            }
            commands.push(command.join("\n").trim().to_owned());
        } else {
            thought.push(line);
        }
    }
    let thought = thought.join("\n");
    let thought = thought.trim();
    let thought = if thought
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("thought:"))
    {
        thought.get(8..).unwrap_or_default().trim()
    } else {
        thought
    };
    (thought.to_owned(), commands)
}

use anyhow::Context;

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/mini_swe")
            .join(name)
    }

    #[test]
    fn parses_v1_thought_bash_and_observation() {
        let batch = MiniSweAgentAdapter
            .parse(&fixture("v1.traj.json"), 0, &[])
            .unwrap();
        let session = &batch.sessions[0];
        assert_eq!(session.summary.id, "mini_swe_agent:example__project-1");
        assert_eq!(session.summary.status, SessionStatus::Completed);
        assert_eq!(session.summary.resolved, Some(true));
        assert_eq!(session.summary.reasoning_step_count, 1);
        assert_eq!(session.summary.tool_call_count, 1);
        assert!(session.events.iter().any(|event| matches!(&event.kind, EventKind::SystemOrState { label, detail } if label == "exit_status" && detail == "submitted")));
        assert!(session.events.iter().any(|event| matches!(&event.kind, EventKind::ToolResult { call_id, output_preview, .. } if call_id == "bash-1-0" && output_preview == "all checks passed")));
        assert!(!session.events.iter().any(|event| matches!(&event.kind, EventKind::UserPrompt { content } if content == "all checks passed")));
    }

    #[test]
    fn parses_v2_native_tool_calls_and_usage() {
        let batch = MiniSweAgentAdapter
            .parse(&fixture("v2.traj.json"), 0, &[])
            .unwrap();
        let session = &batch.sessions[0];
        assert_eq!(session.summary.model.as_deref(), Some("example-model"));
        assert_eq!(session.summary.token_usage.input_tokens, 20);
        assert!(session.events.iter().all(|e| e.turn_index == 1));
        assert_eq!(session.summary.token_usage.output_tokens, 9);
        assert_eq!(session.summary.token_usage.cost_usd, Some(0.25));
        assert!(session.events.iter().any(|event| matches!(&event.kind, EventKind::ToolCall { call_id, command, .. } if call_id == "call-native-1" && command.as_deref() == Some("cargo test"))));
        assert!(session.events.iter().any(|event| matches!(&event.kind, EventKind::ToolResult { call_id, tool_name, .. } if call_id == "call-native-1" && tool_name == "bash")));
        let serialized =
            serde_json::to_string(&(&session.summary, &session.events, &session.payloads)).unwrap();
        assert!(!serialized.contains("sk-fixture123456"));
        assert!(!serialized.contains("opaque-mini-password"));
        assert!(!serialized.contains("opaque-mini-credential"));
    }

    #[test]
    fn emits_v2_final_reply_once_when_submission_repeats_it() {
        let root = json!({
            "instance_id": "final-reply",
            "trajectory_format": "mini-swe-agent-1.1",
            "info": {"submission": "done"},
            "messages": [
                {"role": "user", "content": "Finish the task"},
                {"role": "assistant", "content": "done"}
            ]
        });
        let session = parse_trajectory(root, Path::new("final-reply.traj.json")).unwrap();
        let replies = session
            .events
            .iter()
            .filter(|event| matches!(&event.kind, EventKind::AssistantOutput { content } if content == "done"))
            .count();
        assert_eq!(replies, 1);
        assert!(!session.events.iter().any(
            |event| matches!(&event.kind, EventKind::Reasoning { content, .. } if content == "done")
        ));
    }

    #[test]
    fn splits_only_bash_fences() {
        let (thought, commands) = split_bash_blocks(
            "THOUGHT: inspect\n```python\nprint('no')\n```\n```bash\nprintf ok\n```",
        );
        assert_eq!(thought, "inspect\n```python\nprint('no')\n```");
        assert_eq!(commands, vec!["printf ok"]);
        assert_eq!(split_bash_blocks("確認する").0, "確認する");
    }
}
