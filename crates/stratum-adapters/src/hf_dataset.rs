use crate::{redact, util::tool_category};
use anyhow::{anyhow, bail, ensure, Context, Result};
use flate2::read::GzDecoder;
use parquet::file::reader::{FileReader, SerializedFileReader};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use stratum_types::{
    EventFullPayload, EventKind, ExportReport, HarnessKind, ImportReport, ParsedSession,
    SessionStatus, SessionSummary, SpawnHint, TokenUsage, ToolCategory, TrajectoryEvent,
};

const PREVIEW_LIMIT: usize = 4096;
const SAMPLE_PATH: &str = "fixtures/hf/sample_swe_traces.jsonl";

pub fn import_dataset(
    paths: &[String],
    dataset_name: Option<&str>,
) -> Result<(ImportReport, Vec<ParsedSession>)> {
    let paths = paths
        .iter()
        .map(|path| import_path(Path::new(path)))
        .collect::<Result<Vec<_>>>()?;
    let dataset_name = dataset_name
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| default_dataset_name(&paths));
    let mut report = ImportReport {
        dataset_name: dataset_name.clone(),
        ..ImportReport::default()
    };
    let mut sessions = Vec::new();
    let mut used_session_ids = HashSet::new();

    for path in paths {
        let first_new_session = sessions.len();
        if let Err(error) = import_file(&path, &dataset_name, &mut sessions, &mut report.errors) {
            report.errors.push(format!("{}: {error:#}", path.display()));
        }
        deduplicate_session_ids(&mut sessions[first_new_session..], &mut used_session_ids);
    }
    report.imported = sessions.len() as u32;
    Ok((report, sessions))
}

pub fn export_dataset(
    sessions: &[ParsedSession],
    output_path: &Path,
    redact_secrets: bool,
) -> Result<ExportReport> {
    let output_path = dataset_path(output_path)?;
    if let Some(parent) = output_path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating export directory {}", parent.display()))?;
    }
    let file = File::create(&output_path)
        .with_context(|| format!("creating dataset {}", output_path.display()))?;
    let mut writer = BufWriter::new(file);

    for session in sessions {
        let mut row = export_session(session);
        if redact_secrets {
            redact::export(&mut row);
        }
        serde_json::to_writer(&mut writer, &row).context("serializing exported dataset row")?;
        writer.write_all(b"\n").context("writing dataset newline")?;
    }
    writer.flush().context("flushing exported dataset")?;
    Ok(ExportReport {
        exported: sessions.len() as u32,
        output_path: output_path.display().to_string(),
    })
}

fn default_dataset_name(paths: &[PathBuf]) -> String {
    if paths.len() == 1 {
        let name = paths[0]
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("huggingface");
        for suffix in [
            ".jsonl.zst",
            ".jsonl.gz",
            ".json.zst",
            ".json.gz",
            ".jsonl",
            ".json",
            ".parquet",
        ] {
            if let Some(stem) = name.strip_suffix(suffix) {
                return stem.to_owned();
            }
        }
    }
    "huggingface".to_owned()
}

fn import_path(path: &Path) -> Result<PathBuf> {
    let path = dataset_path(path)?;
    // Installed apps should never fall back to the build machine's checkout.
    if path == Path::new(SAMPLE_PATH) || !cfg!(debug_assertions) {
        return Ok(path);
    }
    // Prefer the user's working directory. Only resolve plain relative paths
    // inside the checkout. The sample also works without a checkout (open_text).
    if path
        .components()
        .all(|c| matches!(c, std::path::Component::Normal(_)))
        && !path.exists()
    {
        let local = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(&path);
        if local.is_file() {
            return dataset_path(&local);
        }
    }
    Ok(path)
}

fn dataset_path(path: &Path) -> Result<PathBuf> {
    let path = if let Ok(rest) = path.strip_prefix("~") {
        stratum_types::home_dir()
            .context("Home directory unavailable")?
            .join(rest)
    } else {
        path.to_owned()
    };
    ensure!(
        !redact::is_sensitive(&path) && !path.is_symlink(),
        "Unsafe dataset path"
    );
    Ok(path)
}

fn import_file(
    path: &Path,
    dataset_name: &str,
    sessions: &mut Vec<ParsedSession>,
    errors: &mut Vec<String>,
) -> Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if name.ends_with(".parquet") {
        let file = File::open(path).with_context(|| "opening Parquet dataset")?;
        let reader = SerializedFileReader::new(file).context("reading Parquet metadata")?;
        for (row_index, row) in reader.get_row_iter(None)?.enumerate() {
            let row_number = row_index + 1;
            match row {
                Ok(row) => import_row_value(
                    row.to_json_value(),
                    row_number,
                    path,
                    dataset_name,
                    sessions,
                    errors,
                ),
                Err(error) => errors.push(format!("{} row {row_number}: {error}", path.display())),
            }
        }
        return Ok(());
    }

    let reader = open_text(path, &name)?;
    if name.ends_with(".jsonl") || name.ends_with(".jsonl.gz") || name.ends_with(".jsonl.zst") {
        for (line_index, line) in BufReader::new(reader).split(b'\n').enumerate() {
            let row_number = line_index + 1;
            match line {
                Ok(line) => {
                    if line.iter().all(|byte| byte.is_ascii_whitespace()) {
                        continue;
                    }
                    match serde_json::from_slice(&line) {
                        Ok(row) => {
                            import_row_value(row, row_number, path, dataset_name, sessions, errors)
                        }
                        Err(error) => {
                            errors.push(format!("{} row {row_number}: {error}", path.display()))
                        }
                    }
                }
                Err(error) => {
                    errors.push(format!("{} row {row_number}: {error}", path.display()));
                    break;
                }
            }
        }
    } else if name.ends_with(".json") || name.ends_with(".json.gz") || name.ends_with(".json.zst") {
        let value: Value = serde_json::from_reader(reader).context("parsing JSON dataset")?;
        match value {
            Value::Array(rows) => {
                for (row_index, row) in rows.into_iter().enumerate() {
                    import_row_value(row, row_index + 1, path, dataset_name, sessions, errors);
                }
            }
            row => import_row_value(row, 1, path, dataset_name, sessions, errors),
        }
    } else {
        bail!("unsupported dataset extension (expected JSONL, JSON, .jsonl.zst/.gz, or .parquet)");
    }
    Ok(())
}

fn deduplicate_session_ids(sessions: &mut [ParsedSession], used_ids: &mut HashSet<String>) {
    for session in sessions {
        let base_id = session.summary.id.clone();
        if used_ids.insert(base_id.clone()) {
            continue;
        }
        let mut duplicate = 2;
        let unique_id = loop {
            let candidate = format!("{base_id}:duplicate-{duplicate}");
            if used_ids.insert(candidate.clone()) {
                break candidate;
            }
            duplicate += 1;
        };
        session.summary.native_id = unique_id
            .strip_prefix("hf:")
            .unwrap_or(&unique_id)
            .to_owned();
        session.summary.id = unique_id;
        for event in &mut session.events {
            event.id = format!("{}:event:{}", session.summary.id, event.index);
        }
        for payload in &mut session.payloads {
            payload.session_id = session.summary.id.clone();
        }
    }
}

