use super::*;
use crate::hf_dataset::{
    fits_json_budget, MAX_DECODED_BYTES, MAX_EVENTS, MAX_RECORDS, MAX_RECORD_BYTES,
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io::Read,
    sync::{LazyLock, RwLock},
};
use time::{format_description, OffsetDateTime};

mod store;

pub struct Cursor {
    root: PathBuf,
    // Use the existing transcript as the stable index key, even as the
    // corresponding SQLite store appears or disappears.
    stores: RwLock<HashMap<PathBuf, PathBuf>>,
}

impl Cursor {
    pub fn new(root: PathBuf) -> Self {
        Self {
            root,
            stores: RwLock::default(),
        }
    }
}

fn valid_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

fn scoped_id(project: &str, parent: &str) -> String {
    let digest = Sha256::digest(project.as_bytes());
    let namespace = u64::from_be_bytes(digest[..8].try_into().unwrap());
    format!("{namespace:016x}:{parent}")
}

fn cursor_call(id: String, name: String, input: Option<&Value>) -> EventKind {
    let mut call = util::tool_call(id, name, input);
    if let EventKind::ToolCall {
        tool_name,
        category,
        ..
    } = &mut call
    {
        if matches!(tool_name.as_str(), "StrReplace" | "Delete") {
            *category = ToolCategory::FileEdit;
        }
    }
    call
}

// The same UUID can occur in several projects and as both a root and a child.
// Keep the encoded project directory private and never guess a cwd from it.
fn identity(relative: &Path) -> Option<(String, Option<String>)> {
    let mut parts = relative.iter();
    let project = parts.next()?.to_str()?;
    if parts.next()? != "agent-transcripts" || relative.extension()? != "jsonl" {
        return None;
    }
    let parent = parts.next()?.to_str()?;
    let id = relative.file_stem()?.to_str()?;
    if !valid_uuid(parent) || !valid_uuid(id) {
        return None;
    }
    let root = scoped_id(project, parent);
    match (parts.next()?.to_str()?, parts.next(), parts.next()) {
        (_, None, None) if parent == id => Some((root, None)),
        ("subagents", Some(_), None) => {
            Some((format!("{root}:{id}"), Some(format!("cursor:{root}"))))
        }
        _ => None,
    }
}

impl HarnessAdapter for Cursor {
    fn harness(&self) -> HarnessKind {
        HarnessKind::Cursor
    }

    fn discover(&self) -> Result<Vec<PathBuf>> {
        if self.root.is_symlink() {
            return Ok(vec![]);
        }
        let mut files =
            discover_logs(&self.root.join("projects"), |path| identity(path).is_some())?;
        let stores = store::pair(&self.root, &mut files)?;
        files.extend(store::acp(&self.root)?);
        *self.stores.write().unwrap() = stores;
        Ok(files)
    }

    fn snapshot_inputs(&self, path: &Path) -> Vec<PathBuf> {
        let mut inputs = Vec::new();
        let stores = self.stores.read().unwrap();
        let db = stores.get(path).map_or(path, PathBuf::as_path);
        if db != path {
            inputs.push(db.to_owned());
        }
        if db.ends_with("store.db") {
            let meta = db.with_file_name("meta.json");
            if meta.symlink_metadata().is_ok_and(|m| m.is_file()) {
                inputs.push(meta);
            }
        }
        inputs
    }

    fn parse(&self, path: &Path, _: u64, _: &[SessionSummary]) -> Result<ParseBatch> {
        if path.ends_with("store.db") {
            return store::read(path, None);
        }
        let db = self.stores.read().unwrap().get(path).cloned();
        let log = self.transcript(path);
        if let Some(db) = db {
            match store::read(&db, log.as_ref().ok().and_then(|b| b.sessions.first())) {
                Ok(batch) => return Ok(batch),
                Err(err) if err.is::<std::io::Error>() => return Err(err),
                Err(_) => {}
            }
        }
        log
    }
}

