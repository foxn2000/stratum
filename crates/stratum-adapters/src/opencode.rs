use crate::{redact, util};
use anyhow::{ensure, Context, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    fs,
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
};
use stratum_types::{
    DatabaseCursor, DatabaseReader, EventKind, HarnessAdapter, HarnessKind, LineageEdge,
    ParseBatch, ParsedSession, Relation, SessionStatus,
};

pub struct OpenCodeAdapter;

impl HarnessAdapter for OpenCodeAdapter {
    fn harness(&self) -> HarnessKind {
        HarnessKind::OpenCode
    }

    fn discover(&self) -> Result<Vec<PathBuf>> {
        let mut files = Vec::new();
        for root in crate::data_roots("opencode") {
            if root.is_symlink() {
                continue;
            }
            let database = root.join("opencode.db");
            if database.exists() && !redact::is_sensitive(&database) {
                let metadata = fs::symlink_metadata(&database)?;
                if metadata.is_file() && !metadata.file_type().is_symlink() {
                    files.push(database);
                }
            }
            files.extend(util::collect_matching(&root.join("exports"), &|path| {
                path.extension()
                    .is_some_and(|extension| extension == "json")
            })?);
        }
        files.sort();
        files.dedup();
        Ok(files)
    }

    fn database_reader(&self, path: &Path) -> Option<DatabaseReader> {
        path.ends_with("opencode.db").then_some(read_database)
    }

    fn parse(
        &self,
        path: &Path,
        offset: u64,
        _previous: &[stratum_types::SessionSummary],
    ) -> Result<ParseBatch> {
        ensure!(offset == 0, "OpenCode snapshots restart at byte zero");
        ensure!(!redact::is_sensitive(path), "refusing credential file");
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            let root = util::read_json(path)?;
            let session = parse_export(&root, path)?;
            Ok(ParseBatch {
                sessions: vec![session],
                next_offset: 0,
            })
        } else {
            anyhow::bail!(
                "expected an OpenCode session export (use database_reader for opencode.db)"
            )
        }
    }
}

#[derive(Hash)]
struct SessionRow {
    id: String,
    parent_id: Option<String>,
    fork_session_id: Option<String>,
    fork_boundary: u32,
    directory: Option<String>,
    title: Option<String>,
    created: i64,
    updated: Option<i64>,
}

#[derive(Clone, Debug)]
struct MessageRow {
    id: String,
    kind: String,
    created: i64,
    data: Value,
}

#[derive(Clone, Debug)]
struct PartRow {
    message_id: String,
    ordinal: i64,
    kind: String,
    call_id: Option<String>,
    created: i64,
    data: Value,
}