fn open_text(path: &Path, lowercase_name: &str) -> Result<Box<dyn Read>> {
    // Bundle only the sample, so installed apps need neither a checkout nor a fixed cwd.
    if path == Path::new(SAMPLE_PATH) && !path.try_exists()? {
        return Ok(Box::new(
            &include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/../../fixtures/hf/sample_swe_traces.jsonl"
            ))[..],
        ));
    }
    let file = File::open(path).with_context(|| "opening dataset")?;
    if lowercase_name.ends_with(".gz") {
        Ok(Box::new(GzDecoder::new(file)))
    } else if lowercase_name.ends_with(".zst") {
        Ok(Box::new(
            zstd::stream::read::Decoder::new(file).context("opening zstd stream")?,
        ))
    } else {
        Ok(Box::new(file))
    }
}

fn import_row_value(
    row: Value,
    row_number: usize,
    path: &Path,
    dataset_name: &str,
    sessions: &mut Vec<ParsedSession>,
    errors: &mut Vec<String>,
) {
    match parse_row(&row, row_number, path, dataset_name) {
        Ok(session) => sessions.push(session),
        Err(error) => errors.push(format!("{} row {row_number}: {error:#}", path.display())),
    }
}

fn parse_row(
    row: &Value,
    row_number: usize,
    path: &Path,
    dataset_name: &str,
) -> Result<ParsedSession> {
    let object = row
        .as_object()
        .ok_or_else(|| anyhow!("expected a JSON object"))?;
    let messages = row_messages(row)?;
    let source_id = row_source_id(object, path, row_number);
    let native_id = dataset_native_id(dataset_name, &source_id);
    let mut session = ParsedSession::new(SessionSummary::new(
        HarnessKind::HfDataset,
        native_id,
        path.display().to_string(),
    ));
    session.summary.dataset_name = Some(dataset_name.to_owned());
    session.summary.title = source_id;
    session.summary.model = object.get("model").and_then(scalar_string);
    session.summary.reward = object
        .get("reward")
        .or_else(|| object.get("score"))
        .and_then(numeric);
    session.summary.resolved = object
        .get("resolved")
        .and_then(boolean)
        .or_else(|| row.pointer("/info/resolved").and_then(boolean));
    session.summary.status = match session.summary.resolved {
        Some(true) => SessionStatus::Completed,
        Some(false) => SessionStatus::Failed,
        None => match session.summary.reward {
            Some(reward) if reward > 0.0 => SessionStatus::Completed,
            Some(_) => SessionStatus::Failed,
            None => SessionStatus::Unknown,
        },
    };
    for key in ["repo", "split"] {
        if let Some(value) = object.get(key).and_then(scalar_string) {
            session.summary.tags.push(format!("{key}:{value}"));
        }
    }
    let row_usage = object
        .get("token_usage")
        .or_else(|| object.get("usage"))
        .filter(|usage| usage.is_object());
    if let Some(usage) = row_usage {
        apply_usage(&mut session.summary.token_usage, usage);
    }
    session.summary.started_at_ms = ["started_at_ms", "timestamp_ms"]
        .into_iter()
        .find_map(|key| {
            object.get(key).and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
            })
        })
        .or_else(|| object.get("timestamp").and_then(timestamp_ms))
        .unwrap_or(0);

    let mut state = MessageState::default();
    for (message_index, message) in messages.iter().enumerate() {
        if !message.is_object() {
            bail!("message {} must be an object", message_index + 1);
        }
        if row_usage.is_none() {
            if let Some(usage) = message_usage(message) {
                apply_usage(&mut session.summary.token_usage, usage);
            }
        }
        if session.summary.model.is_none() {
            session.summary.model = message.get("model").and_then(scalar_string);
        }
        parse_message(&mut session, message, message_index as u32, &mut state)?;
    }
    if session.summary.token_usage.cost_usd.is_none() {
        session.summary.token_usage.cost_usd = row
            .pointer("/info/model_stats/instance_cost")
            .and_then(numeric);
    }
    if session.events.is_empty() {
        bail!("row contains no importable message content or tool activity");
    }
    finalize_summary(&mut session);
    Ok(session)
}

fn row_source_id(object: &Map<String, Value>, path: &Path, row_number: usize) -> String {
    let instance_id = object.get("instance_id").and_then(scalar_string);
    let attempt_id = ["session_id", "id"]
        .into_iter()
        .find_map(|key| object.get(key).and_then(scalar_string));
    match (instance_id, attempt_id) {
        (Some(instance_id), Some(attempt_id)) => {
            let attempt_id = attempt_id.strip_prefix("hf:").unwrap_or(&attempt_id);
            if attempt_id == instance_id {
                instance_id
            } else {
                format!("{instance_id}:{attempt_id}")
            }
        }
        (Some(source_id), None) | (None, Some(source_id)) => source_id,
        (None, None) => {
            let stem = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("row");
            format!("{stem}:row-{row_number}")
        }
    }
}

fn row_messages(row: &Value) -> Result<Vec<Value>> {
    let object = row
        .as_object()
        .ok_or_else(|| anyhow!("expected a JSON object"))?;
    for key in ["messages", "conversations", "history", "trajectory"] {
        if let Some(value) = object.get(key) {
            if let Some(messages) = value.as_array() {
                return Ok(messages.clone());
            }
            if let Some(text) = value.as_str() {
                let parsed: Value = serde_json::from_str(text)
                    .with_context(|| format!("decoding JSON string in {key}"))?;
                return parsed
                    .as_array()
                    .cloned()
                    .ok_or_else(|| anyhow!("{key} JSON string must contain an array"));
            }
            bail!("{key} must be an array");
        }
    }
    bail!("missing messages[], conversations[], history[], or trajectory[]")
}

fn dataset_native_id(dataset_name: &str, source_id: &str) -> String {
    let source_id = source_id.strip_prefix("hf:").unwrap_or(source_id);
    let prefix = format!("{dataset_name}:");
    if source_id.starts_with(&prefix) {
        source_id.to_owned()
    } else {
        format!("{prefix}{source_id}")
    }
}

#[derive(Default)]
struct MessageState {
    tool_names: HashMap<String, String>,
    last_call: Option<(String, String)>,
}

fn parse_message(
    session: &mut ParsedSession,
    message: &Value,
    turn_index: u32,
    state: &mut MessageState,
) -> Result<()> {
    let role = message_role(message);
    let timestamp = message.get("timestamp").and_then(timestamp_ms);
    match role.as_str() {
        "system" => {
            let content = content_text(message.get("content").or_else(|| message.get("value")));
            if !content.is_empty() {
                push_event(
                    session,
                    turn_index,
                    timestamp,
                    EventKind::SystemOrState {
                        label: "system".to_owned(),
                        detail: content,
                    },
                    message,
                    EventFullPayload::default(),
                );
            }
        }
        "user" => {
            let content = content_text(message.get("content").or_else(|| message.get("value")));
            if !content.is_empty() {
                push_event(
                    session,
                    turn_index,
                    timestamp,
                    EventKind::UserPrompt { content },
                    message,
                    EventFullPayload::default(),
                );
            }
        }
        "reasoning" => push_reasoning(session, message, turn_index, timestamp),
        "function_call" => {
            push_reasoning(session, message, turn_index, timestamp);
            push_tool_call(session, message, message, 0, turn_index, timestamp, state)?;
            if message
                .get("observation")
                .is_some_and(|value| !value.is_null())
            {
                push_tool_result(session, message, turn_index, timestamp, state);
            }
        }
        "tool" => push_tool_result(session, message, turn_index, timestamp, state),
        _ => {
            push_reasoning(session, message, turn_index, timestamp);
            let content = content_text(message.get("content").or_else(|| message.get("value")));
            if !content.is_empty() {
                push_event(
                    session,
                    turn_index,
                    timestamp,
                    EventKind::AssistantOutput { content },
                    message,
                    EventFullPayload::default(),
                );
            }
            let mut calls = message
                .get("tool_calls")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            if let Some(function_call) = message
                .get("function_call")
                .filter(|value| !value.is_null())
            {
                calls.push(function_call.clone());
            }
            if let Some(blocks) = message.get("content").and_then(Value::as_array) {
                calls.extend(blocks.iter().filter(|block| is_tool_call(block)).cloned());
            }
            if message.get("action").is_some_and(|value| !value.is_null()) && calls.is_empty() {
                calls.push(message.clone());
            }
            for (call_index, call) in calls.iter().enumerate() {
                push_tool_call(
                    session, call, message, call_index, turn_index, timestamp, state,
                )?;
            }
        }
    }
    Ok(())
}

