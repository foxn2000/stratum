use anyhow::Result;
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
};
use stratum_adapters::cursor::Cursor;
use stratum_core::Store;
use stratum_types::{EventKind, HarnessAdapter, SessionFilter, SessionStatus, ToolCategory};

const ID: &str = "00000000-0000-4000-8000-000000000001";
const LOG: &str = include_str!("../../../fixtures/cursor/session.jsonl");

fn reference(field: u8, id: u8) -> Vec<u8> {
    let mut bytes = vec![field << 3 | 2, 32];
    bytes.extend([id; 32]);
    bytes
}

fn insert(db: &Connection, id: u8, data: Vec<u8>) -> Result<()> {
    db.execute(
        "INSERT OR REPLACE INTO blobs VALUES(?,?)",
        (format!("{id:02x}").repeat(32), data),
    )?;
    Ok(())
}

fn database(root: &Path, workspace: &str, cwd: &str) -> Result<(PathBuf, Connection)> {
    let dir = root.join(format!("chats/{workspace}/{ID}"));
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("meta.json"),
        json!({"cwd":cwd,"title":"From database"}).to_string(),
    )?;
    let path = dir.join("store.db");
    let db = Connection::open(&path)?;
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT);
        CREATE TABLE blobs(id TEXT PRIMARY KEY,data BLOB);",
    )?;
    let meta = json!({"agentId":ID,"latestRootBlobId":"01".repeat(32),"createdAt":1700000000000i64,
        "lastUsedModel":"model-a","blobEncryptionKey":"private-metadata"});
    db.execute("INSERT INTO meta VALUES('0',hex(?))", [meta.to_string()])?;
    insert(
        &db,
        1,
        [reference(1, 4), reference(1, 5), reference(13, 2)].concat(),
    )?;
    insert(&db, 2, reference(1, 3))?;
    for (id, row) in [
        (
            3,
            json!({"role":"user","content":[{"type":"text","text":"<system_reminder>private-context</system_reminder>"},{"type":"text","text":"<user_query>Inspect the sample project</user_query>"}]}),
        ),
        (
            4,
            json!({"role":"assistant","content":[{"type":"reasoning","text":"Review the files","signature":"private-signature"},{"type":"tool-call","toolName":"Read","toolCallId":"read1","args":{"path":"README.md"}}]}),
        ),
        (
            5,
            json!({"role":"tool","content":[{"type":"tool-result","toolName":"Read","toolCallId":"read1","result":"token=private-token"}]}),
        ),
        (
            6,
            json!({"role":"assistant","content":[{"type":"text","text":"private-abandoned-branch"}]}),
        ),
    ] {
        insert(&db, id, serde_json::to_vec(&row)?)?;
    }
    Ok((path, db))
}

fn transcript(root: &Path, project: &str) -> Result<PathBuf> {
    let dir = root.join(format!("projects/{project}/agent-transcripts/{ID}"));
    fs::create_dir_all(&dir)?;
    let path = dir.join(format!("{ID}.jsonl"));
    fs::write(&path, LOG)?;
    Ok(path)
}