fn read_database(
    path: &Path,
    known: &HashMap<String, DatabaseCursor>,
    emit: &mut dyn FnMut(ParsedSession, DatabaseCursor) -> Result<()>,
) -> Result<HashSet<String>> {
    ensure!(!redact::is_sensitive(path), "refusing credential file");
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| format!("open OpenCode database {} read-only", path.display()))?;
    // Pin one WAL snapshot for metadata, payloads and the final set of live IDs.
    connection.execute_batch(
        "PRAGMA query_only=ON; PRAGMA cache_size=-4096; PRAGMA mmap_size=0; BEGIN DEFERRED;",
    )?;
    let tables = table_names(&connection)?;
    let mut sessions = Vec::new();
    let mut live = HashSet::new();
    let mut children = HashMap::<String, u32>::new();
    for (table, v2) in [("session_v2", true), ("session", false)] {
        if !tables.contains(table) {
            continue;
        }
        for row in read_sessions(&connection, table, v2)? {
            let id = format!("opencode:{}", redact::text(&row.id));
            if !live.insert(id.clone()) {
                continue; // v2 owns this ID, even if legacy history is newer.
            }
            if let Some(parent) = row.parent_id.as_ref().or(row.fork_session_id.as_ref()) {
                *children.entry(parent.clone()).or_default() += 1;
            }
            sessions.push((id, row, v2));
        }
    }
    // Check schema support once per table, including older databases without clocks.
    let mut timed = HashSet::new();
    for table in ["session_message", "session_part", "message", "part"] {
        if tables.contains(table) && columns(&connection, table)?.contains("time_updated") {
            timed.insert(table);
        }
    }
    for (id, row, v2) in sessions {
        let (messages, parts) = if v2 {
            ("session_message", "session_part")
        } else {
            ("message", "part")
        };
        let child_count = children.get(&row.id).copied().unwrap_or_default();
        let mut key = DefaultHasher::new();
        (&row, v2, child_count).hash(&mut key);
        let mut updated_ms = row.updated.unwrap_or_default();
        let mut versioned = row.updated.is_some();
        // A maximum alone misses ties, deletions and out-of-order updates. Fold
        // the ordered row keys and clocks into the cursor without reading JSON.
        for table in [messages, parts] {
            if !tables.contains(table) {
                continue;
            }
            table.hash(&mut key);
            if !timed.contains(table) {
                versioned = false;
                continue;
            }
            let mut stmt = connection.prepare_cached(&format!(
                "SELECT rowid,time_updated FROM {table} WHERE session_id=? ORDER BY rowid"
            ))?;
            let mut rows = stmt.query([&row.id])?;
            while let Some(record) = rows.next()? {
                let time = record.get::<_, Option<i64>>(1)?;
                versioned &= time.is_some();
                updated_ms = updated_ms.max(time.unwrap_or_default());
                (record.get::<_, i64>(0)?, time).hash(&mut key);
            }
        }
        let cursor = DatabaseCursor {
            updated_ms,
            fingerprint: key.finish() as i64,
        };
        if versioned && known.get(&id) == Some(&cursor) {
            continue;
        }
        let parts = if tables.contains(parts) {
            read_parts(&connection, parts, &row.id)?
        } else {
            Vec::new()
        };
        let (relation, boundary) = if row.parent_id.is_some() {
            (Relation::NativeSubagent, 0)
        } else {
            (Relation::Fork, row.fork_boundary)
        };
        let mut session = if tables.contains(messages) {
            let mut stmt = connection.prepare_cached(&message_sql(&connection, messages, v2)?)?;
            let records = stmt.query_and_then([&row.id], read_message)?;
            build_session(row, records, parts, path)?
        } else {
            build_session(row, std::iter::empty(), parts, path)?
        };
        session.summary.subagent_count = session.summary.subagent_count.max(child_count);
        if let Some(parent) = &session.summary.parent_session_id {
            session.edges.push(LineageEdge {
                parent_session_id: parent.clone(),
                parent_event_index: boundary,
                child_session_id: session.summary.id.clone(),
                relation,
                confidence: 1.0,
                evidence_reason: "OpenCode native parent/fork session identifier".into(),
            });
        }
        emit(session, cursor)?;
    }
    Ok(live)
}