impl Cursor {
    // Some transcripts end in a complete JSON object without a newline.
    // Rebuild the snapshot on change, including when a partial tail completes.
    fn transcript(&self, path: &Path) -> Result<ParseBatch> {
        let relative = path.strip_prefix(self.root.join("projects"))?;
        let (id, parent) =
            identity(relative).ok_or_else(|| anyhow::anyhow!("invalid Cursor path"))?;
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_file() && !redact::is_sensitive(path),
            "unsafe session file"
        );
        let mut summary = SessionSummary::new(self.harness(), id, path.to_string_lossy());
        summary.parent_session_id =
            parent.map(|chat| store::acp_parent(&self.root, path).unwrap_or(chat));
        let mut session = ParsedSession::new(summary);
        let mut reader = BufReader::new(File::open(path)?);
        let mut line = Vec::new();
        let mut offset = 0;
        for record in 0.. {
            line.clear();
            let remaining = MAX_RECORD_BYTES.min(MAX_DECODED_BYTES - offset);
            reader
                .by_ref()
                .take(remaining as u64 + 1)
                .read_until(b'\n', &mut line)?;
            if line.is_empty() {
                break;
            }
            ensure!(
                line.len() <= remaining && record < MAX_RECORDS && fits_json_budget(&line),
                "Cursor record limit exceeded"
            );
            if let Ok(row) = serde_json::from_slice(&line) {
                ingest(&mut session, &row)?;
            } else if !line.ends_with(b"\n") {
                break;
            }
            offset += line.len();
        }
        if session.summary.started_at_ms == 0 {
            session.summary.started_at_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |t| t.as_millis() as i64);
        }
        // Only prompts carry a clock. The last prompt is not the session end.
        session.summary.ended_at_ms = None;
        session.summary.duration_ms = None;
        Ok(ParseBatch {
            sessions: (!session.events.is_empty())
                .then_some(session)
                .into_iter()
                .collect(),
            next_offset: offset as u64,
        })
    }
}

fn prompt(mut text: &str) -> Option<(&str, Option<i64>)> {
    // A reminder can quote an earlier user_query. Only unwrap the outer prompt.
    while let Some(body) = text.trim_start().strip_prefix("<system_reminder>") {
        text = body.split_once("</system_reminder>")?.1.trim_start();
        if text.is_empty() {
            return None;
        }
    }
    static FORMAT: LazyLock<Vec<format_description::BorrowedFormatItem<'static>>> = LazyLock::new(
        || {
            format_description::parse_borrowed::<2>("[month repr:short] [day padding:none], [year], [hour repr:12 padding:none]:[minute] [period] (UTC[offset_hour sign:mandatory padding:none])").unwrap()
        },
    );
    let Some((context, body)) = text.split_once("<user_query>") else {
        return Some((text, None));
    };
    let Some(query) = body.trim_end().strip_suffix("</user_query>") else {
        return Some((text, None));
    };
    let timestamp = context
        .split_once("<timestamp>")
        .and_then(|(_, rest)| rest.split_once("</timestamp>"))
        .and_then(|(value, _)| value.split_once(", "))
        .and_then(|(_, date)| OffsetDateTime::parse(date, &*FORMAT).ok())
        .map(|date| date.unix_timestamp() * 1000);
    Some((query.trim(), timestamp))
}

