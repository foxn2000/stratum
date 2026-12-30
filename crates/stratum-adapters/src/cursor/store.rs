//! Cursor stores an ordered list of message references in a binary root.
//! Only follow the active root and its archived segments. Scanning every blob
//! would include abandoned branches, credentials, attachments and system context.
use super::*;
use anyhow::{anyhow, bail};
use rusqlite::{Connection, OpenFlags};
use std::fmt::Write;

/// Sessions that another editor runs through the Agent Client Protocol.
const ACP: &str = "acp-sessions";

fn is_store(path: &Path, depth: usize) -> bool {
    path.components().count() == depth
        && path.ends_with("store.db")
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .is_some_and(valid_uuid)
}

/// Cursor writes no transcripts for these, so they never take part in pairing.
pub(super) fn acp(root: &Path) -> Result<Vec<PathBuf>> {
    discover_logs(&root.join(ACP), |p| is_store(p, 2))
}

/// The ACP session that started this subagent. Cursor keeps the subagent with the
/// project's transcripts, in a folder that has no transcript of the parent.
pub(super) fn acp_parent(root: &Path, child: &Path) -> Option<String> {
    let dir = child.parent()?.parent()?;
    let id = dir.file_name()?.to_str()?;
    let chat = dir.join(id).with_extension("jsonl");
    let db = root.join(ACP).join(id).join("store.db");
    (!chat.exists() && db.is_file()).then(|| format!("cursor:{}", scoped_id(ACP, id)))
}

fn sidecar(db: &Path) -> Option<Value> {
    let path = db.with_file_name("meta.json");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return None;
    }
    let bytes = fs::read(path).ok()?;
    if !fits_json_budget(&bytes) {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

/// Cursor names a project folder after its path. Each run of other characters
/// becomes one dash, and none is left at the ends.
fn project(meta: &Value) -> Option<String> {
    let cwd = meta["cwd"].as_str()?.trim();
    if cwd.is_empty() {
        return None;
    }
    let words: Vec<_> = cwd
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    Some(words.join("-"))
}

pub(super) fn pair(root: &Path, files: &mut Vec<PathBuf>) -> Result<HashMap<PathBuf, PathBuf>> {
    let mut logs: HashMap<_, Vec<_>> = HashMap::new();
    for path in files.iter() {
        logs.entry(path.file_stem().unwrap())
            .or_default()
            .push(path);
    }
    let mut paired = HashMap::new();
    let mut standalone = Vec::new();
    let mut databases = discover_logs(&root.join("chats"), |p| is_store(p, 3))?
        .into_iter()
        .map(|db| {
            let key = sidecar(&db).as_ref().and_then(project);
            (db, key)
        })
        .collect::<Vec<_>>();
    // Claim exact project matches before considering a missing sidecar.
    databases.sort_by_key(|(_, key)| key.is_none());
    let mut unknown = HashMap::new();
    for (db, key) in &databases {
        if key.is_none() {
            *unknown
                .entry(db.parent().unwrap().file_name().unwrap().to_owned())
                .or_insert(0) += 1;
        }
    }
    for (db, key) in databases {
        let id = db.parent().unwrap().file_name().unwrap();
        let candidates = logs.get(id).map(Vec::as_slice).unwrap_or_default();
        // The name can be empty, so include the folder below it. Otherwise it
        // would match every project.
        let prefix = key.map(|k| root.join("projects").join(k).join("agent-transcripts"));
        let mut available = candidates.iter().copied().filter(|p| {
            !paired.contains_key(*p)
                && match &prefix {
                    Some(dir) => p.starts_with(dir),
                    None => unknown.get(id) == Some(&1),
                }
        });
        if let (Some(path), None) = (available.next(), available.next()) {
            paired.insert(path.clone(), db);
        } else {
            standalone.push(db);
        }
    }
    files.extend(standalone);
    Ok(paired)
}

fn varint(bytes: &mut &[u8]) -> Result<u64> {
    let mut result = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = bytes.split_first().ok_or_else(|| anyhow!("short varint"))?;
        *bytes = rest;
        ensure!(shift != 63 || byte <= 1, "invalid varint");
        result |= u64::from(byte & 127) << shift;
        if byte < 128 {
            return Ok(result);
        }
    }
    bail!("invalid varint")
}