fn message_role(message: &Value) -> String {
    let explicit_role = message
        .get("role")
        .or_else(|| message.get("from"))
        .or_else(|| message.get("type"))
        .and_then(Value::as_str);
    if explicit_role.is_none() {
        if message.get("action").is_some_and(|value| !value.is_null()) {
            return "function_call".to_owned();
        }
        if message
            .get("observation")
            .is_some_and(|value| !value.is_null())
        {
            return "tool".to_owned();
        }
    }
    let role = explicit_role.unwrap_or("assistant").to_ascii_lowercase();
    match role.as_str() {
        "human" => "user".to_owned(),
        "gpt" | "bot" | "model" => "assistant".to_owned(),
        "thought" | "thinking" => "reasoning".to_owned(),
        "function" | "function_call" | "tool_use" | "toolcall" | "action" => {
            "function_call".to_owned()
        }
        "observation" | "tool_result" | "toolresult" => "tool".to_owned(),
        other => other.to_owned(),
    }
}

fn is_tool_call(value: &Value) -> bool {
    value
        .get("type")
        .and_then(Value::as_str)
        .map(|kind| {
            matches!(
                kind,
                "tool_call" | "tool_use" | "toolCall" | "function_call"
            )
        })
        .unwrap_or(false)
}

fn push_reasoning(
    session: &mut ParsedSession,
    message: &Value,
    turn_index: u32,
    timestamp: Option<i64>,
) {
    let reasoning = reasoning_text(message);
    if !reasoning.is_empty() {
        push_event(
            session,
            turn_index,
            timestamp,
            EventKind::Reasoning {
                content: reasoning,
                summary: None,
                phase: None,
                token_count: None,
            },
            message,
            EventFullPayload::default(),
        );
    }
}

fn reasoning_text(message: &Value) -> String {
    let mut reasoning = ["reasoning_content", "thinking", "thought"]
        .into_iter()
        .find_map(|key| {
            message
                .get(key)
                .map(|value| content_text(Some(value)))
                .filter(|text| !text.is_empty())
        })
        .unwrap_or_default();
    if reasoning.is_empty() && message_role(message) == "reasoning" {
        reasoning = content_text(message.get("value").or_else(|| message.get("content")));
    }
    if reasoning.is_empty() {
        if let Some(blocks) = message.get("content").and_then(Value::as_array) {
            reasoning = blocks
                .iter()
                .filter(|block| {
                    block
                        .get("type")
                        .and_then(Value::as_str)
                        .map(|kind| matches!(kind, "thinking" | "reasoning"))
                        .unwrap_or(false)
                })
                .map(|block| content_text(Some(block)))
                .filter(|text| !text.is_empty())
                .collect::<Vec<_>>()
                .join("\n\n");
        }
    }
    reasoning
}

fn push_tool_call(
    session: &mut ParsedSession,
    call: &Value,
    raw_message: &Value,
    call_index: usize,
    turn_index: u32,
    timestamp: Option<i64>,
    state: &mut MessageState,
) -> Result<()> {
    let decoded;
    let call = if call.get("value").and_then(Value::as_str).is_some()
        && call.get("name").is_none()
        && call.get("function").is_none()
    {
        match serde_json::from_str::<Value>(call["value"].as_str().unwrap_or_default()) {
            Ok(value) if value.is_object() => {
                decoded = value;
                &decoded
            }
            _ => call,
        }
    } else {
        call
    };
    let function = call.get("function").filter(|value| value.is_object());
    let call_id = ["id", "call_id", "tool_call_id"]
        .into_iter()
        .find_map(|key| call.get(key).and_then(scalar_string))
        .unwrap_or_else(|| format!("call-{turn_index}-{call_index}"));
    let has_explicit_name = function
        .and_then(|function| function.get("name"))
        .or_else(|| call.get("name"))
        .or_else(|| call.get("tool_name"))
        .and_then(scalar_string)
        .is_some();
    let has_explicit_arguments = ["arguments", "args", "input"]
        .into_iter()
        .any(|key| call.get(key).is_some_and(|value| !value.is_null()));
    let swe_command = call
        .get("action")
        .and_then(Value::as_str)
        .filter(|command| !command.is_empty() && !has_explicit_name && !has_explicit_arguments);
    let tool_name = if swe_command.is_some() {
        "Bash".to_owned()
    } else {
        function
            .and_then(|function| function.get("name"))
            .or_else(|| call.get("name"))
            .or_else(|| call.get("tool_name"))
            .or_else(|| call.get("action"))
            .and_then(scalar_string)
            .unwrap_or_else(|| "function".to_owned())
    };
    let arguments = if let Some(command) = swe_command {
        json!({"command": command}).to_string()
    } else {
        function
            .and_then(|function| function.get("arguments"))
            .or_else(|| call.get("arguments"))
            .or_else(|| call.get("args"))
            .or_else(|| call.get("input"))
            .or_else(|| call.get("value"))
            .map(argument_text)
            .unwrap_or_else(|| "{}".to_owned())
    };
    let arguments_json = serde_json::from_str::<Value>(&arguments).ok();
    let category = tool_category(&tool_name);
    let command = arguments_json
        .as_ref()
        .and_then(|args| args.get("command").or_else(|| args.get("cmd")))
        .and_then(scalar_string);
    let target_path = arguments_json.as_ref().and_then(|args| {
        ["path", "file_path", "filename"]
            .into_iter()
            .find_map(|key| args.get(key).and_then(scalar_string))
    });
    let spawn_hint = if category == ToolCategory::Subagent {
        Some(SpawnHint {
            harness: HarnessKind::HfDataset,
            native_id: None,
            cwd: arguments_json
                .as_ref()
                .and_then(|args| args.get("cwd"))
                .and_then(scalar_string),
            model: arguments_json
                .as_ref()
                .and_then(|args| args.get("model"))
                .and_then(scalar_string),
            prompt: arguments_json
                .as_ref()
                .and_then(|args| args.get("prompt").or_else(|| args.get("task")))
                .and_then(scalar_string),
        })
    } else {
        None
    };
    let (arguments_preview, _) = preview(&arguments);
    state.tool_names.insert(call_id.clone(), tool_name.clone());
    state.last_call = Some((call_id.clone(), tool_name.clone()));
    push_event(
        session,
        turn_index,
        timestamp,
        EventKind::ToolCall {
            call_id,
            tool_name,
            category,
            arguments_preview,
            command,
            target_path,
            spawn_hint,
        },
        raw_message,
        EventFullPayload {
            arguments: Some(arguments),
            ..EventFullPayload::default()
        },
    );
    Ok(())
}

