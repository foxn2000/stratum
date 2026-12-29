//! A real WAL writer stays open for the lifetime of each test.
use anyhow::Result;
use rusqlite::Connection;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use stratum_adapters::opencode::OpenCodeAdapter;
use stratum_core::Store;
use stratum_types::{DatabaseReader, HarnessAdapter, HarnessKind, ParseBatch, SessionSummary};

const FIXTURE: &str = include_str!("../../../fixtures/opencode/opencode.sql");

fn database(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")?;
    db.execute_batch(FIXTURE)?;
    db.execute_batch(
        "CREATE INDEX msgs ON session_message(session_id, seq);
                      CREATE INDEX parts ON session_part(session_id, message_id, ordinal);",
    )?;
    Ok(db)
}

// Make successive WAL stamps distinct even on filesystems with coarse clocks.
fn change(db: &Connection, sql: &str) -> Result<()> {
    std::thread::sleep(Duration::from_millis(10));
    db.execute_batch(sql)?;
    Ok(())
}

#[test]
fn wal_cursors_survive_reopen_and_reconcile_native_lineage() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("opencode.db");
    let index = tmp.path().join("index.sqlite");
    let db = database(&path)?;
    db.execute_batch("INSERT INTO session VALUES ('v2-child',NULL,'/fallback','Fallback',1,99);
                      INSERT INTO message VALUES ('overlap','v2-child',1,99,'invalid legacy JSON');")?;
    let mut store = Store::open(&index)?;
    assert_eq!(
        store
            .sync_file(&OpenCodeAdapter, &path, false)?
            .unwrap()
            .len(),
        3
    );
    drop(store);
    let mut store = Store::open(&index)?;
    let inspect = Connection::open(&index)?;
    assert_eq!(
        inspect.query_row("SELECT next_offset FROM sources", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        inspect.query_row("SELECT max(updated_ms) FROM database_cursors", [], |r| r
            .get::<_, i64>(0))?,
        1767225602000
    );
    // Unversioned corruption is a sentinel. Decoding either unchanged payload
    // or deleting any unchanged session will fail this incremental pass.
    inspect.execute_batch(
        "CREATE TRIGGER protect_idle BEFORE DELETE ON sessions WHEN old.id!='opencode:v2-session'
                           BEGIN SELECT raise(ABORT,'rewrote idle session'); END;",
    )?;
    change(
        &db,
        r#"UPDATE message SET data='bad' WHERE id='legacy-user';
                   UPDATE part SET data='bad' WHERE id='legacy-part-1';
                   UPDATE session_part SET time_updated=1767225602000,
                     data='{"type":"reasoning","text":"Part only"}' WHERE ordinal=1;"#,
    )?;
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:v2-session"]
    );
    assert!(format!(
        "{:?}",
        store.session_for_export("opencode:v2-session")?.events
    )
    .contains("Part only"));
    change(
        &db,
        r#"UPDATE session_message SET time_updated=1767225602000, data='{"text":"Message only"}' WHERE id='v2-user';"#,
    )?;
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:v2-session"]
    );
    change(
        &db,
        r#"INSERT INTO session_message VALUES('tied','v2-session','user',3,3,1767225602000,'{"text":"Same tick"}');"#,
    )?;
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:v2-session"]
    );
    assert!(format!(
        "{:?}",
        store.session_for_export("opencode:v2-session")?.events
    )
    .contains("Same tick"));
    inspect.execute_batch("DROP TRIGGER protect_idle")?;
    change(
        &db,
        r#"UPDATE session_v2 SET title='Child updated',time_updated=1767225602000 WHERE id='v2-child';"#,
    )?;
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:v2-child"]
    );
    assert_eq!(
        store
            .session_for_export("opencode:v2-session")?
            .summary
            .subagent_count,
        1
    );
    // Remove the v2 owner. The legacy version now wins, and the previous
    // parent loses its only child even though its own timestamp did not move.
    change(&db, "DELETE FROM session_v2 WHERE id='v2-child'; UPDATE message SET data='{}' WHERE id='overlap';")?;
    let mut changed = store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap();
    changed.sort();
    assert_eq!(changed, ["opencode:v2-child", "opencode:v2-session"]);
    assert_eq!(
        store.session_for_export("opencode:v2-child")?.summary.title,
        "Fallback"
    );
    assert_eq!(
        store
            .session_for_export("opencode:v2-session")?
            .summary
            .subagent_count,
        0
    );
    assert!(store
        .get_lineage_tree("opencode:v2-session")?
        .edges
        .is_empty());
    change(&db, "DELETE FROM session WHERE id='v2-child'")?;
    assert!(store
        .sync_file(&OpenCodeAdapter, &path, false)?
        .unwrap()
        .is_empty());
    assert!(store.session_for_export("opencode:v2-child").is_err());
    assert_eq!(
        inspect.query_row("SELECT count(*) FROM database_cursors", [], |r| r
            .get::<_, u32>(0))?,
        2
    );
    change(
        &db,
        r#"UPDATE message SET time_updated=100,data='{"role":"user"}' WHERE id='legacy-user';
                   UPDATE part SET time_updated=100,data='{"type":"text","text":"legacy"}' WHERE id='legacy-part-1';"#,
    )?;
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:legacy-session"]
    );
    assert_eq!(
        store
            .sync_file(&OpenCodeAdapter, &path, true)?
            .unwrap()
            .len(),
        2
    );
    assert!(store.sync_file(&OpenCodeAdapter, &path, false)?.is_none());
    Ok(())
}

