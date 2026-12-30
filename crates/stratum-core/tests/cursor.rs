use anyhow::Result;
use rusqlite::Connection;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Mutex,
    },
    thread,
    time::{Duration, Instant},
};
use stratum_adapters::cursor::Cursor;
use stratum_core::{discover_and_sync, watch_sessions, Store};
use stratum_types::{
    EventKind, HarnessAdapter, HarnessKind, ParseBatch, SessionFilter, SessionStatus,
    SessionSummary, ToolCategory,
};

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
    let path = root.join(format!("chats/{workspace}/{ID}/store.db"));
    let db = store_at(&path, cwd)?;
    Ok((path, db))
}

fn store_at(path: &Path, cwd: &str) -> Result<Connection> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("meta.json"),
        json!({"cwd":cwd,"title":"From database"}).to_string(),
    )?;
    let db = Connection::open(path)?;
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
    Ok(db)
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

#[test]
fn replaces_a_standalone_database_when_a_child_transcript_arrives_and_leaves() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (path, _db) = database(root, "workspace", "/demo")?;
    fs::remove_file(path.with_file_name("meta.json"))?;
    let cursor = Cursor::new(root.into());
    let mut store = Store::open(root.join("index.sqlite"))?;
    let parent = "00000000-0000-4000-8000-000000000002";
    let dir = root.join(format!(
        "projects/demo/agent-transcripts/{parent}/subagents"
    ));
    fs::create_dir_all(&dir)?;
    let log = dir.join(format!("{ID}.jsonl"));
    for paired in [false, true, false, true] {
        let source = if paired {
            fs::write(&log, LOG)?;
            &log
        } else {
            if log.exists() {
                fs::remove_file(&log)?;
            }
            &path
        };
        assert_eq!(cursor.discover()?, std::slice::from_ref(source));
        let id = store.sync_file(&cursor, source, false)?.unwrap().remove(0);
        assert_eq!(store.list_sessions(&SessionFilter::default())?.total, 1);
        let session = store.session_for_export(&id)?;
        assert_eq!(session.summary.parent_session_id.is_some(), paired);
        assert_eq!(session.events.len(), if paired { 5 } else { 4 });
        assert!(store.sync_file(&cursor, source, false)?.is_none());
    }
    Ok(())
}

#[test]
fn never_pairs_a_lone_transcript_from_a_different_project() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (path, _db) = database(root, "one", "/one")?;
    let log = transcript(root, "two")?;
    let cursor = Cursor::new(root.into());
    assert_eq!(cursor.discover()?.len(), 2);
    assert!(cursor.snapshot_inputs(&log).is_empty());
    let (other, _other_db) = database(root, "two", "/two")?;
    let files = cursor.discover()?;
    assert_eq!(files.len(), 2);
    assert!(files.contains(&path));
    assert!(cursor.snapshot_inputs(&log).contains(&other));
    Ok(())
}

#[test]
fn finds_the_transcript_of_a_folder_with_runs_of_special_characters() -> Result<()> {
    for (cwd, project) in [
        ("/demo/app.v1", "demo-app-v1"),
        ("/demo/.config", "demo-config"),
        ("/demo/a - (b)/", "demo-a-b"),
        ("/demo/日本語", "demo"),
        ("/demo/日本語/app", "demo-app"),
        (r"C:\demo\.config", "C-demo-config"),
    ] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let cursor = Cursor::new(root.into());
        let (path, _db) = database(root, "one", cwd)?;
        let alone = cursor.parse(&path, 0, &[])?.sessions.remove(0);
        let log = transcript(root, project)?;
        assert_eq!(cursor.discover()?, std::slice::from_ref(&log), "{cwd}");
        assert!(cursor.snapshot_inputs(&log).contains(&path), "{cwd}");
        let paired = cursor.parse(&log, 0, &[])?.sessions.remove(0);
        assert_eq!(paired.summary.id, alone.summary.id, "{cwd}");
    }
    // No character of these is left in the folder name, which matches no project.
    for cwd in ["/", "/日本語"] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let cursor = Cursor::new(root.into());
        let _db = database(root, "one", cwd)?;
        let log = transcript(root, "other")?;
        assert_eq!(cursor.discover()?.len(), 2, "{cwd}");
        assert!(cursor.snapshot_inputs(&log).is_empty(), "{cwd}");
    }
    Ok(())
}