fn push_tool_result(
    session: &mut ParsedSession,
    message: &Value,
    turn_index: u32,
    timestamp: Option<i64>,
    state: &MessageState,
) {
    let fallback = state.last_call.clone();
    let call_id = ["tool_call_id", "call_id", "tool_use_id", "cause"]
        .into_iter()
        .find_map(|key| message.get(key).and_then(scalar_string))
        .or_else(|| fallback.as_ref().map(|(id, _)| id.clone()))
        .unwrap_or_else(|| format!("call-{turn_index}-0"));
    let tool_name = message
        .get("name")
        .or_else(|| message.get("tool_name"))
        .and_then(scalar_string)
        .or_else(|| state.tool_names.get(&call_id).cloned())
        .or_else(|| fallback.map(|(_, name)| name))
        .unwrap_or_else(|| "tool".to_owned());
    let output = ["content", "observation", "output", "value"]
        .into_iter()
        .find_map(|key| {
            message
                .get(key)
                .map(|value| content_text(Some(value)))
                .filter(|text| !text.is_empty())
        })
        .unwrap_or_default();
    let exit_code = message
        .get("exit_code")
        .or_else(|| message.get("returncode"))
        .and_then(Value::as_i64)
        .and_then(|code| i32::try_from(code).ok());
    let is_error = message
        .get("is_error")
        .or_else(|| message.get("isError"))
        .and_then(boolean)
        .or_else(|| {
            message
                .get("error")
                .map(|error| !error.is_null() && error != &Value::Bool(false))
        })
        .or_else(|| {
            message
                .get("status")
                .and_then(Value::as_str)
                .map(|status| status.eq_ignore_ascii_case("error"))
        })
        .unwrap_or_else(|| exit_code.is_some_and(|code| code != 0));
    let diff = message.get("diff").and_then(scalar_string);
    let (output_preview, has_more) = preview(&output);
    let diff_preview = diff.as_deref().map(|diff| preview(diff).0);
    push_event(
        session,
        turn_index,
        timestamp,
        EventKind::ToolResult {
            call_id,
            tool_name,
            is_error,
            exit_code,
            output_preview,
            output_byte_len: output.len(),
            has_more,
            diff_preview,
        },
        message,
        EventFullPayload {
            output: Some(output),
            diff,
            ..EventFullPayload::default()
        },
    );
}

fn push_event(
    session: &mut ParsedSession,
    turn_index: u32,
    timestamp_ms: Option<i64>,
    kind: EventKind,
    raw: &Value,
    mut payload: EventFullPayload,
) {
    let index = session.events.len() as u32;
    session.events.push(TrajectoryEvent {
        id: format!("{}:event:{index}", session.summary.id),
        index,
        turn_index,
        timestamp_ms,
        duration_ms: None,
        kind,
    });
    payload.session_id = session.summary.id.clone();
    payload.event_index = index;
    payload.raw = Some(raw.clone());
    session.payloads.push(payload);
}

fn finalize_summary(session: &mut ParsedSession) {
    session.summary.step_count = session.events.len() as u32;
    session.summary.reasoning_step_count = session
        .events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::Reasoning { .. }))
        .count() as u32;
    session.summary.tool_call_count = session
        .events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ToolCall { .. }))
        .count() as u32;
    session.summary.error_count = session
        .events
        .iter()
        .filter(|event| matches!(event.kind, EventKind::ToolResult { is_error: true, .. }))
        .count() as u32;
    session.summary.subagent_count = session
        .events
        .iter()
        .filter(|event| {
            matches!(
                event.kind,
                EventKind::ToolCall {
                    category: ToolCategory::Subagent,
                    ..
                } | EventKind::SubagentSpawn { .. }
            )
        })
        .count() as u32;
    let timestamps = session
        .events
        .iter()
        .filter_map(|event| event.timestamp_ms)
        .collect::<Vec<_>>();
    if let Some(first) = timestamps.iter().min() {
        if session.summary.started_at_ms == 0 {
            session.summary.started_at_ms = *first;
        }
    }
    if let Some(last) = timestamps.iter().max() {
        session.summary.ended_at_ms = Some(*last);
        session.summary.duration_ms = Some((last - session.summary.started_at_ms).max(0));
    }
}

fn content_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => blocks
            .iter()
            .filter(|block| {
                !block
                    .get("type")
                    .and_then(Value::as_str)
                    .map(|kind| {
                        matches!(
                            kind,
                            "thinking" | "reasoning" | "tool_use" | "tool_call" | "toolCall"
                        )
                    })
                    .unwrap_or(false)
            })
            .map(|block| content_text(Some(block)))
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Some(Value::Object(object)) => {
            for key in ["text", "content", "thinking", "value"] {
                if let Some(value) = object.get(key) {
                    return content_text(Some(value));
                }
            }
            Value::Object(object.clone()).to_string()
        }
        Some(other) => other.to_string(),
    }
}

fn argument_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "{}".to_owned(),
        other => other.to_string(),
    }
}

fn scalar_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(value) => Some(value.to_string()),
        Value::Object(object) => object
            .get("id")
            .or_else(|| object.get("name"))
            .and_then(scalar_string),
        _ => None,
    }
}

fn numeric(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

fn boolean(value: &Value) -> Option<bool> {
    value
        .as_bool()
        .or_else(|| match value.as_str()?.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "resolved" => Some(true),
            "false" | "0" | "no" | "unresolved" => Some(false),
            _ => None,
        })
}

fn timestamp_ms(value: &Value) -> Option<i64> {
    let number = value
        .as_i64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))?;
    if number.abs() < 100_000_000_000 {
        Some(number.saturating_mul(1000))
    } else {
        Some(number)
    }
}

fn message_usage(message: &Value) -> Option<&Value> {
    message
        .get("usage")
        .or_else(|| message.pointer("/extra/response/usage"))
        .filter(|usage| usage.is_object())
}

fn apply_usage(total: &mut TokenUsage, usage: &Value) {
    total.input_tokens += usage_number(usage, &["input_tokens", "prompt_tokens", "input"]);
    total.output_tokens += usage_number(usage, &["output_tokens", "completion_tokens", "output"]);
    total.reasoning_tokens += usage_number(usage, &["reasoning_tokens", "reasoning"]).max(
        usage_number(usage, &["output_tokens_details.reasoning_tokens"]),
    );
    total.cached_tokens += usage_number(usage, &["cached_tokens", "cache_read", "cacheRead"]).max(
        usage_number(usage, &["prompt_tokens_details.cached_tokens"]),
    );
    let cost = ["cost_usd", "total_cost", "cost"]
        .into_iter()
        .find_map(|key| usage.get(key).and_then(numeric))
        .or_else(|| usage.pointer("/cost/total").and_then(numeric));
    if let Some(cost) = cost {
        total.cost_usd = Some(total.cost_usd.unwrap_or(0.0) + cost);
    }
}

fn usage_number(usage: &Value, keys: &[&str]) -> u64 {
    keys.iter()
        .find_map(|key| {
            let value = if key.contains('.') {
                let mut parts = key.split('.');
                usage.pointer(&format!(
                    "/{}/{}",
                    parts.next().unwrap_or_default(),
                    parts.next().unwrap_or_default()
                ))
            } else {
                usage.get(*key)
            }?;
            value
                .as_u64()
                .or_else(|| value.as_f64().map(|number| number.max(0.0) as u64))
        })
        .unwrap_or(0)
}

fn preview(text: &str) -> (String, bool) {
    if text.len() <= PREVIEW_LIMIT {
        return (text.to_owned(), false);
    }
    let mut end = PREVIEW_LIMIT;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_owned(), true)
}