// Protobuf wire fields observed in store.db. Field 1 lists messages in
// conversation order. Root field 13 lists earlier segments, oldest first.
fn references(mut bytes: &[u8], field: u64) -> Result<Vec<String>> {
    let mut ids = Vec::new();
    while !bytes.is_empty() {
        let key = varint(&mut bytes)?;
        ensure!(key >> 3 != 0, "invalid wire key");
        let len = match key & 7 {
            0 => {
                varint(&mut bytes)?;
                continue;
            }
            1 => 8,
            2 => usize::try_from(varint(&mut bytes)?)?,
            5 => 4,
            _ => bail!("unsupported wire type"),
        };
        let (value, rest) = bytes
            .split_at_checked(len)
            .ok_or_else(|| anyhow!("short field"))?;
        bytes = rest;
        if key >> 3 == field {
            ensure!(
                value.len() == 32 && ids.len() < MAX_RECORDS,
                "invalid reference"
            );
            let mut id = String::with_capacity(64);
            for b in value {
                write!(&mut id, "{b:02x}")?;
            }
            ids.push(id);
        }
    }
    Ok(ids)
}

fn metadata(db: &Connection) -> Result<Value> {
    let hex: String = db.query_row(
        "SELECT value FROM meta WHERE key='0' AND length(value)<=1048576",
        [],
        |r| r.get(0),
    )?;
    ensure!(
        hex.is_ascii() && hex.len().is_multiple_of(2),
        "invalid metadata"
    );
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()?;
    ensure!(fits_json_budget(&bytes), "metadata too large");
    Ok(serde_json::from_slice(&bytes)?)
}

pub(super) fn read(path: &Path, fallback: Option<&ParsedSession>) -> Result<ParseBatch> {
    read_inner(path, fallback).map_err(|err| {
        // Keep filesystem details private, but do not cache a transient failure
        // as a successful transcript-only snapshot.
        if let Some(io) = err.downcast_ref::<std::io::Error>() {
            return std::io::Error::from(io.kind()).into();
        }
        if let Some(sql) = err.downcast_ref::<rusqlite::Error>() {
            use rusqlite::ErrorCode::*;
            if matches!(
                sql.sqlite_error_code(),
                Some(DatabaseBusy | DatabaseLocked | SystemIoFailure | CannotOpen | DiskFull)
            ) {
                return std::io::Error::other("Cursor snapshot temporarily unavailable").into();
            }
        }
        anyhow!("Cursor database snapshot unavailable")
    })
}