// Restrict discovery to this test's isolated database.
struct Local(PathBuf);
impl HarnessAdapter for Local {
    fn harness(&self) -> HarnessKind {
        HarnessKind::OpenCode
    }
    fn discover(&self) -> Result<Vec<PathBuf>> {
        Ok(vec![self.0.clone()])
    }
    fn database_reader(&self, path: &Path) -> Option<DatabaseReader> {
        OpenCodeAdapter.database_reader(path)
    }
    fn parse(&self, _: &Path, _: u64, _: &[SessionSummary]) -> Result<ParseBatch> {
        panic!("database must never enter the batch parser")
    }
}

#[test]
fn bounded_commits_and_mid_scan_wal_write() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("opencode.db");
    let index = tmp.path().join("index.sqlite");
    let db = database(&path)?;
    db.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<583)
        INSERT INTO session_v2(id,title,time_created,time_updated) SELECT 'bulk-'||i,'bulk',1,1 FROM n;
        INSERT INTO session_message SELECT id,id,'user',1,1,1,json_object('text',printf('%016384d',1))
        FROM session_v2 WHERE id LIKE 'bulk-%';
        INSERT INTO session_part SELECT id,id,1,'text',NULL,1,1,json_object('text','part')
        FROM session_v2 WHERE id LIKE 'bulk-%';")?;
    assert!(fs::metadata(path.with_extension("db-wal"))?.len() > 9_000_000);
    let mut store = Store::open(&index)?;
    let inspect = Connection::open(&index)?;
    let adapters: Vec<Box<dyn HarnessAdapter>> = vec![Box::new(Local(path.clone()))];
    let mut committed = 0;
    let report = store.discover_and_sync(&adapters, false, |_| {
        committed += 1;
        // Each callback sees its own committed cursor and no later sessions.
        assert_eq!(inspect.query_row("SELECT count(*) FROM database_cursors", [], |r| r.get::<_,i64>(0)).unwrap(), committed);
        if committed == 1 {
            change(&db, r#"UPDATE session_message SET data='{"text":"late"}',time_updated=2 WHERE id='bulk-583'"#).unwrap();
        }
    });
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(committed, 586);
    assert!(!format!(
        "{:?}",
        store.session_for_export("opencode:bulk-583")?.events
    )
    .contains("late"));
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:bulk-583"]
    );
    assert!(format!(
        "{:?}",
        store.session_for_export("opencode:bulk-583")?.events
    )
    .contains("late"));
    Ok(())
}

#[test]
fn failure_does_not_advance_uncommitted_cursors_or_prune_sessions() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("opencode.db");
    let index = tmp.path().join("index.sqlite");
    let db = database(&path)?;
    let mut store = Store::open(&index)?;
    store.sync_file(&OpenCodeAdapter, &path, false)?;
    change(
        &db,
        "DELETE FROM session_v2 WHERE id='v2-child';
                 UPDATE message SET time_updated=3,data='bad' WHERE id='legacy-user';",
    )?;
    assert!(store.sync_file(&OpenCodeAdapter, &path, false).is_err());
    assert!(store.session_for_export("opencode:v2-child").is_ok());
    drop(store);
    change(&db, "UPDATE message SET data='{}' WHERE id='legacy-user';")?;
    let mut store = Store::open(&index)?;
    assert_eq!(
        store.sync_file(&OpenCodeAdapter, &path, false)?.unwrap(),
        ["opencode:legacy-session"]
    );
    assert!(store.session_for_export("opencode:v2-child").is_err());
    Ok(())
}
