//! Cursor stores an ordered list of message references in a binary root.
//! Only follow the active root and its archived segments. Scanning every blob
//! would include abandoned branches, credentials, attachments and system context.
use super::*;
use anyhow::{anyhow, bail};
use rusqlite::{Connection, OpenFlags};
use std::fmt::Write;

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

fn project(meta: &Value) -> Option<String> {
    let cwd = meta["cwd"].as_str()?;
    Some(
        cwd.trim_matches(['/', '\\'])
            .replace(|c: char| !c.is_ascii_alphanumeric(), "-"),
    )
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
    for db in discover_logs(&root.join("chats"), |p| {
        p.components().count() == 3
            && p.ends_with("store.db")
            && p.parent()
                .and_then(Path::file_name)
                .and_then(|v| v.to_str())
                .is_some_and(valid_uuid)
    })? {
        let id = db.parent().unwrap().file_name().unwrap();
        let candidates = logs.get(id).map(Vec::as_slice).unwrap_or_default();
        let selected = match candidates {
            [only] => Some(*only),
            _ => sidecar(&db).as_ref().and_then(project).and_then(|key| {
                let prefix = root.join("projects").join(key);
                candidates.iter().copied().find(|p| p.starts_with(&prefix))
            }),
        };
        if let Some(path) = selected {
            paired.entry(path.clone()).or_insert(db);
        } else if candidates.is_empty() {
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
    read_inner(path, fallback).map_err(|_| anyhow!("Cursor database snapshot unavailable"))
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
        ensure!(size == meta.len(), "SQLite snapshot changed");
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
        scoped_id(&project(&side).unwrap_or_else(|| workspace.into()), uuid)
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
    let root = fetch(
        meta["latestRootBlobId"]
            .as_str()
            .ok_or_else(|| anyhow!("missing root"))?,
    )?;
    let mut events = Vec::new();
    for segment in references(&root, 13)?.into_iter().map(Some).chain([None]) {
        let bytes = segment.as_deref().map(&mut fetch).transpose()?;
        for id in references(bytes.as_deref().unwrap_or(&root), 1)? {
            let bytes = fetch(&id)?;
            ensure!(fits_json_budget(&bytes), "message too large");
            message(&serde_json::from_slice(&bytes)?, &mut events)?;
        }
    }
    ensure!(!events.is_empty(), "no messages");
    merge(&mut session, events, fallback)?;
    let summary = &mut session.summary;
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
                let (query, ts) = prompt(text);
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

// Only bridge gaps between matching records. On a fork or rewrite we keep the
// active SQLite branch instead of appending a second version of the conversation.
fn merge(
    session: &mut ParsedSession,
    entries: Vec<Entry>,
    log: Option<&ParsedSession>,
) -> Result<()> {
    let mut rest = log.map_or(&[][..], |l| l.events.as_slice());
    let mut aligned = false;
    let mut first = true;
    let mut add = |kind, time| -> Result<()> {
        ensure!(session.events.len() < MAX_EVENTS, "too many events");
        push(session, time, kind);
        Ok(())
    };
    for (kind, time) in entries {
        if !matches!(
            kind,
            EventKind::ToolResult { .. } | EventKind::Reasoning { .. }
        ) {
            // Limit work per event even for unrelated or adversarial histories.
            const LOOKAHEAD: usize = 16;
            let next = rest
                .iter()
                .take(LOOKAHEAD)
                .position(|e| match (&kind, &e.kind) {
                    (
                        EventKind::UserPrompt { content: a },
                        EventKind::UserPrompt { content: b },
                    )
                    | (
                        EventKind::AssistantOutput { content: a },
                        EventKind::AssistantOutput { content: b },
                    ) => a.trim() == b.trim(),
                    (
                        EventKind::ToolCall {
                            tool_name: a,
                            arguments_preview: x,
                            ..
                        },
                        EventKind::ToolCall {
                            tool_name: b,
                            arguments_preview: y,
                            ..
                        },
                    ) => a == b && x == y,
                    _ => false,
                });
            if let Some(n) = next {
                if aligned
                    || (first
                        && rest[..n]
                            .iter()
                            .all(|e| matches!(e.kind, EventKind::UserPrompt { .. })))
                {
                    for e in &rest[..n] {
                        add(e.kind.clone(), e.timestamp_ms)?;
                    }
                }
                rest = &rest[n + 1..];
                aligned = true;
            } else {
                aligned = false;
            }
            first = false;
        }
        add(kind, time)?;
    }
    if aligned {
        for e in rest {
            add(e.kind.clone(), e.timestamp_ms)?;
        }
    }
    Ok(())
}