#[test]
fn upgrades_existing_transcript_reads_wal_and_falls_back_without_duplicates() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let log = transcript(root, "demo")?;
    let cursor = Cursor::new(root.into());
    let mut store = Store::open(root.join("index.sqlite"))?;
    assert_eq!(cursor.discover()?, std::slice::from_ref(&log));
    let id = store.sync_file(&cursor, &log, false)?.unwrap().remove(0);
    let (path, db) = database(root, "workspace", "/demo")?;
    assert_eq!(cursor.discover()?, std::slice::from_ref(&log));
    assert_eq!(
        store.sync_file(&cursor, &log, false)?.unwrap(),
        std::slice::from_ref(&id)
    );
    assert!(store.sync_file(&cursor, &log, false)?.is_none());
    let s = store.session_for_export(&id)?;
    assert_eq!(s.summary.title, "From database");
    assert_eq!(s.summary.model.as_deref(), Some("model-a"));
    assert_eq!(s.summary.cwd.as_deref(), Some("/demo"));
    assert_eq!(s.summary.status, SessionStatus::Completed);
    assert_eq!(s.summary.started_at_ms, 1700000000000);
    assert_eq!(s.events.len(), 5);
    assert!(matches!(s.events[0].kind, EventKind::UserPrompt { .. }));
    assert!(matches!(s.events[1].kind, EventKind::Reasoning { .. }));
    assert!(
        matches!(&s.events[2].kind,EventKind::ToolCall{call_id,category:ToolCategory::FileRead,..} if call_id=="read1")
    );
    assert!(
        matches!(&s.events[3].kind,EventKind::ToolResult{call_id,output_preview,..} if call_id=="read1" && output_preview.contains("[REDACTED]"))
    );
    assert!(matches!(
        s.events[4].kind,
        EventKind::AssistantOutput { .. }
    ));
    assert!(!format!("{s:?}").contains("private-"));

    std::thread::sleep(std::time::Duration::from_millis(20));
    insert(&db, 1, vec![10, 32, 1])?;
    assert!(store.sync_file(&cursor, &log, false)?.is_some());
    assert_eq!(store.session_for_export(&id)?.events.len(), 3);
    drop(db);
    fs::remove_file(path)?;
    assert_eq!(cursor.discover()?, std::slice::from_ref(&log));
    assert!(store.sync_file(&cursor, &log, false)?.is_some());
    assert_eq!(store.list_sessions(&SessionFilter::default())?.total, 1);
    Ok(())
}

#[test]
fn reads_sqlite_alone_and_matches_reused_ids_by_workspace() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let cursor = Cursor::new(root.into());
    let (path, db) = database(root, "one", "/demo")?;
    drop(db);
    assert_eq!(cursor.discover()?, std::slice::from_ref(&path));
    let s = cursor.parse(&path, 0, &[])?.sessions.remove(0);
    assert_eq!(s.events.len(), 4);
    assert!(!path.with_extension("db-wal").exists());
    assert!(!path.with_extension("db-shm").exists());
    let first = transcript(root, "demo")?;
    let second = transcript(root, "other")?;
    let (other, _db) = database(root, "two", "/other")?;
    assert_eq!(cursor.discover()?.len(), 2);
    assert!(cursor.snapshot_inputs(&first).contains(&path));
    assert!(cursor.snapshot_inputs(&second).contains(&other));
    assert_eq!(
        cursor.parse(&first, 0, &[])?.sessions[0].summary.id,
        s.summary.id
    );
    assert_ne!(
        cursor.parse(&second, 0, &[])?.sessions[0].summary.id,
        s.summary.id
    );
    Ok(())
}

#[test]
fn watches_wal_updates_while_writer_stays_open() -> Result<()> {
    use std::{
        sync::{mpsc, Arc, Mutex},
        time::Duration,
    };
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let log = transcript(&root, "demo")?;
    let (_, db) = database(&root, "one", "/demo")?;
    let cursor = Cursor::new(root.clone());
    cursor.discover()?;
    let mut index = Store::open(root.join("index.sqlite"))?;
    let id = index.sync_file(&cursor, &log, false)?.unwrap().remove(0);
    let writer = Arc::new(Mutex::new(index));
    let (send, recv) = mpsc::channel();
    let _watch = stratum_core::watch_sessions(
        writer.clone(),
        vec![Box::new(cursor)],
        vec![
            (stratum_types::HarnessKind::Cursor, root.join("projects")),
            (stratum_types::HarnessKind::Cursor, root.join("chats")),
        ],
        move |id| {
            let _ = send.send(id);
        },
    )?;
    std::thread::sleep(Duration::from_millis(250));
    let changed = json!({"role":"tool","content":[{"type":"tool-result","toolName":"Read","toolCallId":"read1","result":"updated"}]});
    insert(&db, 5, serde_json::to_vec(&changed)?)?;
    assert_eq!(recv.recv_timeout(Duration::from_secs(10))?, id);
    let s = writer.lock().unwrap().session_for_export(&id)?;
    assert!(
        matches!(&s.events[3].kind,EventKind::ToolResult{output_preview,..} if output_preview=="updated")
    );
    Ok(())
}