fn ingest(session: &mut ParsedSession, row: &Value) -> Result<()> {
    if row["type"] == "turn_ended" {
        session.summary.status = match row["status"].as_str() {
            Some("success") => SessionStatus::Completed,
            Some("error") => SessionStatus::Failed,
            Some("aborted") => SessionStatus::Interrupted,
            _ => SessionStatus::Unknown,
        };
        return Ok(());
    }
    let Some(blocks) = row["message"]["content"].as_array() else {
        return Ok(());
    };
    for block in blocks {
        let (kind, ts) = match (row["role"].as_str(), block["type"].as_str()) {
            (Some("user"), Some("text")) => {
                let Some(text) = block["text"].as_str() else {
                    continue;
                };
                let Some((content, ts)) = prompt(text) else {
                    continue;
                };
                (
                    EventKind::UserPrompt {
                        content: content.into(),
                    },
                    ts,
                )
            }
            (Some("assistant"), Some("text")) => {
                let Some(content) = string(&block["text"]) else {
                    continue;
                };
                (EventKind::AssistantOutput { content }, None)
            }
            (Some("assistant"), Some("tool_use")) => {
                let Some(name) = string(&block["name"]) else {
                    continue;
                };
                let call = cursor_call(
                    format!("cursor-{}", session.events.len()),
                    name,
                    block.get("input"),
                );
                (call, None)
            }
            _ => continue,
        };
        ensure!(
            session.events.len() < MAX_EVENTS,
            "Cursor event limit exceeded"
        );
        session.summary.status = SessionStatus::Unknown;
        push(session, ts, kind);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const ROOT: &str = "aaaa1111-1111-1111-1111-111111111111";
    const CHILD: &str = "bbbb2222-2222-2222-2222-222222222222";
    const USER: &str = r#"{"role":"user","message":{"content":[{"type":"text","text":"<timestamp>Wednesday, Dec 30, 2026, 3:05 PM (UTC+9)</timestamp>\n<user_query>\n確認 token=private-value\n</user_query>"}]}}"#;

    #[test]
    fn discovers_scoped_sessions_and_links_children() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let adapter = Cursor::new(tmp.path().into());
        let dir = tmp
            .path()
            .join(format!("projects/a/agent-transcripts/{ROOT}"));
        fs::create_dir_all(dir.join("subagents"))?;
        let root = dir.join(format!("{ROOT}.jsonl"));
        let child = dir.join(format!("subagents/{CHILD}.jsonl"));
        for file in [
            &root,
            &child,
            &dir.join(format!("{CHILD}.jsonl")),
            &dir.join("INDEX.md"),
        ] {
            fs::write(file, USER)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, dir.join(format!("subagents/{ROOT}.jsonl")))?;
        assert_eq!(adapter.discover()?, [root.clone(), child.clone()]);
        let parent = adapter.parse(&root, 0, &[])?.sessions.remove(0).summary;
        let sub = adapter.parse(&child, 0, &[])?.sessions.remove(0).summary;
        assert_eq!(sub.parent_session_id.as_ref(), Some(&parent.id));
        let other = format!("b/agent-transcripts/{ROOT}/{ROOT}.jsonl");
        assert_ne!(identity(Path::new(&other)).unwrap().0, parent.native_id);
        Ok(())
    }

    #[test]
    fn parses_ordered_blocks_status_and_unterminated_tail() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let adapter = Cursor::new(tmp.path().into());
        let path = tmp
            .path()
            .join(format!("projects/p/agent-transcripts/{ROOT}/{ROOT}.jsonl"));
        fs::create_dir_all(path.parent().unwrap())?;
        let assistant = r#"{"role":"assistant","message":{"content":[{"type":"text","text":"OK"},{"type":"tool_use","name":"Shell","input":{"command":"echo token=private-value"}},{"type":"tool_use","name":"StrReplace","input":{"path":"a"}}]}}"#;
        let data = format!("{USER}\nbad\n{assistant}\n");
        fs::write(&path, format!("{data}{{\"type\":"))?;
        assert_eq!(adapter.parse(&path, 0, &[])?.next_offset, data.len() as u64);
        fs::write(
            &path,
            format!("{data}{{\"type\":\"turn_ended\",\"status\":\"success\"}}"),
        )?;
        let batch = adapter.parse(&path, 0, &[])?;
        assert_eq!(batch.next_offset, fs::metadata(path)?.len());
        let s = &batch.sessions[0];
        assert_eq!(s.summary.title, "確認 token=[REDACTED]");
        assert_eq!(s.summary.started_at_ms, 1798610700000);
        assert_eq!(s.summary.status, SessionStatus::Completed);
        assert_eq!(s.summary.tool_call_count, 2);
        assert_eq!(s.events.len(), 4);
        assert!(matches!(
            s.events[3].kind,
            EventKind::ToolCall {
                category: ToolCategory::FileEdit,
                ..
            }
        ));
        assert!(!format!("{s:?}").contains("private-value"));
        Ok(())
    }
}
