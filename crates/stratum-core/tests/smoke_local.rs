//! Opt-in only. Never log source paths, parser errors, IDs, or event contents.
use anyhow::Result;
use rusqlite::{Connection, OpenFlags};
use std::{fs, time::Instant};
use stratum_adapters::registry;
use stratum_core::Store;
use stratum_types::HarnessKind;

#[test]
#[ignore = "reads local harness logs into an ephemeral private index"]
fn smoke_local() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let path = tmp.path().join("smoke.sqlite");
    let start = Instant::now();
    let mut store = Store::open(&path)?;
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    for adapter in registry() {
        let clock = Instant::now();
        let kind = adapter.harness();
        let Ok(files) = adapter.discover() else {
            println!("{kind:?} discovery failed");
            continue;
        };
        let scanned = files.len();
        let (mut empty, mut warnings, mut retries) = (0, 0, 0);
        for mut input in files {
            // Even a read-only SQLite connection can update its shared memory file.
            if kind == HarnessKind::OpenCode && input.ends_with("opencode.db") {
                let snapshot = tmp.path().join("opencode.db");
                fs::copy(&input, &snapshot)?;
                let wal = input.with_extension("db-wal");
                if wal.is_file() && !wal.is_symlink() {
                    fs::copy(wal, snapshot.with_extension("db-wal"))?;
                }
                input = snapshot;
            }
            let mut result = store.sync_file(adapter.as_ref(), &input, false);
            if result
                .as_ref()
                .is_err_and(|err| err.to_string().contains("source changed during parse"))
            {
                retries += 1;
                result = store.sync_file(adapter.as_ref(), &input, false);
            }
            match result {
                Err(_) => warnings += 1,
                Ok(Some(ids)) if ids.is_empty() => empty += 1,
                _ => {}
            }
        }
        let (sessions, events): (u64, u64) = db.query_row(
            "SELECT count(*), coalesce(sum((SELECT count(*) FROM events WHERE session_id=s.id)),0)
             FROM sessions s WHERE harness=json_extract(?,'$')",
            [serde_json::to_string(&kind)?],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let ms = clock.elapsed().as_millis();
        println!("{kind:?} sources={scanned} sessions={sessions} events={events} empty={empty} warnings={warnings} retries={retries} ms={ms}");
    }
    // Count each parent/child pair once, including native parent pointers without
    // a matching spawn event. An edge is resolved only if both endpoints exist.
    let (native, cross, explicit_native): (u64, u64, u64) = db.query_row(
        "WITH links AS (
            SELECT parent_id,child_id FROM lineage
            UNION SELECT parent_id,id FROM sessions WHERE parent_id IS NOT NULL
        ) SELECT count(*) FILTER(WHERE p.harness=c.harness),
                 count(*) FILTER(WHERE p.harness<>c.harness),
                 count(*) FILTER(WHERE p.harness=c.harness AND EXISTS(
                     SELECT 1 FROM lineage l WHERE l.parent_id=p.id AND l.child_id=c.id))
        FROM links JOIN sessions p ON p.id=links.parent_id JOIN sessions c ON c.id=links.child_id",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    println!(
        "resolved native={native} (explicit edges={explicit_native}) cross={cross} total_ms={}",
        start.elapsed().as_millis()
    );
    drop(db);
    drop(store);
    tmp.close()?;
    assert!(!path.exists());
    Ok(())
}