// The index stores either a normalized event or the adapter's original
// message. A single original message may contain both reasoning and output.
fn full_text<'a>(
    preview: &'a str,
    raw: Option<&Value>,
    harness: HarnessKind,
    reasoning: bool,
) -> std::borrow::Cow<'a, str> {
    let Some((prefix, raw)) = preview.strip_suffix('…').zip(raw) else {
        return preview.into();
    };
    let matches_preview = |full: &String| full.len() > preview.len() && full.starts_with(prefix);
    let text = match harness {
        _ if raw.get("kind").is_some() && raw.get("turn_index").is_some() => {
            raw_string(Some(raw), &["content", "detail"])
        }
        // Pi emits individual assistant blocks, DSH individual stream entries.
        HarnessKind::Pi => {
            let message = &raw["message"];
            match (message["role"].as_str(), message["content"].as_array()) {
                (Some("assistant"), Some(blocks)) => blocks
                    .iter()
                    .filter(|block| block["type"] == if reasoning { "thinking" } else { "text" })
                    .map(|block| content_text(Some(block)))
                    .find(matches_preview),
                _ => raw_string(Some(message), &["content"]),
            }
        }
        HarnessKind::DeepseekHarness => {
            let data = raw.get("data").unwrap_or(raw);
            data["stream"]
                .as_array()
                .into_iter()
                .flatten()
                .map(crate::dsh::stream_text)
                .find(matches_preview)
                .or_else(|| {
                    raw_string(
                        Some(data.get("message").unwrap_or(data)),
                        &["content", "text"],
                    )
                })
        }
        HarnessKind::OpenCode => {
            raw_string(Some(raw), &["text", "reasoning", "content", "description"])
        }
        HarnessKind::MiniSweAgent if reasoning => {
            raw_string(Some(raw), &["reasoning_content", "thinking"]).or_else(|| {
                raw["content"]
                    .as_str()
                    .map(|s| crate::mini_swe::split_bash_blocks(s).0)
            })
        }
        HarnessKind::HfDataset if reasoning => Some(reasoning_text(raw)),
        _ => raw_string(Some(raw), &["content", "value", "detail"]),
    };
    text.filter(matches_preview)
        .map_or_else(|| preview.into(), Into::into)
}

fn export_session(session: &ParsedSession) -> Value {
    let payloads = session
        .payloads
        .iter()
        .map(|payload| (payload.event_index, payload))
        .collect::<HashMap<_, _>>();
    let mut messages = Vec::new();
    for event in &session.events {
        let payload = payloads.get(&event.index).copied();
        let raw = payload.and_then(|payload| payload.raw.as_ref());
        let harness = session.summary.harness;
        match &event.kind {
            EventKind::UserPrompt { content } => messages
                .push(json!({"role": "user", "content": full_text(content, raw, harness, false)})),
            EventKind::SystemOrState { label, detail } => {
                messages.push(json!({"role": "system", "name": label, "content": full_text(detail, raw, harness, false)}));
            }
            EventKind::Reasoning { content, .. } => {
                let assistant = ensure_assistant(&mut messages);
                append_text(
                    assistant,
                    "reasoning_content",
                    &full_text(content, raw, harness, true),
                );
            }
            EventKind::AssistantOutput { content } => {
                let assistant = ensure_assistant(&mut messages);
                append_text(
                    assistant,
                    "content",
                    &full_text(content, raw, harness, false),
                );
            }
            EventKind::ToolCall {
                call_id,
                tool_name,
                arguments_preview,
                ..
            } => {
                let arguments = payload
                    .and_then(|payload| payload.arguments.clone())
                    .or_else(|| raw_string(raw, &["arguments", "args", "input"]))
                    .unwrap_or_else(|| arguments_preview.clone());
                let assistant = ensure_assistant(&mut messages);
                assistant["tool_calls"]
                    .as_array_mut()
                    .expect("initialized tool_calls")
                    .push(json!({
                        "id": call_id,
                        "type": "function",
                        "function": {"name": tool_name, "arguments": arguments}
                    }));
            }
            EventKind::ToolResult {
                call_id,
                tool_name,
                is_error,
                exit_code,
                output_preview,
                diff_preview,
                ..
            } => {
                let output = payload
                    .and_then(|payload| payload.output.clone())
                    .or_else(|| raw_string(raw, &["content", "output", "observation"]))
                    .unwrap_or_else(|| output_preview.clone());
                let diff = payload
                    .and_then(|payload| payload.diff.clone())
                    .or_else(|| diff_preview.clone());
                let mut message = json!({
                    "role": "tool",
                    "tool_call_id": call_id,
                    "name": tool_name,
                    "content": output,
                });
                if *is_error {
                    message["is_error"] = Value::Bool(true);
                }
                if let Some(exit_code) = exit_code {
                    message["exit_code"] = json!(exit_code);
                }
                if let Some(diff) = diff {
                    message["diff"] = Value::String(diff);
                }
                messages.push(message);
            }
            EventKind::SubagentSpawn { link } => {
                messages.push(json!({
                    "role": "system",
                    "name": "subagent_spawn",
                    "content": serde_json::to_string(link).unwrap_or_default(),
                }));
            }
        }
    }
    for message in &messages {
        debug_assert!(
            message.get("role").and_then(Value::as_str) != Some("assistant")
                || !message["content"].as_str().unwrap_or_default().is_empty()
                || !message["reasoning_content"]
                    .as_str()
                    .unwrap_or_default()
                    .is_empty()
                || !message["tool_calls"].as_array().is_none_or(Vec::is_empty)
        );
    }

    let mut row = Map::new();
    row.insert("session_id".to_owned(), json!(session.summary.id));
    row.insert("instance_id".to_owned(), json!(session.summary.native_id));
    row.insert("harness".to_owned(), json!(session.summary.harness));
    row.insert(
        "dataset_name".to_owned(),
        json!(session.summary.dataset_name),
    );
    row.insert("model".to_owned(), json!(session.summary.model));
    row.insert("token_usage".to_owned(), json!(session.summary.token_usage));
    row.insert("reward".to_owned(), json!(session.summary.reward));
    row.insert("resolved".to_owned(), json!(session.summary.resolved));
    for tag in &session.summary.tags {
        if let Some((key, value)) = tag.split_once(':') {
            if matches!(key, "repo" | "split") {
                row.insert(key.to_owned(), json!(value));
            }
        }
    }
    row.insert("messages".to_owned(), Value::Array(messages));
    Value::Object(row)
}

fn ensure_assistant(messages: &mut Vec<Value>) -> &mut Value {
    if messages
        .last()
        .and_then(|message| message.get("role"))
        .and_then(Value::as_str)
        != Some("assistant")
    {
        messages.push(json!({
            "role": "assistant",
            "content": "",
            "reasoning_content": "",
            "tool_calls": [],
        }));
    }
    messages.last_mut().expect("assistant was inserted")
}

fn append_text(message: &mut Value, key: &str, text: &str) {
    let current = message[key].as_str().unwrap_or_default();
    let combined = if current.is_empty() {
        text.to_owned()
    } else if text.is_empty() {
        current.to_owned()
    } else {
        format!("{current}\n\n{text}")
    };
    message[key] = Value::String(combined);
}