#[test]
fn ignores_quoted_prompts_and_keeps_repeated_replies_in_database_order() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (_, db) = database(root, "one", "/demo")?;
    let log = transcript(root, "demo")?;
    let cursor = Cursor::new(root.into());
    cursor.discover()?;
    let reminder = "<system_reminder>old <user_query>quoted</user_query></system_reminder>";
    let rows = [
        ("user", "<user_query>first</user_query>"),
        ("assistant", "Done."),
        ("user", "<user_query>next</user_query>"),
        ("assistant", "Done."),
    ];
    let mut refs = Vec::new();
    for (i, (role, text)) in rows.iter().enumerate() {
        let mut content = vec![];
        if i == 0 {
            content.push(json!({"type":"text","text":reminder}));
        }
        content.push(json!({"type":"text","text":text}));
        let id = i as u8 + 10;
        refs.extend(reference(1, id));
        insert(
            &db,
            id,
            serde_json::to_vec(&json!({"role":role,"content":content}))?,
        )?;
    }
    insert(&db, 1, refs)?;
    for alternate in [None, Some("Done. (note)")] {
        let mut lines = String::new();
        for (i, (role, text)) in rows.iter().enumerate() {
            let text = if i == 1 {
                let Some(t) = alternate else { continue };
                t
            } else {
                *text
            };
            lines.push_str(
                &json!({"role":role,"message":{"content":[{"type":"text","text":text}]}})
                    .to_string(),
            );
            lines.push('\n');
        }
        fs::write(&log, lines)?;
        let session = cursor.parse(&log, 0, &[])?.sessions.remove(0);
        let texts: Vec<_> = session
            .events
            .iter()
            .map(|e| match &e.kind {
                EventKind::UserPrompt { content } | EventKind::AssistantOutput { content } => {
                    content.as_str()
                }
                _ => panic!("unexpected event"),
            })
            .collect();
        assert_eq!(texts, ["first", "Done.", "next", "Done."]);
    }
    Ok(())
}

#[test]
fn does_not_downgrade_a_snapshot_on_a_copy_error() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path();
    let (path, db) = database(root, "one", "/demo")?;
    drop(db);
    let log = transcript(root, "demo")?;
    let cursor = Cursor::new(root.into());
    cursor.discover()?;
    let hidden = path.with_extension("hidden");
    fs::rename(&path, &hidden)?;
    assert!(cursor.parse(&log, 0, &[]).is_err());
    fs::rename(hidden, path)?;
    assert_eq!(cursor.parse(&log, 0, &[])?.sessions[0].events.len(), 5);
    Ok(())
}

// Lets another scan finish between this adapter's file list and its first read.
struct Overtaken<F> {
    inner: Cursor,
    other_scan: F,
}

impl<F: Fn() + Send + Sync> HarnessAdapter for Overtaken<F> {
    fn harness(&self) -> HarnessKind {
        self.inner.harness()
    }
    fn discover(&self) -> Result<Vec<PathBuf>> {
        let files = self.inner.discover();
        (self.other_scan)();
        files
    }
    fn snapshot_inputs(&self, path: &Path) -> Vec<PathBuf> {
        self.inner.snapshot_inputs(path)
    }
    fn parse(&self, path: &Path, offset: u64, previous: &[SessionSummary]) -> Result<ParseBatch> {
        self.inner.parse(path, offset, previous)
    }
}