fn table_names(connection: &Connection) -> Result<HashSet<String>> {
    let mut statement = connection.prepare("SELECT name FROM sqlite_master WHERE type='table'")?;
    let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

fn columns(connection: &Connection, table: &str) -> Result<HashSet<String>> {
    let mut statement = connection.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
    Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
}

fn selection(columns: &HashSet<String>, name: &str, fallback: &str) -> String {
    if columns.contains(name) {
        name.to_owned()
    } else {
        format!("{fallback} AS {name}")
    }
}

fn read_sessions(connection: &Connection, table: &str, v2: bool) -> Result<Vec<SessionRow>> {
    let columns = columns(connection, table)?;
    let fork = if v2 {
        selection(&columns, "fork_session_id", "NULL")
    } else {
        "NULL AS fork_session_id".into()
    };
    let boundary = if v2 {
        selection(&columns, "fork_boundary", "0")
    } else {
        "0 AS fork_boundary".into()
    };
    let sql = format!(
        "SELECT id, {}, {}, {}, {}, {}, {}, {} FROM {table}",
        selection(&columns, "parent_id", "NULL"),
        fork,
        boundary,
        selection(&columns, "directory", "NULL"),
        selection(&columns, "title", "NULL"),
        selection(&columns, "time_created", "0"),
        selection(&columns, "time_updated", "NULL"),
    );
    let mut statement = connection.prepare(&sql)?;
    let rows = statement.query_map([], |row| {
        Ok(SessionRow {
            id: row.get(0)?,
            parent_id: row.get(1)?,
            fork_session_id: row.get(2)?,
            fork_boundary: row.get::<_, i64>(3).unwrap_or(0).max(0) as u32,
            directory: row.get(4)?,
            title: row.get(5)?,
            created: row.get(6)?,
            updated: row.get(7)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

fn message_sql(connection: &Connection, table: &str, v2: bool) -> Result<String> {
    let columns = columns(connection, table)?;
    let kind = if v2 {
        selection(&columns, "type", "''")
    } else {
        "''".into()
    };
    let sequence = if v2 && columns.contains("seq") {
        "seq"
    } else {
        "rowid"
    };
    Ok(format!(
        "SELECT id, {kind}, {}, data FROM {table} WHERE session_id=? ORDER BY {sequence}, time_created",
        selection(&columns, "time_created", "0"),
    ))
}

fn read_message(row: &rusqlite::Row<'_>) -> Result<MessageRow> {
    Ok(MessageRow {
        id: row.get(0)?,
        kind: row.get(1)?,
        created: row.get(2)?,
        data: util::parse_json(row.get_ref(3)?.as_str()?.as_bytes())?,
    })
}

fn read_parts(connection: &Connection, table: &str, id: &str) -> Result<Vec<PartRow>> {
    let columns = columns(connection, table)?;
    let sql = format!(
        "SELECT message_id, {}, {}, {}, {}, data FROM {table} WHERE session_id=?",
        selection(&columns, "ordinal", "rowid"),
        selection(&columns, "type", "''"),
        selection(&columns, "call_id", "NULL"),
        selection(&columns, "time_created", "0"),
    );
    let mut statement = connection.prepare_cached(&sql)?;
    let rows = statement.query_and_then([id], |row| -> Result<PartRow> {
        let data = util::parse_json(row.get_ref(5)?.as_str()?.as_bytes())?;
        let kind: String = row.get(2)?;
        let kind = if kind.is_empty() {
            util::string(data.get("type")).unwrap_or_default()
        } else {
            kind
        };
        Ok(PartRow {
            message_id: row.get(0)?,
            ordinal: row.get(1)?,
            kind,
            call_id: row
                .get::<_, Option<String>>(3)?
                .or_else(|| util::string(data.get("callID"))),
            created: row.get(4)?,
            data,
        })
    })?;
    rows.collect()
}

fn build_session(
    row: SessionRow,
    messages: impl IntoIterator<Item = Result<MessageRow>>,
    mut parts: Vec<PartRow>,
    path: &Path,
) -> Result<ParsedSession> {
    let mut session = util::new_session(HarnessKind::OpenCode, &row.id, path);
    session.summary.title = row
        .title
        .filter(|title| !title.is_empty())
        .unwrap_or_else(|| row.id.clone());
    session.summary.cwd = row.directory;
    session.summary.started_at_ms = row.created;
    session.summary.ended_at_ms = row.updated;
    session.summary.parent_session_id = row
        .parent_id
        .as_ref()
        .or(row.fork_session_id.as_ref())
        .map(|id| format!("opencode:{id}"));
    parts.sort_by_key(|part| (part.ordinal, part.created));
    let mut by_message = HashMap::<String, Vec<PartRow>>::new();
    for part in parts {
        by_message
            .entry(part.message_id.clone())
            .or_default()
            .push(part);
    }

    for message in messages {
        let message = message?;
        let role = if message.kind.is_empty() {
            util::string(message.data.get("role")).unwrap_or_default()
        } else {
            message.kind.clone()
        };
        let timestamp = nonzero(message.created)
            .or_else(|| util::timestamp(util::nested(&message.data, &["time", "created"])));
        if role == "assistant" {
            update_assistant_metadata(&message.data, &mut session);
        }
        match role.as_str() {
            "user" => {
                let content = util::content_text(
                    message
                        .data
                        .get("text")
                        .or_else(|| message.data.get("content")),
                );
                if !content.is_empty() {
                    util::push(
                        &mut session,
                        EventKind::UserPrompt { content },
                        timestamp,
                        None,
                        Some(message.data.clone()),
                    );
                }
            }
            "system" | "synthetic" => {
                util::push(
                    &mut session,
                    EventKind::SystemOrState {
                        label: role.clone(),
                        detail: util::content_text(
                            message
                                .data
                                .get("text")
                                .or_else(|| message.data.get("description")),
                        ),
                    },
                    timestamp,
                    None,
                    Some(message.data.clone()),
                );
            }
            "model-switched" | "agent-switched" | "idle" => {
                let mut detail = util::content_text(
                    message
                        .data
                        .get("outcome")
                        .or_else(|| message.data.get("description")),
                );
                if detail.is_empty() {
                    detail = util::json_text(
                        message
                            .data
                            .get("model")
                            .or_else(|| message.data.get("agent")),
                    );
                }
                util::push(
                    &mut session,
                    EventKind::SystemOrState {
                        label: role.clone(),
                        detail,
                    },
                    timestamp,
                    None,
                    Some(message.data.clone()),
                );
            }
            _ => {}
        }
        if message
            .data
            .get("error")
            .is_some_and(|error| !error.is_null() && error.as_bool() != Some(false))
        {
            session.summary.status = SessionStatus::Failed;
            util::push(
                &mut session,
                EventKind::SystemOrState {
                    label: format!("{role}/error"),
                    detail: util::json_text(message.data.get("error")),
                },
                timestamp,
                None,
                Some(message.data.clone()),
            );
        }
        let message_parts = by_message.remove(&message.id).unwrap_or_default();
        if message_parts.is_empty() && role == "assistant" {
            if let Some(content) = message.data.get("content").and_then(Value::as_array) {
                for (ordinal, block) in content.iter().enumerate() {
                    let part = PartRow {
                        message_id: message.id.clone(),
                        ordinal: ordinal as i64,
                        kind: util::string(block.get("type")).unwrap_or_default(),
                        call_id: util::string(block.get("callID").or_else(|| block.get("id"))),
                        created: message.created,
                        data: block.clone(),
                    };
                    push_part(&part, &role, false, &mut session);
                }
            }
        } else {
            let user_already_read = role == "user"
                && !util::content_text(
                    message
                        .data
                        .get("text")
                        .or_else(|| message.data.get("content")),
                )
                .is_empty();
            for part in message_parts {
                push_part(&part, &role, user_already_read, &mut session);
            }
        }
    }
    for orphan_parts in by_message.into_values() {
        for part in orphan_parts {
            push_part(&part, "", false, &mut session);
        }
    }
    util::finish(&mut session);
    Ok(session)
}

fn update_assistant_metadata(data: &Value, session: &mut ParsedSession) {
    session.summary.model = util::string(data.get("model"))
        .or_else(|| util::string(data.get("modelID")))
        .or_else(|| util::string(util::nested(data, &["model", "id"])))
        .or(session.summary.model.take());
    session.summary.provider = util::string(data.get("providerID"))
        .or_else(|| util::string(util::nested(data, &["model", "providerID"])))
        .or(session.summary.provider.take());
    if let Some(tokens) = data.get("tokens") {
        let usage = &mut session.summary.token_usage;
        usage.input_tokens += tokens.get("input").and_then(Value::as_u64).unwrap_or(0);
        usage.output_tokens += tokens.get("output").and_then(Value::as_u64).unwrap_or(0);
        usage.reasoning_tokens += tokens.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
        usage.cached_tokens += tokens.get("cacheRead").and_then(Value::as_u64).unwrap_or(0)
            + util::nested(tokens, &["cache", "read"])
                .and_then(Value::as_u64)
                .unwrap_or(0);
    }
    if let Some(cost) = data.get("cost").and_then(Value::as_f64) {
        session.summary.token_usage.cost_usd =
            Some(session.summary.token_usage.cost_usd.unwrap_or(0.0) + cost);
    }
}

fn push_part(part: &PartRow, role: &str, user_already_read: bool, session: &mut ParsedSession) {
    let timestamp = nonzero(part.created)
        .or_else(|| util::timestamp(util::nested(&part.data, &["time", "created"])));
    match part.kind.as_str() {
        "reasoning" => {
            let content =
                util::content_text(part.data.get("text").or_else(|| part.data.get("reasoning")));
            if !content.is_empty() {
                util::push(
                    session,
                    EventKind::Reasoning {
                        content,
                        summary: None,
                        phase: None,
                        token_count: None,
                    },
                    timestamp,
                    None,
                    Some(part.data.clone()),
                );
            }
        }
        "text" => {
            let content = util::content_text(part.data.get("text"));
            if content.is_empty() || (role == "user" && user_already_read) {
                return;
            }
            let kind = if role == "user" {
                EventKind::UserPrompt { content }
            } else {
                EventKind::AssistantOutput { content }
            };
            util::push(session, kind, timestamp, None, Some(part.data.clone()));
        }
        "tool" => {
            let state = part.data.get("state").cloned().unwrap_or(Value::Null);
            let call_id = part
                .call_id
                .clone()
                .or_else(|| util::string(part.data.get("callID").or_else(|| part.data.get("id"))))
                .unwrap_or_else(|| format!("opencode-call-{}", session.summary.step_count));
            let name = util::string(part.data.get("name").or_else(|| part.data.get("tool")))
                .unwrap_or_else(|| "tool".into());
            util::push(
                session,
                util::tool_call(call_id.clone(), name.clone(), state.get("input")),
                timestamp,
                None,
                Some(part.data.clone()),
            );
            let status = util::string(state.get("status")).unwrap_or_default();
            let error = state
                .get("error")
                .filter(|error| !error.is_null() && error.as_bool() != Some(false));
            let mut output =
                util::content_text(state.get("content").or_else(|| state.get("output")));
            if output.is_empty() {
                output = util::content_text(error);
            }
            if status == "completed" || status == "error" || !output.is_empty() || error.is_some() {
                let completed = util::timestamp(util::nested(&part.data, &["time", "completed"]))
                    .or_else(|| util::timestamp(util::nested(&state, &["time", "completed"])));
                util::push(
                    session,
                    util::tool_result(
                        call_id,
                        name,
                        output,
                        status == "error" || error.is_some(),
                        None,
                        None,
                    ),
                    completed.or(timestamp),
                    match (completed, timestamp) {
                        (Some(end), Some(start)) => Some(end.saturating_sub(start)),
                        _ => None,
                    },
                    Some(part.data.clone()),
                );
            }
        }
        "step-start" | "step-finish" => {
            util::push(
                session,
                EventKind::SystemOrState {
                    label: part.kind.clone(),
                    detail: util::content_text(part.data.get("reason")),
                },
                timestamp,
                None,
                Some(part.data.clone()),
            );
        }
        _ => {}
    }
}

fn nonzero(timestamp: i64) -> Option<i64> {
    (timestamp != 0).then_some(timestamp)
}

fn parse_export(root: &Value, path: &Path) -> Result<ParsedSession> {
    let info = root
        .get("info")
        .or_else(|| root.get("session"))
        .unwrap_or(root);
    let id = util::string(info.get("id")).context("OpenCode export has no session ID")?;
    let parent_id = util::string(info.get("parent_id").or_else(|| info.get("parentID")));
    let fork_session_id = util::string(
        info.get("fork_session_id")
            .or_else(|| info.get("forkSessionID")),
    );
    let has_native_parent = parent_id.is_some();
    let fork_boundary = info
        .get("fork_boundary")
        .or_else(|| info.get("forkBoundary"))
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .unwrap_or(0);
    let row = SessionRow {
        id,
        parent_id,
        fork_session_id,
        fork_boundary,
        directory: util::string(info.get("directory")),
        title: util::string(info.get("title")),
        created: util::timestamp(info.get("time_created").or_else(|| info.get("timeCreated")))
            .or_else(|| util::timestamp(util::nested(info, &["time", "created"])))
            .unwrap_or(0),
        updated: util::timestamp(info.get("time_updated").or_else(|| info.get("timeUpdated")))
            .or_else(|| util::timestamp(util::nested(info, &["time", "completed"]))),
    };
    let messages_value = root
        .get("messages")
        .and_then(Value::as_array)
        .context("OpenCode export messages must be an array")?;
    let mut messages = Vec::new();
    let mut parts = Vec::new();
    for (index, item) in messages_value.iter().enumerate() {
        let message_info = item
            .get("info")
            .or_else(|| item.get("message"))
            .unwrap_or(item);
        let data = export_data(message_info);
        let message_id = util::string(message_info.get("id"))
            .unwrap_or_else(|| format!("export-message-{index}"));
        let kind = util::string(
            message_info
                .get("type")
                .or_else(|| message_info.get("role")),
        )
        .or_else(|| util::string(data.get("role")))
        .unwrap_or_default();
        let created = util::timestamp(message_info.get("time_created"))
            .or_else(|| util::timestamp(util::nested(message_info, &["time", "created"])))
            .unwrap_or(0);
        messages.push(MessageRow {
            id: message_id.clone(),
            kind,
            created,
            data,
        });
        if let Some(message_parts) = item.get("parts").and_then(Value::as_array) {
            for (ordinal, part_info) in message_parts.iter().enumerate() {
                let data = export_data(part_info);
                parts.push(PartRow {
                    message_id: message_id.clone(),
                    ordinal: ordinal as i64,
                    kind: util::string(part_info.get("type"))
                        .or_else(|| util::string(data.get("type")))
                        .unwrap_or_default(),
                    call_id: util::string(
                        part_info.get("call_id").or_else(|| part_info.get("callID")),
                    ),
                    created: util::timestamp(part_info.get("time_created"))
                        .or_else(|| util::timestamp(util::nested(part_info, &["time", "created"])))
                        .unwrap_or(0),
                    data,
                });
            }
        }
    }
    let mut session = build_session(row, messages.into_iter().map(Ok), parts, path)?;
    let parent = session.summary.parent_session_id.clone();
    if let Some(parent) = parent {
        let relation = if has_native_parent {
            Relation::NativeSubagent
        } else {
            Relation::Fork
        };
        session.edges.push(LineageEdge {
            parent_session_id: parent,
            parent_event_index: fork_boundary,
            child_session_id: session.summary.id.clone(),
            relation,
            confidence: 1.0,
            evidence_reason: "OpenCode export parent/fork session identifier".into(),
        });
    }
    Ok(session)
}

fn export_data(info: &Value) -> Value {
    match info.get("data") {
        Some(Value::String(data)) => {
            util::parse_json(data.as_bytes()).unwrap_or_else(|_| Value::String(data.clone()))
        }
        Some(data) => data.clone(),
        None => info.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../fixtures/opencode")
            .join(name)
    }

    fn database() -> (tempfile::TempDir, PathBuf) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("opencode.db");
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(&fs::read_to_string(fixture("opencode.sql")).unwrap())
            .unwrap();
        drop(connection);
        (directory, path)
    }

    fn fixture_sessions(path: &Path) -> Vec<ParsedSession> {
        let mut sessions = Vec::new();
        let read = OpenCodeAdapter.database_reader(path).unwrap();
        read(path, &HashMap::new(), &mut |session, _| {
            sessions.push(session);
            Ok(())
        })
        .unwrap();
        sessions
    }

    #[test]
    fn reads_v2_and_legacy_sqlite_with_lineage() {
        let (_directory, path) = database();
        let sessions = fixture_sessions(&path);
        assert_eq!(sessions.len(), 3);
        let v2 = sessions
            .iter()
            .find(|session| session.summary.native_id == "v2-session")
            .unwrap();
        assert_eq!(v2.summary.cwd.as_deref(), Some("/work/v2"));
        assert_eq!(v2.summary.reasoning_step_count, 1);
        assert!(v2.events.iter().all(|e| e.turn_index == 1));
        assert_eq!(v2.summary.subagent_count, 1);
        assert_eq!(v2.summary.tool_call_count, 1);
        assert_eq!(v2.summary.token_usage.input_tokens, 10);
        assert!(v2.events.iter().any(|event| matches!(&event.kind, EventKind::ToolResult { call_id, output_preview, .. } if call_id == "v2-call" && output_preview == "v2 output")));
        let child = sessions
            .iter()
            .find(|session| session.summary.native_id == "v2-child")
            .unwrap();
        assert_eq!(
            child.summary.parent_session_id.as_deref(),
            Some("opencode:v2-session")
        );
        assert_eq!(child.edges[0].relation, Relation::NativeSubagent);
        let legacy = sessions
            .iter()
            .find(|session| session.summary.native_id == "legacy-session")
            .unwrap();
        assert!(legacy.events.iter().any(|event| matches!(&event.kind, EventKind::ToolCall { call_id, command, .. } if call_id == "legacy-call" && command.as_deref() == Some("printf legacy"))));
        let serialized = serde_json::to_string(
            &sessions
                .iter()
                .map(|session| (&session.summary, &session.events, &session.payloads))
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(!serialized.contains("credential-fixture-id"));
        assert!(!serialized.contains("sk-fixture123456"));
    }

    #[test]
    fn overlapping_legacy_rows_do_not_mix_into_v2_history() {
        let (_directory, path) = database();
        let connection = Connection::open(&path).unwrap();
        connection
            .execute_batch(
                r#"
                INSERT INTO session VALUES ('v2-session', NULL, '/legacy/overlap', 'Legacy overlap', 1, 2);
                INSERT INTO message VALUES ('legacy-overlap-message', 'v2-session', 1, 1, '{"role":"assistant","content":[]}');
                INSERT INTO part VALUES ('legacy-overlap-part', 'legacy-overlap-message', 'v2-session', 1, 1, '{"type":"text","text":"must not enter v2 history"}');
                "#,
            )
            .unwrap();
        drop(connection);

        let sessions = fixture_sessions(&path);
        assert_eq!(sessions.len(), 3);
        let session = sessions
            .iter()
            .find(|session| session.summary.native_id == "v2-session")
            .unwrap();
        assert_eq!(session.summary.title, "V2 fixture");
        assert_eq!(session.summary.cwd.as_deref(), Some("/work/v2"));
        let serialized =
            serde_json::to_string(&(&session.summary, &session.events, &session.payloads)).unwrap();
        assert!(!serialized.contains("must not enter v2 history"));
        assert!(!serialized.contains("legacy-overlap"));
    }

    #[test]
    fn reads_session_export_and_fork_lineage() {
        let batch = OpenCodeAdapter
            .parse(&fixture("session-export.json"), 0, &[])
            .unwrap();
        let session = &batch.sessions[0];
        assert_eq!(session.summary.id, "opencode:export-child");
        assert_eq!(
            session.summary.parent_session_id.as_deref(),
            Some("opencode:export-parent")
        );
        assert_eq!(session.edges[0].relation, Relation::Fork);
        assert!(session
            .events
            .iter()
            .any(|event| matches!(&event.kind, EventKind::ToolResult { is_error: true, .. })));
        let serialized =
            serde_json::to_string(&(&session.summary, &session.events, &session.payloads)).unwrap();
        assert!(!serialized.contains("credential-fixture-id"));
    }

    #[test]
    fn refuses_service_json() {
        assert!(OpenCodeAdapter
            .parse(Path::new("service.json"), 0, &[])
            .is_err());
    }
}