fn raw_string(raw: Option<&Value>, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| {
        raw?.get(*key)
            .map(|value| content_text(Some(value)))
            .filter(|text| !text.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use parquet::data_type::{BoolType, ByteArray, ByteArrayType, DoubleType};
    use parquet::file::writer::SerializedFileWriter;
    use parquet::schema::parser::parse_message_type;
    use std::sync::Arc;
    use tempfile::{Builder, TempDir};

    fn write_temp(suffix: &str, text: &str) -> tempfile::NamedTempFile {
        let mut file = Builder::new().suffix(suffix).tempfile().unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file
    }

    fn import_text(text: &str) -> (ImportReport, Vec<ParsedSession>) {
        let file = write_temp(".jsonl", text);
        import_dataset(&[file.path().display().to_string()], Some("bench")).unwrap()
    }

    #[test]
    fn expands_only_a_leading_home_component() {
        assert_eq!(
            dataset_path(Path::new("~/Downloads/traces.jsonl")).unwrap(),
            stratum_types::home_dir()
                .unwrap()
                .join("Downloads/traces.jsonl")
        );
        assert!(dataset_path(Path::new("~/.env.local")).is_err());
        for path in ["~other/file", "out/~/file", "./file", "/tmp/file"] {
            assert_eq!(dataset_path(Path::new(path)).unwrap(), Path::new(path));
        }
    }

    #[test]
    fn sample_is_embedded_even_without_a_checkout() {
        let mut bytes = Vec::new();
        open_text(Path::new(SAMPLE_PATH), "sample_swe_traces.jsonl")
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(
            bytes,
            include_bytes!("../../../fixtures/hf/sample_swe_traces.jsonl")
        );
    }

    #[test]
    fn bundled_swe_dataset_is_rich_and_valid() {
        let path =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/hf/sample_swe_traces.jsonl");
        let (report, sessions) =
            import_dataset(&[path.display().to_string()], Some("swe-smith-sample")).unwrap();
        assert_eq!(report.imported, 10, "errors: {:?}", report.errors);
        assert!(report.errors.is_empty());
        assert_eq!(
            sessions
                .iter()
                .filter(|session| session.summary.resolved == Some(true))
                .count(),
            6
        );
        assert_eq!(
            sessions
                .iter()
                .filter(|session| session.summary.resolved == Some(false))
                .count(),
            4
        );
        assert_eq!(
            sessions
                .iter()
                .map(|session| session.summary.subagent_count)
                .sum::<u32>(),
            2
        );
        assert!(sessions.iter().all(|session| session.events.len() >= 7));
        assert!(sessions
            .iter()
            .all(|session| session.summary.reasoning_step_count >= 1));
        assert!(sessions
            .iter()
            .all(|session| session.summary.id.starts_with("hf:swe-smith-sample:")));
        assert_eq!(sessions[2].summary.tool_call_count, 4);
        assert_eq!(sessions[2].summary.error_count, 3);
        assert_eq!(
            sessions[0].summary.tags,
            ["repo:django/django", "split:train"]
        );
        assert!(sessions[0].events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ToolResult {
                diff_preview: Some(_),
                ..
            }
        )));
    }

    #[test]
    fn hf_chat_import_preserves_reasoning_tools_usage_and_full_payloads() {
        let long_output = "ok\n".repeat(3000);
        let row = json!({
            "instance_id": "repo-42",
            "repo": "acme/project",
            "split": "train",
            "model": "test-model",
            "score": 0.75,
            "resolved": true,
            "messages": [
                {"role": "user", "content": "Fix it"},
                {"role": "assistant", "content": "Done", "reasoning_content": "Inspect first", "tool_calls": [
                    {"id": "call-a", "type": "function", "function": {"name": "Bash", "arguments": {"command": "cargo test"}}}
                ], "usage": {"prompt_tokens": 10, "completion_tokens": 7, "output_tokens_details": {"reasoning_tokens": 3}, "cost": {"total": 0.25}}},
                {"role": "tool", "tool_call_id": "call-a", "content": long_output, "exit_code": 0}
            ]
        });
        let (report, sessions) = import_text(&serde_json::to_string(&row).unwrap());
        assert!(report.errors.is_empty());
        let session = &sessions[0];
        assert_eq!(session.summary.id, "hf:bench:repo-42");
        assert_eq!(session.summary.reward, Some(0.75));
        assert_eq!(session.summary.status, SessionStatus::Completed);
        assert_eq!(session.summary.token_usage.input_tokens, 10);
        assert_eq!(session.summary.token_usage.output_tokens, 7);
        assert_eq!(session.summary.token_usage.reasoning_tokens, 3);
        assert_eq!(session.summary.token_usage.cost_usd, Some(0.25));
        assert_eq!(session.summary.step_count, 5);
        assert!(session.events.iter().any(|event| matches!(
            event.kind,
            EventKind::ToolCall {
                category: ToolCategory::Shell,
                ..
            }
        )));
        let result = session
            .events
            .iter()
            .find_map(|event| match &event.kind {
                EventKind::ToolResult {
                    output_preview,
                    has_more,
                    output_byte_len,
                    ..
                } => Some((output_preview, has_more, output_byte_len)),
                _ => None,
            })
            .unwrap();
        assert!(*result.1);
        assert_eq!(*result.2, long_output.len());
        assert!(result.0.len() <= PREVIEW_LIMIT);
        let payload = session
            .payloads
            .iter()
            .find(|payload| payload.event_index == 4)
            .unwrap();
        assert_eq!(payload.output.as_deref(), Some(long_output.as_str()));
        assert!(payload.raw.is_some());
    }

    #[test]
    fn sharegpt_hermes_history_and_trajectory_are_supported() {
        let rows = json!([
            {"instance_id": "sharegpt", "conversations": [
                {"from": "system", "value": "Be careful"},
                {"from": "human", "value": "Repair the parser"},
                {"from": "thought", "value": "Read the grammar"},
                {"from": "function_call", "value": "{\"name\":\"Read\",\"arguments\":{\"path\":\"parser.py\"}}"},
                {"from": "observation", "value": "grammar source"},
                {"from": "gpt", "value": "Patched"}
            ]},
            {"instance_id": "hermes", "conversations": [
                {"from": "human", "value": "Run tests"},
                {"from": "gpt", "thought": "Use the focused suite", "function_call": {"name": "Bash", "arguments": {"command": "pytest -q"}}},
                {"from": "observation", "value": "12 passed"}
            ]},
            {"instance_id": "history", "history": [
                {"role": "user", "content": "Investigate"},
                {"action": "Bash", "args": {"command": "git status"}, "id": "h-call"},
                {"observation": "clean", "tool_call_id": "h-call", "name": "Bash"}
            ]},
            {"instance_id": "trajectory", "trajectory": [
                {"role": "assistant", "reasoning_content": "Check tests", "tool_calls": [{"id": "t-call", "function": {"name": "Bash", "arguments": "{\"command\":\"pytest\"}"}}]},
                {"role": "tool", "tool_call_id": "t-call", "content": "passed"}
            ]}
        ]);
        let file = write_temp(".json", &serde_json::to_string(&rows).unwrap());
        let (report, sessions) =
            import_dataset(&[file.path().display().to_string()], Some("mixed")).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(sessions.len(), 4);
        assert_eq!(sessions[0].summary.tool_call_count, 1);
        assert!(sessions[0]
            .events
            .iter()
            .any(|event| matches!(event.kind, EventKind::Reasoning { .. })));
        assert_eq!(sessions[1].summary.tool_call_count, 1);
        assert!(sessions[1].events.iter().any(|event| matches!(&event.kind, EventKind::ToolCall { tool_name, .. } if tool_name == "Bash")));
        assert_eq!(sessions[2].summary.tool_call_count, 1);
        assert!(sessions[2].events.iter().any(|event| matches!(&event.kind, EventKind::ToolResult { output_preview, .. } if output_preview == "clean")));
        assert_eq!(sessions[3].summary.tool_call_count, 1);
    }

    #[test]
    fn attempt_ids_are_unique_deterministic_and_stable_on_reimport() {
        let rows = [
            json!({"instance_id": "issue-7", "session_id": "attempt-a", "messages": [{"role": "user", "content": "first"}]}),
            json!({"instance_id": "issue-7", "session_id": "attempt-b", "messages": [{"role": "user", "content": "second"}]}),
            json!({"instance_id": "issue-7", "session_id": "attempt-a", "messages": [{"role": "user", "content": "retry"}]}),
        ];
        let text = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let (report, sessions) = import_text(&text);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let ids = sessions
            .iter()
            .map(|session| session.summary.id.as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            ids,
            [
                "hf:bench:issue-7:attempt-a",
                "hf:bench:issue-7:attempt-b",
                "hf:bench:issue-7:attempt-a:duplicate-2",
            ]
        );
        for session in &sessions {
            assert!(session
                .events
                .iter()
                .all(|event| event.id.starts_with(&session.summary.id)));
            assert!(session
                .payloads
                .iter()
                .all(|payload| payload.session_id == session.summary.id));
        }

        let directory = TempDir::new().unwrap();
        let output = directory.path().join("attempts.jsonl");
        export_dataset(&sessions, &output, false).unwrap();
        let (reimport_report, reimported) =
            import_dataset(&[output.display().to_string()], Some("bench")).unwrap();
        assert!(reimport_report.errors.is_empty());
        assert_eq!(
            reimported
                .iter()
                .map(|session| session.summary.id.as_str())
                .collect::<Vec<_>>(),
            ids
        );
    }

    #[test]
    fn swe_thought_and_command_round_trip_and_null_fields_are_ignored() {
        let rows = [
            json!({"instance_id": "swe", "history": [{"thought": "inspect", "action": "ls", "observation": "files"}]}),
            json!({"instance_id": "nullable", "messages": [
                {"role": "user", "content": "hello", "action": null},
                {"role": "assistant", "content": "done", "action": null, "function_call": null}
            ]}),
        ];
        let text = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        let (report, sessions) = import_text(&text);
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(sessions[0].summary.reasoning_step_count, 1);
        assert_eq!(sessions[0].summary.tool_call_count, 1);
        assert!(sessions[0].events.iter().any(|event| matches!(
            &event.kind,
            EventKind::Reasoning { content, .. } if content == "inspect"
        )));
        assert!(sessions[0].events.iter().any(|event| matches!(
            &event.kind,
            EventKind::ToolCall { tool_name, command: Some(command), .. }
                if tool_name == "Bash" && command == "ls"
        )));
        assert_eq!(sessions[1].events.len(), 2);
        assert_eq!(sessions[1].summary.tool_call_count, 0);
        assert!(matches!(
            sessions[1].events[0].kind,
            EventKind::UserPrompt { .. }
        ));

        let directory = TempDir::new().unwrap();
        let output = directory.path().join("swe.jsonl");
        export_dataset(&sessions[..1], &output, false).unwrap();
        let exported: Value =
            serde_json::from_str(&std::fs::read_to_string(output).unwrap()).unwrap();
        assert_eq!(exported["messages"][0]["reasoning_content"], "inspect");
        let arguments = exported["messages"][0]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .unwrap();
        let arguments: Value = serde_json::from_str(arguments).unwrap();
        assert_eq!(arguments, json!({"command": "ls"}));
        assert_eq!(exported["messages"][1]["content"], "files");
    }

    #[test]
    fn malformed_utf8_and_empty_messages_are_isolated_by_row() {
        let mut file = Builder::new().suffix(".jsonl").tempfile().unwrap();
        file.write_all(b"{\"instance_id\":\"before\",\"messages\":[{\"role\":\"user\",\"content\":\"one\"}]}\n").unwrap();
        file.write_all(&[0xff, 0xfe, b'\n']).unwrap();
        file.write_all(b"{\"instance_id\":\"empty\",\"messages\":[{}]}\n")
            .unwrap();
        file.write_all(
            b"{\"instance_id\":\"after\",\"messages\":[{\"role\":\"user\",\"content\":\"two\"}]}\n",
        )
        .unwrap();

        let (report, sessions) =
            import_dataset(&[file.path().display().to_string()], Some("recovery")).unwrap();
        assert_eq!(report.imported, 2);
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].summary.id, "hf:recovery:before");
        assert_eq!(sessions[1].summary.id, "hf:recovery:after");
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors[0].contains("row 2"), "{:?}", report.errors);
        assert!(report.errors[1].contains("row 3"), "{:?}", report.errors);
        assert!(
            report.errors[1].contains("no importable"),
            "{:?}",
            report.errors
        );
    }

    #[cfg(unix)]
    #[test]
    fn persistent_read_errors_stop_the_stream_and_later_files_still_import() {
        let directory = TempDir::new().unwrap();
        let unreadable = directory.path().join("bad.jsonl");
        std::fs::create_dir(&unreadable).unwrap();
        let valid = write_temp(
            ".jsonl",
            "{\"instance_id\":\"valid\",\"messages\":[{\"role\":\"user\",\"content\":\"hello\"}]}\n",
        );

        let (report, sessions) = import_dataset(
            &[
                unreadable.display().to_string(),
                valid.path().display().to_string(),
            ],
            Some("read-errors"),
        )
        .unwrap();

        assert_eq!(report.imported, 1);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].summary.id, "hf:read-errors:valid");
        assert_eq!(report.errors.len(), 1, "{:?}", report.errors);
        assert!(report.errors[0].contains("row 1"), "{:?}", report.errors);
    }

    #[test]
    fn compressed_jsonl_and_invalid_rows_do_not_abort_import() {
        let source = concat!(
            "{\"instance_id\":\"ok\",\"messages\":[{\"role\":\"user\",\"content\":\"hello\"}]}\n",
            "not-json\n",
            "{\"instance_id\":\"bad\",\"messages\":\"wrong\"}\n"
        );
        let mut gzip = Builder::new().suffix(".jsonl.gz").tempfile().unwrap();
        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(source.as_bytes()).unwrap();
        gzip.write_all(&encoder.finish().unwrap()).unwrap();
        let mut zstd_file = Builder::new().suffix(".jsonl.zst").tempfile().unwrap();
        zstd::stream::copy_encode(source.as_bytes(), &mut zstd_file, 3).unwrap();

        for file in [gzip, zstd_file] {
            let (report, sessions) =
                import_dataset(&[file.path().display().to_string()], Some("compressed")).unwrap();
            assert_eq!(sessions.len(), 1);
            assert_eq!(report.imported, 1);
            assert_eq!(report.errors.len(), 2);
        }
    }

    #[test]
    fn parquet_rows_import_without_arrow() {
        let file = Builder::new().suffix(".parquet").tempfile().unwrap();
        let schema = Arc::new(
            parse_message_type(
                "message schema {
                REQUIRED BINARY instance_id (UTF8);
                OPTIONAL GROUP messages (LIST) {
                    REPEATED GROUP list {
                        REQUIRED GROUP element {
                            REQUIRED BINARY role (UTF8);
                            OPTIONAL BINARY content (UTF8);
                            OPTIONAL BINARY reasoning_content (UTF8);
                            OPTIONAL BINARY action (UTF8);
                            OPTIONAL GROUP function_call {
                                OPTIONAL BINARY name (UTF8);
                                OPTIONAL BINARY arguments (UTF8);
                            }
                        }
                    }
                }
                REQUIRED BOOLEAN resolved;
                REQUIRED DOUBLE reward;
            }",
            )
            .unwrap(),
        );
        let mut writer =
            SerializedFileWriter::new(file.as_file(), schema, Default::default()).unwrap();
        let mut group = writer.next_row_group().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<ByteArrayType>()
            .write_batch(&[ByteArray::from("pq-1")], None, None)
            .unwrap();
        column.close().unwrap();
        let roles = ["user", "assistant", "assistant"].map(ByteArray::from);
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<ByteArrayType>()
            .write_batch(&roles, Some(&[2, 2, 2]), Some(&[0, 1, 1]))
            .unwrap();
        column.close().unwrap();
        let contents = ["Fix a bug", "", "Fixed"].map(ByteArray::from);
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<ByteArrayType>()
            .write_batch(&contents, Some(&[3, 3, 3]), Some(&[0, 1, 1]))
            .unwrap();
        column.close().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<ByteArrayType>()
            .write_batch(
                &[ByteArray::from("Inspect first")],
                Some(&[2, 3, 2]),
                Some(&[0, 1, 1]),
            )
            .unwrap();
        column.close().unwrap();
        for _ in 0..3 {
            let mut column = group.next_column().unwrap().unwrap();
            column
                .typed::<ByteArrayType>()
                .write_batch(&[], Some(&[2, 2, 2]), Some(&[0, 1, 1]))
                .unwrap();
            column.close().unwrap();
        }
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<BoolType>()
            .write_batch(&[true], None, None)
            .unwrap();
        column.close().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        column
            .typed::<DoubleType>()
            .write_batch(&[1.0], None, None)
            .unwrap();
        column.close().unwrap();
        group.close().unwrap();
        writer.close().unwrap();

        let (report, sessions) =
            import_dataset(&[file.path().display().to_string()], Some("parquet-bench")).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].summary.id, "hf:parquet-bench:pq-1");
        assert_eq!(sessions[0].summary.resolved, Some(true));
        assert_eq!(sessions[0].summary.reasoning_step_count, 1);
        assert_eq!(sessions[0].summary.tool_call_count, 0);
        assert_eq!(sessions[0].events.len(), 3);
        assert!(matches!(
            sessions[0].events[0].kind,
            EventKind::UserPrompt { .. }
        ));
    }

    #[test]
    fn export_uses_full_payloads_and_round_trips() {
        let long_output = "x".repeat(5000);
        let row = json!({
            "instance_id": "round-trip",
            "repo": "acme/repo",
            "split": "test",
            "model": "model-a",
            "resolved": true,
            "reward": 1.0,
            "token_usage": {"input_tokens": 100, "output_tokens": 50, "reasoning_tokens": 20, "cached_tokens": 10, "cost_usd": 0.5},
            "messages": [
                {"role": "user", "content": "Fix"},
                {"role": "assistant", "reasoning_content": "Plan", "tool_calls": [{"id": "c1", "function": {"name": "Edit", "arguments": {"path": "a.rs", "replacement": "new"}}}]},
                {"role": "tool", "tool_call_id": "c1", "content": long_output, "diff": "+new"}
            ]
        });
        let (_, sessions) = import_text(&serde_json::to_string(&row).unwrap());
        let directory = TempDir::new().unwrap();
        let output = directory.path().join("nested/export.jsonl");
        let report = export_dataset(&sessions, &output, false).unwrap();
        assert_eq!(report.exported, 1);
        let exported = std::fs::read_to_string(&output).unwrap();
        let value: Value = serde_json::from_str(exported.trim()).unwrap();
        assert_eq!(value["session_id"], "hf:bench:round-trip");
        assert_eq!(value["harness"], "hf_dataset");
        assert_eq!(value["token_usage"]["cached_tokens"], 10);
        assert_eq!(value["repo"], "acme/repo");
        assert_eq!(value["messages"][1]["reasoning_content"], "Plan");
        assert!(
            value["messages"][1]["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .unwrap()
                .contains("replacement")
        );
        assert_eq!(
            value["messages"][2]["content"].as_str().unwrap().len(),
            5000
        );
        assert_eq!(value["messages"][2]["diff"], "+new");

        let (second_report, reimported) =
            import_dataset(&[output.display().to_string()], Some("bench")).unwrap();
        assert!(
            second_report.errors.is_empty(),
            "{:?}",
            second_report.errors
        );
        assert_eq!(reimported[0].summary.id, sessions[0].summary.id);
        assert_eq!(
            reimported[0].summary.token_usage,
            sessions[0].summary.token_usage
        );
        assert_eq!(reimported[0].events.len(), sessions[0].events.len());
    }

    #[test]
    fn export_redacts_secrets_credentials_and_home_paths_only_when_requested() {
        let row = json!({
            "instance_id": "private",
            "messages": [
                {"role": "user", "content": "Read /Users/alice/project and C:\\Users\\alice\\secret.txt"},
                {"role": "assistant", "content": "Using sk-proj-abcdefghijklmnop", "tool_calls": [{"id": "c1", "function": {"name": "Bash", "arguments": serde_json::to_string(&json!({
                    "command": "API_KEY=abcdef",
                    "env": "HF_TOKEN=opaquevalue hf_abcdefghijklmnop",
                    "path": "C:\\Users\\alice\\secret.txt"
                })).unwrap()}}]},
                {"role": "tool", "tool_call_id": "c1", "content": "Authorization: Bearer abcdefghijklmnop\npassword=hunter2hunter"}
            ]
        });
        let (_, sessions) = import_text(&serde_json::to_string(&row).unwrap());
        let directory = TempDir::new().unwrap();
        let raw_path = directory.path().join("raw.jsonl");
        let redacted_path = directory.path().join("redacted.jsonl");
        export_dataset(&sessions, &raw_path, false).unwrap();
        export_dataset(&sessions, &redacted_path, true).unwrap();
        let raw = std::fs::read_to_string(raw_path).unwrap();
        assert!(raw.contains("sk-proj-abcdefghijklmnop"));
        assert!(raw.contains("/Users/alice/project"));

        let redacted = std::fs::read_to_string(redacted_path).unwrap();
        for secret in [
            "sk-proj-abcdefghijklmnop",
            "abcdefghijklmnop",
            "abcdef",
            "opaquevalue",
            "hf_abcdefghijklmnop",
            "hunter2hunter",
            "/Users/alice",
            "C:\\Users\\alice",
        ] {
            assert!(!redacted.contains(secret), "leaked {secret}: {redacted}");
        }
        assert!(redacted.contains("~/project"));
        assert!(redacted.contains("[REDACTED]"));
        let reparsed: Value = serde_json::from_str(redacted.trim()).unwrap();
        assert_eq!(reparsed["messages"][0]["role"], "user");
        let arguments = reparsed["messages"][1]["tool_calls"][0]["function"]["arguments"]
            .as_str()
            .unwrap();
        let arguments: Value = serde_json::from_str(arguments).unwrap();
        assert_eq!(arguments["command"], "API_KEY=[REDACTED]");
        assert_eq!(arguments["env"], "HF_TOKEN=[REDACTED] [REDACTED]");
        assert_eq!(arguments["path"], "~\\secret.txt");
    }

    #[test]
    fn preview_limit_is_utf8_safe_and_import_errors_are_reported() {
        let text = "é".repeat(3000);
        let (preview, has_more) = preview(&text);
        assert!(has_more);
        assert!(preview.len() <= PREVIEW_LIMIT);
        assert!(std::str::from_utf8(preview.as_bytes()).is_ok());

        let directory = TempDir::new().unwrap();
        let unsupported = directory.path().join("rows.csv");
        std::fs::write(&unsupported, "a,b\n").unwrap();
        let (report, sessions) =
            import_dataset(&[unsupported.display().to_string()], None).unwrap();
        assert!(sessions.is_empty());
        assert_eq!(report.errors.len(), 1);
        assert!(report.errors[0].contains("unsupported dataset extension"));
    }
}