#[test]
fn an_older_file_list_never_undoes_a_newer_pair() -> Result<()> {
    // An empty transcript takes another path: it has no session to write.
    for (database_first, log) in [(true, LOG), (false, LOG), (false, "")] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path().to_owned();
        let write_log = move |root: &Path| -> Result<()> {
            let dir = root.join(
                "projects/demo/agent-transcripts/00000000-0000-4000-8000-000000000002/subagents",
            );
            fs::create_dir_all(&dir)?;
            Ok(fs::write(dir.join(format!("{ID}.jsonl")), log)?)
        };
        if database_first {
            database(&root, "workspace", "/demo")?;
        } else {
            write_log(&root)?;
        }
        let store = Arc::new(Mutex::new(Store::open(":memory:")?));
        let scan_into = {
            let root = root.clone();
            move |store: &Mutex<Store>| {
                let adapters: [Box<dyn HarnessAdapter>; 1] = [Box::new(Cursor::new(root.clone()))];
                discover_and_sync(store, &adapters, false, |_| {})
            }
        };
        let other_scan = {
            let (root, store, scan_into) = (root.clone(), store.clone(), scan_into.clone());
            move || {
                if database_first {
                    write_log(&root).unwrap();
                } else {
                    database(&root, "workspace", "/demo").unwrap();
                }
                let report = scan_into(&store);
                assert_eq!((report.updated, report.errors.len()), (1, 0));
            }
        };
        let overtaken: [Box<dyn HarnessAdapter>; 1] = [Box::new(Overtaken {
            inner: Cursor::new(root),
            other_scan,
        })];
        let report = discover_and_sync(&store, &overtaken, false, |_| {});
        assert_eq!((report.updated, report.errors.len()), (0, 1));

        let sessions = |store: &Mutex<Store>| -> Result<Vec<_>> {
            let store = store.lock().unwrap();
            let listed = store.list_sessions(&SessionFilter::default())?.sessions;
            listed
                .into_iter()
                .map(|s| {
                    let events = store.session_for_export(&s.id)?.events.len();
                    Ok((s.id, s.parent_session_id, events))
                })
                .collect()
        };
        let fresh = Mutex::new(Store::open(":memory:")?);
        scan_into(&fresh);
        let expected = sessions(&fresh)?;
        assert_eq!(expected.len(), 1);
        assert_eq!(sessions(&store)?, expected);
        let report = scan_into(&store);
        assert_eq!((report.updated, report.errors.len()), (0, 0));
        assert_eq!(sessions(&store)?, expected);
    }
    Ok(())
}

// Calls back after each parse, before its result can be committed.
struct AfterParse<F> {
    inner: Cursor,
    count: AtomicUsize,
    then: F,
}

impl<F: Fn(usize) + Send + Sync> HarnessAdapter for AfterParse<F> {
    fn harness(&self) -> HarnessKind {
        self.inner.harness()
    }
    fn discover(&self) -> Result<Vec<PathBuf>> {
        self.inner.discover()
    }
    fn snapshot_inputs(&self, path: &Path) -> Vec<PathBuf> {
        self.inner.snapshot_inputs(path)
    }
    fn parse(&self, path: &Path, offset: u64, previous: &[SessionSummary]) -> Result<ParseBatch> {
        let batch = self.inner.parse(path, offset, previous);
        (self.then)(self.count.fetch_add(1, Ordering::SeqCst));
        batch
    }
}

#[test]
fn watcher_retries_until_a_conflict_clears() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    fs::create_dir(root.join("chats"))?;
    let log = transcript(&root, "demo")?;
    let store = Arc::new(Mutex::new(Store::open(":memory:")?));
    // This scan lists its files before the database exists.
    let older = Cursor::new(root.clone());
    older.discover()?;
    let then = {
        let (store, log) = (store.clone(), log.clone());
        move |parses| match parses {
            0 => fs::write(&log, format!("{LOG}\n")).unwrap(),
            1 => {
                let ids = store.lock().unwrap().sync_file(&older, &log, false);
                assert!(ids.unwrap().is_some());
            }
            _ => {}
        }
    };
    let adapter = AfterParse {
        inner: Cursor::new(root.clone()),
        count: AtomicUsize::new(0),
        then,
    };
    // Without the transcripts' root, only a retry can follow the first conflict.
    let roots = vec![(HarnessKind::Cursor, root.join("chats"))];
    let _watcher = watch_sessions(store.clone(), vec![Box::new(adapter)], roots, |_| {})?;
    let built = root.join("built");
    drop(database(&built, "workspace", "/demo")?);
    fs::rename(built.join("chats/workspace"), root.join("chats/workspace"))?;

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let sessions = store
            .lock()
            .unwrap()
            .list_sessions(&SessionFilter::default())?
            .sessions;
        // Only the database knows the folder.
        if sessions.len() == 1 && sessions[0].cwd.as_deref() == Some("/demo") {
            return Ok(());
        }
        assert!(Instant::now() < deadline, "the watcher gave up");
        thread::sleep(Duration::from_millis(50));
    }
}