fn read_inner(path: &Path, fallback: Option<&ParsedSession>) -> Result<ParseBatch> {
    // A read-only SQLite connection can still create -wal and -shm files.
    // Copy one bounded snapshot. Sync revalidates source stamps before commit.
    ensure!(!redact::is_sensitive(path), "unsafe database");
    let builder = tempfile::Builder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::PermissionsExt;
        let mut builder = builder;
        builder.permissions(fs::Permissions::from_mode(0o700));
        builder
    };
    let tmp = builder.tempdir()?;
    let copy = tmp.path().join("store.db");
    let mut budget = 512 * 1024 * 1024u64;
    for ext in ["db", "db-wal"] {
        let input = path.with_extension(ext);
        let meta = match input.symlink_metadata() {
            Err(e) if ext == "db-wal" && e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result?,
        };
        ensure!(
            meta.is_file() && meta.len() <= budget,
            "unsafe SQLite snapshot"
        );
        let mut reader = File::open(input)?.take(budget + 1);
        let size = std::io::copy(&mut reader, &mut File::create(copy.with_extension(ext))?)?;
        if size != meta.len() {
            return Err(std::io::Error::other("SQLite snapshot changed").into());
        }
        budget -= size;
    }
    let db = Connection::open_with_flags(
        copy,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    db.execute_batch(
        "PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA mmap_size=0; BEGIN DEFERRED;",
    )?;
    let meta = metadata(&db)?;
    let uuid = path
        .parent()
        .and_then(Path::file_name)
        .and_then(|v| v.to_str())
        .ok_or_else(|| anyhow!("no ID"))?;
    ensure!(
        valid_uuid(uuid) && meta["agentId"] == uuid,
        "unrelated database"
    );
    let side = sidecar(path).unwrap_or_default();
    let id = if let Some(log) = fallback {
        log.summary.native_id.clone()
    } else {
        let workspace = path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::file_name)
            .and_then(|v| v.to_str())
            .unwrap_or_default();
        // meta.json can arrive after the database. An ACP session does not need
        // it for its ID, and stays apart from a chat that it was copied from.
        let scope = project(&side).filter(|_| workspace != ACP);
        scoped_id(&scope.unwrap_or_else(|| workspace.into()), uuid)
    };
    let mut session = util::new_session(HarnessKind::Cursor, id, path);
    let s = &mut session.summary;
    s.cwd = util::string(side.get("cwd"));
    s.model = util::string(meta.get("lastUsedModel"));
    s.title = util::string(meta.get("name"))
        .or_else(|| util::string(side.get("title")))
        .unwrap_or_else(|| s.native_id.clone());
    if let Some(log) = fallback {
        s.parent_session_id
            .clone_from(&log.summary.parent_session_id);
        s.status = log.summary.status;
    }
    let root = meta["latestRootBlobId"]
        .as_str()
        .ok_or_else(|| anyhow!("missing root"))?;
    // Cursor creates the database before the first message.
    if root.is_empty() && fallback.is_none() {
        return Ok(ParseBatch {
            sessions: Vec::new(),
            next_offset: 0,
        });
    }
    let mut query = db.prepare("SELECT data FROM blobs WHERE id=? AND length(data)<=?")?;
    let mut remaining = MAX_DECODED_BYTES;
    let mut count = 0;
    let mut fetch = |id: &str| -> Result<Vec<u8>> {
        count += 1;
        ensure!(count <= MAX_RECORDS, "too many blobs");
        let data: Vec<u8> = query.query_row((id, remaining.min(MAX_RECORD_BYTES)), |r| r.get(0))?;
        ensure!(
            data.len() <= remaining.min(MAX_RECORD_BYTES),
            "blob too large"
        );
        remaining -= data.len();
        Ok(data)
    };
    let root = fetch(root)?;
    let mut events = Vec::new();
    let mut model = None;
    for segment in references(&root, 13)?.into_iter().map(Some).chain([None]) {
        let bytes = segment.as_deref().map(&mut fetch).transpose()?;
        for id in references(bytes.as_deref().unwrap_or(&root), 1)? {
            let bytes = fetch(&id)?;
            ensure!(fits_json_budget(&bytes), "message too large");
            let row = serde_json::from_slice(&bytes)?;
            message(&row, &mut events)?;
            model = model_name(&row).or(model);
        }
    }
    ensure!(!events.is_empty(), "no messages");
    merge(&mut session, events, fallback)?;
    let summary = &mut session.summary;
    summary.model = summary.model.take().or(model);
    if let Some(start) = meta["createdAt"]
        .as_i64()
        .filter(|&t| t > 0 && hf_dataset::valid_date(t))
    {
        summary.started_at_ms = start;
    } else if summary.started_at_ms == 0 {
        summary.started_at_ms = fallback.map_or(0, |l| l.summary.started_at_ms);
    }
    summary.ended_at_ms = None;
    summary.duration_ms = None;
    Ok(ParseBatch {
        sessions: vec![session],
        next_offset: 0,
    })
}

type Entry = (EventKind, Option<i64>);

// ACP sessions lack lastUsedModel. Reasoning blocks still name their model.
fn model_name(row: &Value) -> Option<String> {
    let blocks = row["content"].as_array()?;
    blocks
        .iter()
        .rev()
        .find_map(|b| util::string(b["providerOptions"]["cursor"].get("modelName")))
}

