//! Derived data always belongs to the same transaction as the indexed previews.
use crate::query::decode;
use anyhow::Result;
use rusqlite::{params, Connection};
use stratum_analytics::Engine;
use stratum_types::{SessionSummary, TrajectoryEvent};

pub(crate) fn events(db: &Connection, id: &str) -> Result<Vec<TrajectoryEvent>> {
    let mut stmt =
        db.prepare_cached("SELECT preview FROM events WHERE session_id=? ORDER BY event_index")?;
    let events = stmt
        .query_map([id], |row| decode(row, 0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(events)
}

pub(crate) fn write(
    db: &Connection,
    pk: i64,
    summary: &SessionSummary,
    previews: &[TrajectoryEvent],
) -> Result<()> {
    let (insights, profile) = Engine.precompute(summary, previews);
    db.prepare_cached(
        "INSERT OR REPLACE INTO session_analytics(session_pk,profile,insights) VALUES (?,?,?)",
    )?
    .execute(params![
        pk,
        serde_json::to_string(&profile)?,
        serde_json::to_string(&insights)?
    ])?;
    Ok(())
}

/// Migrate a bounded batch in the caller's transaction. A reader that arrives
/// before the next sync computes only its missing profiles in its WAL snapshot.
pub(crate) fn backfill(db: &Connection) -> Result<bool> {
    let mut pending = db.prepare_cached(
        "SELECT session_pk FROM session_analytics INDEXED BY pending_profiles
         WHERE profile IS NULL ORDER BY session_pk DESC LIMIT 64",
    )?;
    let keys = pending
        .query_map([], |row| row.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if keys.is_empty() {
        return Ok(false);
    }
    let start = std::time::Instant::now();
    let mut summaries = db.prepare_cached("SELECT summary FROM sessions WHERE pk=?")?;
    for pk in keys {
        let summary: SessionSummary = summaries.query_row([pk], |row| decode(row, 0))?;
        write(db, pk, &summary, &events(db, &summary.id)?)?;
        if start.elapsed() >= crate::sync::WRITE_BUDGET {
            break;
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{index, Store, PREVIEW_BYTES};
    use stratum_types::*;

    fn example(id: &str) -> ParsedSession {
        let mut summary = SessionSummary::new(HarnessKind::Codex, id, "test");
        summary.step_count = 1;
        let mut session = ParsedSession::new(summary);
        session.events.push(TrajectoryEvent {
            id: "e0".into(),
            index: 0,
            turn_index: 0,
            timestamp_ms: None,
            duration_ms: None,
            kind: EventKind::UserPrompt {
                content: "Investigate the parser failure".into(),
            },
        });
        session
    }

    #[test]
    fn v1_upgrade_resumes_after_reopen_and_reads_pending_profiles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("v1.db");
        {
            let db = Connection::open(&path)?;
            db.execute_batch(include_str!("schema.sql"))?;
            db.execute_batch(include_str!("v1.sql"))?;
            for i in 0..70 {
                let sample = example(&i.to_string());
                db.execute(
                    "INSERT INTO sessions(id,summary) VALUES(?,?)",
                    params![sample.summary.id, serde_json::to_string(&sample.summary)?],
                )?;
                db.execute(
                    "INSERT INTO events(session_id,event_index,preview) VALUES(?,0,?)",
                    params![sample.summary.id, serde_json::to_string(&sample.events[0])?],
                )?;
            }
        }
        drop(Store::open(&path)?);
        let mut writer = Store::open(&path)?;
        let pending = "SELECT count(*) FROM session_analytics WHERE profile IS NULL";
        assert!(writer.db.query_row(pending, [], |r| r.get::<_, usize>(0))? >= 6);
        let reader = Store::open_reader(&path)?;
        let detail = reader.get_session_detail("codex:0", &Engine)?;
        assert_eq!(detail.insights.similar_sessions.len(), 5);
        let before = reader.cohort(&Default::default(), &Engine)?;
        assert_eq!(before.session_count, 70);
        let sync = writer.discover_and_sync(&[], false, |_| panic!("no source changes"));
        assert!(sync.errors.is_empty(), "{:?}", sync.errors);
        assert_eq!(
            writer.db.query_row(pending, [], |r| r.get::<_, usize>(0))?,
            0
        );
        let after = writer.cohort(&Default::default(), &Engine)?;
        assert_eq!(serde_json::to_value(before)?, serde_json::to_value(after)?);
        Ok(())
    }

    #[test]
    fn cached_neighbors_and_cohort_never_decode_candidate_events() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.db");
        let mut writer = Store::open(&path)?;
        writer.upsert_sessions(&[example("one"), example("two")])?;
        // A failed decode here would prove we read the candidate's event array.
        writer.db.execute(
            "UPDATE events SET preview='invalid' WHERE session_id='codex:two'",
            [],
        )?;
        let reader = Store::open_reader(&path)?;
        let detail = reader.get_session_detail("codex:one", &Engine)?;
        assert_eq!(detail.insights.similar_sessions[0].session_id, "codex:two");
        assert_eq!(
            reader.cohort(&Default::default(), &Engine)?.session_count,
            2
        );
        assert!(reader.get_session_detail("codex:two", &Engine).is_err());
        Ok(())
    }

    #[test]
    fn append_indexes_all_previews_and_replacement_drops_stale_statistics() -> Result<()> {
        let mut store = Store::open(":memory:")?;
        store.upsert_sessions(&[example("one")])?;
        let mut tail = example("one");
        tail.summary.step_count += 1;
        tail.events[0].index = 1;
        tail.events[0].kind = EventKind::Reasoning {
            content: "検".repeat(PREVIEW_BYTES),
            phase: None,
            token_count: None,
            summary: None,
        };
        let tx = store.db.transaction()?;
        index::write(&tx, &tail, true)?;
        tx.commit()?;
        let detail = store.get_session_detail("codex:one", &Engine)?;
        assert_eq!(detail.events.len(), 2);
        let (insights, profile) = Engine.precompute(&detail.summary, &detail.events);
        assert_eq!(
            serde_json::to_value(&detail.insights)?,
            serde_json::to_value(insights)?
        );
        assert_eq!(
            store.cohort(&Default::default(), &Engine)?.token_counts,
            [profile.token_count]
        );
        store.upsert_sessions(&[example("one")])?;
        let cohort = store.cohort(&Default::default(), &Engine)?;
        assert!(cohort.phase_counts.is_empty());
        assert!(cohort.token_counts[0] < profile.token_count);
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM session_analytics", [], |r| r
                    .get::<_, u32>(0))?,
            1
        );
        Ok(())
    }
}