// Another editor runs these through the Agent Client Protocol. Cursor writes no
// transcript for them, and creates the database before the first message.
#[test]
fn indexes_acp_sessions_apart_from_chats() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().canonicalize()?;
    let path = root.join(format!("acp-sessions/{ID}/store.db"));
    let db = store_at(&path, "/demo")?;
    let side = path.with_file_name("meta.json");
    let described = fs::read(&side)?;
    let set_root = |blob: &str| {
        let meta = json!({"agentId":ID,"latestRootBlobId":blob,"name":"From ACP","createdAt":1700000000000i64});
        db.execute("UPDATE meta SET value=hex(?)", [meta.to_string()])
    };
    set_root("")?;
    fs::remove_file(&side)?;
    let writer = Mutex::new(Store::open(":memory:")?);
    let adapters: Vec<Box<dyn HarnessAdapter>> = vec![Box::new(Cursor::new(root.clone()))];
    let sync = || discover_and_sync(&writer, &adapters, false, |_| {});
    let list = || {
        writer
            .lock()
            .unwrap()
            .list_sessions(&SessionFilter::default())
    };

    let report = sync();
    assert_eq!(
        (report.updated, report.errors.len()),
        (1, 0),
        "{:?}",
        report.errors
    );
    assert!(list()?.sessions.is_empty());
    assert_eq!(sync().skipped, 1);

    insert(
        &db,
        4,
        serde_json::to_vec(&json!({"role":"assistant","content":[
        {"type":"reasoning","text":"Review the files","providerOptions":{"cursor":{"modelName":"model-b"}}},
        {"type":"text","text":"Done."}]}))?,
    )?;
    set_root(&"01".repeat(32))?;
    assert_eq!(sync().updated, 1);
    let first = list()?.sessions.remove(0);
    assert_eq!(
        (first.title.as_str(), first.cwd.as_deref()),
        ("From ACP", None)
    );
    assert_eq!(first.model.as_deref(), Some("model-b"));
    fs::write(&side, described)?;
    assert_eq!(sync().updated, 1);
    let acp = list()?.sessions.remove(0);
    assert_eq!((&acp.id, acp.cwd.as_deref()), (&first.id, Some("/demo")));

    // Its subagents are stored with the project's transcripts, below the ACP ID.
    let child = "00000000-0000-4000-8000-000000000002";
    let children = root.join(format!("projects/demo/agent-transcripts/{ID}/subagents"));
    fs::create_dir_all(&children)?;
    let child = children.join(format!("{child}.jsonl"));
    fs::write(&child, LOG)?;
    assert_eq!(sync().updated, 1);
    let parent = |path: &Path| -> Result<Option<String>> {
        let sessions = list()?.sessions;
        let session = sessions
            .into_iter()
            .find(|s| Path::new(&s.source_path) == path);
        Ok(session.unwrap().parent_session_id)
    };
    assert_eq!(parent(&child)?.as_ref(), Some(&acp.id));

    // A copied session keeps its ID and folder. It must neither replace the chat
    // nor take its transcript, and the two must not evict each other in turn.
    let (_, _chat) = database(&root, "workspace", "/demo")?;
    let log = transcript(&root, "demo")?;
    assert_eq!(sync().updated, 1);
    for _ in 0..2 {
        assert_eq!(sync().skipped, 3);
        let mut sources: Vec<_> = list()?
            .sessions
            .into_iter()
            .map(|s| (s.source_path, s.id))
            .collect();
        sources.sort();
        assert_eq!(sources[0], (path.to_string_lossy().into(), acp.id.clone()));
        assert_eq!(sources[1].0, log.to_string_lossy());
        assert_eq!(sources.len(), 3);
    }
    // With a transcript of its own, the chat is the parent.
    fs::write(&child, format!("{LOG}\n"))?;
    assert_eq!(sync().updated, 1);
    let chat = list()?
        .sessions
        .into_iter()
        .find(|s| Path::new(&s.source_path) == log);
    assert_eq!(parent(&child)?, chat.map(|s| s.id));
    Ok(())
}