fn message(row: &Value, events: &mut Vec<Entry>) -> Result<()> {
    let Some(role @ ("user" | "assistant" | "tool")) = row["role"].as_str() else {
        return Ok(());
    };
    let content = &row["content"];
    let single;
    let blocks = if let Some(text) = content.as_str() {
        // Cursor also stores environment, context summaries and instructions
        // as user-role strings. Never expose those as user prompts.
        if role == "user"
            && text.trim_start().starts_with('<')
            && !text.trim_end().ends_with("</user_query>")
        {
            return Ok(());
        }
        single = serde_json::json!({"type":"text","text":text});
        std::slice::from_ref(&single)
    } else {
        content
            .as_array()
            .ok_or_else(|| anyhow!("unknown content"))?
            .as_slice()
    };
    let has_query = blocks.iter().any(|b| {
        b["text"]
            .as_str()
            .is_some_and(|s| s.contains("<user_query>"))
    });
    for b in blocks {
        let text = b["text"].as_str().unwrap_or_default();
        let mut time = None;
        let kind = match (role, b["type"].as_str()) {
            ("user", Some("text")) if !text.is_empty() => {
                if !text.contains("<user_query>")
                    && (has_query || text.trim_start().starts_with('<'))
                {
                    continue;
                }
                let Some((query, ts)) = prompt(text) else {
                    continue;
                };
                time = ts;
                EventKind::UserPrompt {
                    content: redact::text(query),
                }
            }
            ("assistant", Some("text")) if !text.is_empty() => EventKind::AssistantOutput {
                content: redact::text(text),
            },
            ("assistant", Some("reasoning")) if !text.is_empty() => EventKind::Reasoning {
                content: text.into(),
                summary: None,
                phase: None,
                token_count: None,
            },
            ("assistant", Some("tool-call")) => {
                let id = string(&b["toolCallId"]).ok_or_else(|| anyhow!("no call ID"))?;
                cursor_call(
                    id,
                    string(&b["toolName"]).unwrap_or_else(|| "tool".into()),
                    b.get("args"),
                )
            }
            ("tool", Some("tool-result")) => {
                let id = string(&b["toolCallId"]).ok_or_else(|| anyhow!("no result ID"))?;
                util::tool_result(
                    id,
                    b["toolName"].as_str().unwrap_or("tool").into(),
                    util::json_text(b.get("result")),
                    b["isError"] == true,
                    None,
                    None,
                )
            }
            _ => continue,
        };
        ensure!(events.len() < MAX_EVENTS, "too many events");
        events.push((kind, time));
    }
    Ok(())
}

fn same_message(a: &EventKind, b: &EventKind) -> bool {
    match (a, b) {
        (EventKind::UserPrompt { content: x }, EventKind::UserPrompt { content: y })
        | (EventKind::AssistantOutput { content: x }, EventKind::AssistantOutput { content: y }) => {
            x.trim() == y.trim()
        }
        (
            EventKind::ToolCall {
                tool_name: x,
                arguments_preview: a,
                ..
            },
            EventKind::ToolCall {
                tool_name: y,
                arguments_preview: b,
                ..
            },
        ) => x == y && a == b,
        _ => false,
    }
}

// Fill gaps only if the transcript contains the entire visible SQLite sequence
// in order. A repeated reply is not enough to rejoin a forked conversation.
fn merge(
    session: &mut ParsedSession,
    entries: Vec<Entry>,
    log: Option<&ParsedSession>,
) -> Result<()> {
    let mut rest = log.map_or(&[][..], |l| l.events.as_slice());
    let visible = |kind: &EventKind| {
        !matches!(
            kind,
            EventKind::ToolResult { .. } | EventKind::Reasoning { .. }
        )
    };
    let mut candidates = rest.iter().enumerate();
    let positions: Option<Vec<_>> = entries
        .iter()
        .filter(|(kind, _)| visible(kind))
        .map(|(kind, _)| {
            candidates
                .find(|(_, e)| same_message(kind, &e.kind))
                .map(|(i, _)| i)
        })
        .collect();
    let mut matches = positions.unwrap_or_default().into_iter();
    if matches.len() == 0 {
        rest = &[];
    }
    ensure!(
        entries.len() + rest.len() - matches.len() <= MAX_EVENTS,
        "too many events"
    );
    let mut start = 0;
    for (kind, time) in entries {
        if visible(&kind) {
            if let Some(index) = matches.next() {
                for e in &rest[start..index] {
                    push(session, e.timestamp_ms, e.kind.clone());
                }
                start = index + 1;
            }
        }
        push(session, time, kind);
    }
    for e in &rest[start..] {
        push(session, e.timestamp_ms, e.kind.clone());
    }
    Ok(())
}
