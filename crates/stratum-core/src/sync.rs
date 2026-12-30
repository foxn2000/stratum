use crate::{index, lineage, Store};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::{
    borrow::BorrowMut,
    collections::{HashMap, VecDeque},
    fs,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard},
    thread,
    time::{Duration, Instant, UNIX_EPOCH},
};
use stratum_types::{
    DatabaseCursor, DatabaseReader, EventKind, HarnessAdapter, HarnessKind, ParseBatch,
    SessionSummary, SyncReport,
};

pub(crate) fn database_changed(path: &Path, modified_ns: i64) -> bool {
    Stamp::read(path).is_ok_and(|stamp| stamp.modified_ns != modified_ns)
}

#[derive(PartialEq)]
pub(super) struct Stamp {
    modified_ns: i64,
    size: u64,
    file_id: i64,
}

impl Stamp {
    // A multi-file snapshot must be invalidated even when the newest file
    // hasn't changed (e.g. a transcript catches up with the database).
    fn snapshot(path: &Path, inputs: &[PathBuf]) -> Result<Self> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut stamp = Self::read(path)?;
        if !inputs.is_empty() {
            let mut hash = DefaultHasher::new();
            path.hash(&mut hash);
            stamp.file_id.hash(&mut hash);
            for input in inputs {
                input.hash(&mut hash);
                let other = Self::read(input)?;
                (other.modified_ns, other.size, other.file_id).hash(&mut hash);
            }
            stamp.file_id = hash.finish() as i64;
        }
        Ok(stamp)
    }

    pub(super) fn read(path: &Path) -> Result<Self> {
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        ensure!(
            !matches!(
                name.as_str(),
                "auth.json" | ".credentials.yaml" | "service.json" | ".env"
            ) && !name.starts_with(".env."),
            "refusing credential file"
        );
        let meta = fs::symlink_metadata(path)?;
        ensure!(meta.is_file(), "expected a regular session file");
        #[cfg(unix)]
        let file_id = std::os::unix::fs::MetadataExt::ino(&meta) as i64;
        #[cfg(windows)]
        let file_id = crate::windows_id(path)?.1 as i64;
        #[cfg(not(any(unix, windows)))]
        let file_id = 0;
        let mut modified = meta.modified()?;
        // SQLite writers may only update the companion WAL between checkpoints.
        if name.ends_with(".db") {
            if let Ok(wal) = fs::symlink_metadata(path.with_extension("db-wal")) {
                modified = modified.max(wal.modified()?);
            }
        }
        Ok(Self {
            modified_ns: modified.duration_since(UNIX_EPOCH)?.as_nanos().try_into()?,
            size: meta.len(),
            file_id,
        })
    }
}

// Prior summaries contain counts, but no turn or pending tool names.
// Restore that context from the index without rereading the log.
fn restore_context(tx: &Connection, session: &mut stratum_types::ParsedSession) -> Result<()> {
    let id = &session.summary.id;
    let prior_turn: u32 = tx
        .query_row(
            "SELECT preview ->> 'turn_index' FROM events
         WHERE session_id=? ORDER BY event_index DESC LIMIT 1",
            [id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0);
    for event in &mut session.events {
        event.turn_index += prior_turn;
        let EventKind::ToolResult {
            tool_name, call_id, ..
        } = &mut event.kind
        else {
            continue;
        };
        if tool_name != "tool" || call_id.is_empty() {
            continue;
        }
        if let Some(name) = tx
            .query_row(
                "SELECT preview ->> 'tool_name' FROM events
             WHERE session_id=? AND preview ->> 'kind'='tool_call'
             AND preview ->> 'call_id'=? ORDER BY event_index DESC LIMIT 1",
                params![id, call_id.as_str()],
                |r| r.get(0),
            )
            .optional()?
        {
            *tool_name = name;
        }
    }
    Ok(())
}

const MAX_WORKERS: usize = 8;
const MAX_FILES: usize = 64;
const MAX_EVENTS: usize = 5000;
const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const WRITE_BUDGET: Duration = Duration::from_millis(30);

fn cursor(db: &Connection, source: &str) -> Result<Option<(Stamp, u64)>> {
    Ok(db
        .prepare_cached("SELECT modified_ns,size,file_id,next_offset FROM sources WHERE path=?")?
        .query_row([source], |row| {
            Ok((
                Stamp {
                    modified_ns: row.get(0)?,
                    size: row.get(1)?,
                    file_id: row.get(2)?,
                },
                row.get(3)?,
            ))
        })
        .optional()?)
}

/// Indexed Cursor pairs, database to transcript. Read them before listing files:
/// a pair that another scan adds later is newer than the list.
pub(crate) fn cursor_pairs(
    writer: &Mutex<impl BorrowMut<Store>>,
    adapter: &dyn HarnessAdapter,
) -> Result<HashMap<String, String>> {
    if adapter.harness() != HarnessKind::Cursor {
        return Ok(HashMap::new());
    }
    let mut guard = lock_writer(writer)?;
    let db = &(*guard).borrow_mut().db;
    let mut stmt = db.prepare_cached("SELECT database_path,transcript_path FROM cursor_pairs")?;
    let pairs = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(pairs.collect::<rusqlite::Result<_>>()?)
}

// A plan owns the cursor snapshot. No connection or mutex guard crosses into parse.
struct Plan {
    harness: HarnessKind,
    source: String,
    inputs: Vec<PathBuf>,
    stamp: Stamp,
    old: Option<(Stamp, u64)>,
    offset: u64,
    previous: Vec<SessionSummary>,
    database: Option<DatabaseReader>,
    /// The Cursor pair that contained this file before discovery.
    pair: Option<(String, String)>,
}

impl Plan {
    fn snapshot(adapter: &dyn HarnessAdapter, path: &Path) -> Result<(Stamp, Vec<PathBuf>)> {
        let inputs = adapter.snapshot_inputs(path);
        Ok((Stamp::snapshot(path, &inputs)?, inputs))
    }

    fn new(
        db: &Connection,
        path: &Path,
        (stamp, inputs): (Stamp, Vec<PathBuf>),
        adapter: &dyn HarnessAdapter,
        force: bool,
        pairs: &HashMap<String, String>,
    ) -> Result<Option<Self>> {
        let source = path
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("non-UTF8 session path"))?;
        let old = cursor(db, source)?;
        let mut offset = 0;
        if let Some((prior, cursor)) = old.as_ref().filter(|_| !force) {
            if stamp == *prior {
                return Ok(None);
            }
            if adapter.supports_append()
                && stamp.file_id != 0
                && stamp.file_id == prior.file_id
                && stamp.size > prior.size
                && stamp.modified_ns >= prior.modified_ns
            {
                offset = *cursor;
            }
        }
        let mut previous = Vec::new();
        if offset != 0 {
            let mut stmt = db.prepare_cached("SELECT summary FROM sessions WHERE source_path=?")?;
            let mut rows = stmt.query([source])?;
            while let Some(row) = rows.next()? {
                previous.push(serde_json::from_str(row.get_ref(0)?.as_str()?)?);
            }
        }
        Ok(Some(Self {
            harness: adapter.harness(),
            source: source.into(),
            inputs,
            stamp,
            old,
            offset,
            previous,
            database: adapter.database_reader(path),
            pair: pairs
                .iter()
                .find(|(database, transcript)| *database == source || *transcript == source)
                .map(|(database, transcript)| (database.clone(), transcript.clone())),
        }))
    }

    fn parse(&self, adapter: &dyn HarnessAdapter) -> Result<ParseBatch> {
        let path = Path::new(&self.source);
        let mut batch = adapter.parse(path, self.offset, &self.previous)?;
        ensure!(
            batch.next_offset >= self.offset && batch.next_offset <= self.stamp.size,
            "invalid parser offset"
        );
        ensure!(
            self.stamp == Stamp::snapshot(path, &self.inputs)?,
            "source changed during parse, retry on next sync"
        );
        for session in &mut batch.sessions {
            ensure!(
                session.summary.harness == adapter.harness(),
                "unexpected harness"
            );
            session.summary.source_path.clone_from(&self.source);
        }
        Ok(batch)
    }

    fn check_source(&self) -> Result<()> {
        ensure!(
            Stamp::snapshot(Path::new(&self.source), &self.inputs)? == self.stamp,
            "source changed before commit, retry on next sync"
        );
        Ok(())
    }

    // Another scan may have found this file's counterpart after we listed ours.
    // Neither file's stamp shows that, so an older list must not split the pair.
    fn check_pair(&self, db: &Connection) -> Result<()> {
        if self.harness != HarnessKind::Cursor
            || self.inputs.iter().any(|p| p.ends_with("store.db"))
        {
            return Ok(());
        }
        let pair = db
            .prepare_cached(
                "SELECT database_path,transcript_path FROM cursor_pairs
                 WHERE ?1 IN (database_path,transcript_path)",
            )?
            .query_row([&self.source], |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        ensure!(
            pair.is_none() || pair == self.pair,
            "Cursor files were paired during discovery, retry on next sync"
        );
        Ok(())
    }

    fn write(&self, db: &Connection, batch: ParseBatch) -> Result<Option<Vec<String>>> {
        self.check_source()?;
        // The watcher or another scan may have advanced the cursor during parsing.
        let current = cursor(db, &self.source)?;
        if current != self.old {
            if current
                .as_ref()
                .is_some_and(|(stamp, _)| stamp == &self.stamp)
            {
                return Ok(None);
            }
            anyhow::bail!("cursor changed during parse, retry on next sync");
        }
        self.check_pair(db)?;
        if self.offset == 0 {
            db.prepare_cached("DELETE FROM sessions WHERE source_path=?")?
                .execute([&self.source])?;
        }
        if let Some(session) = batch
            .sessions
            .first()
            .filter(|s| s.summary.harness == HarnessKind::Cursor)
        {
            self.retire_cursor_sources(db, &session.summary)?;
        }
        let mut ids = Vec::new();
        for mut session in batch.sessions {
            if self.offset != 0
                && matches!(
                    session.summary.harness,
                    HarnessKind::Codex | HarnessKind::ClaudeCode | HarnessKind::Pi
                )
            {
                restore_context(db, &mut session)?;
            }
            index::write(db, &session, self.offset != 0)?;
            ids.push(session.summary.id);
        }
        self.save_stamp(db, batch.next_offset)?;
        if let Some(database) = self.inputs.iter().find(|p| p.ends_with("store.db")) {
            db.prepare_cached("INSERT OR REPLACE INTO cursor_pairs VALUES(?,?)")?
                .execute(params![database.to_str(), self.source])?;
        }
        Ok(Some(ids))
    }

    // The session ID may change when we learn the project or parent. Retire
    // the previous owner and its bookmark in the same transaction as the swap.
    fn retire_cursor_sources(&self, db: &Connection, summary: &SessionSummary) -> Result<()> {
        let standalone = Path::new(&self.source).ends_with("store.db");
        let mut retired = Vec::new();
        if let Some(database) = self.inputs.iter().find(|p| p.ends_with("store.db")) {
            retired.push(database.to_string_lossy().into_owned());
        } else if standalone {
            if let Some(path) = db
                .prepare_cached("SELECT transcript_path FROM cursor_pairs WHERE database_path=?")?
                .query_row([&self.source], |row| row.get::<_, String>(0))
                .optional()?
            {
                retired.push(path);
            }
        }
        // Both changes can happen between scans, without an observed pair.
        // Only consider a missing counterpart, never another live workspace.
        let uuid = summary.native_id.rsplit(':').next().unwrap();
        let mut stmt = db.prepare_cached(
            "SELECT source_path, id, summary ->> 'cwd' FROM sessions
            WHERE harness='cursor' AND substr(id,-36)=?",
        )?;
        let mut rows = stmt.query([uuid])?;
        let mut missing = None;
        let mut candidates = 0;
        while let Some(row) = rows.next()? {
            candidates += 1;
            let path: String = row.get(0)?;
            let id: String = row.get(1)?;
            let old = Path::new(&path);
            let unknown = if standalone {
                summary.cwd.is_none()
            } else {
                row.get::<_, Option<String>>(2)?.is_none()
            };
            if id == summary.id {
                retired.push(path);
            } else if standalone != old.ends_with("store.db") && unknown && !old.try_exists()? {
                missing = Some(path);
            }
        }
        if candidates == 1 && retired.is_empty() {
            retired.extend(missing);
        }
        for path in retired {
            db.prepare_cached("DELETE FROM sessions WHERE source_path=?")?
                .execute([&path])?;
            db.prepare_cached("DELETE FROM sources WHERE path=?")?
                .execute([&path])?;
        }
        Ok(())
    }

    fn save_stamp(&self, db: &Connection, next_offset: u64) -> Result<()> {
        db.prepare_cached(
            "INSERT OR REPLACE INTO sources(path,modified_ns,size,file_id,next_offset)
             VALUES(?,?,?,?,?)",
        )?
        .execute(params![
            self.source,
            self.stamp.modified_ns,
            self.stamp.size,
            self.stamp.file_id,
            next_offset
        ])?;
        Ok(())
    }

    fn sync_database(
        &self,
        writer: &Mutex<impl BorrowMut<Store>>,
        harness: HarnessKind,
        read: DatabaseReader,
        force: bool,
        updated: &mut impl FnMut(String),
    ) -> Result<Option<Vec<String>>> {
        let serial = (*lock_writer(writer)?).borrow_mut().database_sync.clone();
        let _snapshot = lock_writer(&serial)?;
        let mut known = HashMap::new();
        let mut indexed = Vec::new();
        {
            let mut guard = lock_writer(writer)?;
            let db = &(*guard).borrow_mut().db;
            if cursor(db, &self.source)? != self.old {
                return Ok(None); // Another scan won. Its start stamp governs retries.
            }
            let reuse = !force
                && self
                    .old
                    .as_ref()
                    .is_none_or(|(old, _)| old.file_id == self.stamp.file_id);
            let mut stmt = db.prepare_cached(
                "SELECT s.id,c.updated_ms,c.fingerprint FROM sessions s
                 LEFT JOIN database_cursors c ON c.session_pk=s.pk WHERE s.source_path=?",
            )?;
            let mut rows = stmt.query([&self.source])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                if reuse {
                    if let Some(updated_ms) = row.get(1)? {
                        known.insert(
                            id.clone(),
                            DatabaseCursor {
                                updated_ms,
                                fingerprint: row.get(2)?,
                            },
                        );
                    }
                }
                indexed.push(id);
            }
        }

        let mut ids = Vec::new();
        let path = Path::new(&self.source);
        let live = read(path, &known, &mut |mut session, revision| {
            ensure!(session.summary.harness == harness, "unexpected harness");
            session.summary.source_path.clone_from(&self.source);
            let id = &session.summary.id;
            {
                let mut guard = lock_writer(writer)?;
                let tx = (*guard).borrow_mut().db.transaction()?;
                index::write(&tx, &session, false)?;
                tx.execute(
                    "INSERT INTO database_cursors(session_pk,updated_ms,fingerprint)
                     SELECT pk,?,? FROM sessions WHERE id=?",
                    params![revision.updated_ms, revision.fingerprint, id],
                )?;
                lineage::resolve(&tx, std::slice::from_ref(id))?;
                tx.commit()?;
            }
            updated(id.clone());
            ids.push(session.summary.id);
            Ok(())
        })?;

        // Reconcile only after a complete read. A WAL writer can advance at any
        // time: record the *start* stamp so the next scan picks up later commits.
        ensure!(
            Stamp::read(path)?.file_id == self.stamp.file_id,
            "database replaced during sync"
        );
        let mut guard = lock_writer(writer)?;
        let tx = (*guard).borrow_mut().db.transaction()?;
        for id in indexed {
            if !live.contains(&id) {
                tx.prepare_cached("DELETE FROM sessions WHERE id=? AND source_path=?")?
                    .execute(params![id, self.source])?;
            }
        }
        self.save_stamp(&tx, 0)?;
        tx.commit()?;
        Ok(Some(ids))
    }
}

impl Store {
    /// None means skipped. Some contains the session IDs committed for this source.
    pub fn sync_file(
        &mut self,
        adapter: &dyn HarnessAdapter,
        path: &Path,
        force: bool,
    ) -> Result<Option<Vec<String>>> {
        let pairs = cursor_pairs(&Mutex::new(&mut *self), adapter)?;
        let Some(plan) = Plan::new(
            &self.db,
            path,
            Plan::snapshot(adapter, path)?,
            adapter,
            force,
            &pairs,
        )?
        else {
            return Ok(None);
        };
        if let Some(read) = plan.database {
            return plan.sync_database(
                &Mutex::new(self),
                adapter.harness(),
                read,
                force,
                &mut |_| {},
            );
        }
        let batch = plan.parse(adapter)?;
        let tx = self.db.transaction()?;
        let ids = plan.write(&tx, batch)?;
        if let Some(ids) = &ids {
            lineage::resolve(&tx, ids)?;
            plan.check_source()?;
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn discover_and_sync(
        &mut self,
        adapters: &[Box<dyn HarnessAdapter>],
        force: bool,
        updated: impl FnMut(String),
    ) -> SyncReport {
        scan(&Mutex::new(self), adapters, force, updated)
    }
}

pub fn discover_and_sync(
    writer: &Mutex<Store>,
    adapters: &[Box<dyn HarnessAdapter>],
    force: bool,
    updated: impl FnMut(String),
) -> SyncReport {
    scan(writer, adapters, force, updated)
}

fn scan(
    writer: &Mutex<impl BorrowMut<Store>>,
    adapters: &[Box<dyn HarnessAdapter>],
    force: bool,
    mut updated: impl FnMut(String),
) -> SyncReport {
    let mut report = SyncReport::default();
    for adapter in adapters {
        let result = cursor_pairs(writer, adapter.as_ref()).and_then(|pairs| {
            sync_paths(
                writer,
                adapter.as_ref(),
                adapter.discover()?,
                &pairs,
                force,
                &mut report,
                &mut updated,
            )
        });
        if let Err(err) = result {
            report
                .errors
                .push(format!("{:?}: {err}", adapter.harness()));
        }
    }
    // Finish legacy profiles without blocking the watcher across batches.
    // A session replaced during discovery already has a fresh profile.
    if let Err(err) = backfill_profiles(writer) {
        report.errors.push(format!("backfilling analytics: {err}"));
    }
    report
}

fn backfill_profiles(writer: &Mutex<impl BorrowMut<Store>>) -> Result<()> {
    loop {
        let mut guard = lock_writer(writer)?;
        let tx = (*guard).borrow_mut().db.transaction()?;
        if !crate::profiles::backfill(&tx)? {
            return Ok(());
        }
        tx.commit()?;
    }
}

// Keep discovery order deterministic for overlapping session IDs.
fn parse_group<'a>(
    adapter: &dyn HarnessAdapter,
    group: &'a [Plan],
    workers: usize,
) -> Vec<(&'a Plan, Result<ParseBatch>)> {
    let parse = |chunk: &'a [Plan]| {
        chunk
            .iter()
            .map(|plan| (plan, plan.parse(adapter)))
            .collect::<Vec<_>>()
    };
    if group.len() == 1 || workers == 1 {
        return parse(group);
    }
    thread::scope(|scope| {
        let handles: Vec<_> = group
            .chunks(group.len().div_ceil(workers))
            .map(|chunk| scope.spawn(move || parse(chunk)))
            .collect();
        handles
            .into_iter()
            .flat_map(|handle| handle.join().unwrap())
            .collect()
    })
}

fn lock_writer<S>(writer: &Mutex<S>) -> Result<MutexGuard<'_, S>> {
    writer
        .lock()
        .map_err(|_| anyhow::anyhow!("index lock poisoned"))
}

pub(crate) fn sync_paths(
    writer: &Mutex<impl BorrowMut<Store>>,
    adapter: &dyn HarnessAdapter,
    paths: Vec<PathBuf>,
    pairs: &HashMap<String, String>,
    force: bool,
    report: &mut SyncReport,
    updated: &mut impl FnMut(String),
) -> Result<()> {
    report.scanned += paths.len() as u32;
    let workers = thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_WORKERS);
    // Bound the previous summaries retained for append scans as well as parsed files.
    for paths in paths.chunks(MAX_FILES) {
        let mut plans = Vec::with_capacity(paths.len());
        let stamps: Vec<_> = paths.iter().map(|p| Plan::snapshot(adapter, p)).collect();
        let mut guard = lock_writer(writer)?;
        let db = &(*guard).borrow_mut().db;
        for (path, stamp) in paths.iter().zip(stamps) {
            match stamp.and_then(|stamp| Plan::new(db, path, stamp, adapter, force, pairs)) {
                Ok(Some(plan)) => plans.push(plan),
                Ok(None) => report.skipped += 1,
                Err(err) => report.errors.push(format!("{}: {err}", path.display())),
            }
        }
        drop(guard);

        let mut remaining = plans.as_slice();
        while !remaining.is_empty() {
            if let Some(read) = remaining[0].database {
                let plan = &remaining[0];
                match plan.sync_database(writer, adapter.harness(), read, force, updated) {
                    Ok(Some(_)) => report.updated += 1,
                    Ok(None) => report.skipped += 1,
                    Err(err) => report.errors.push(format!("{}: {err}", plan.source)),
                }
                remaining = &remaining[1..];
                continue;
            }
            let (group, rest) = remaining.split_at(wave_len(remaining));
            sync_group(writer, adapter, group, workers, report, updated)?;
            remaining = rest;
        }
    }
    Ok(())
}

// Size on disk is not a bound on decoded bytes. Give compressed streams and
// oversized snapshots their own wave and commit it before starting more work.
fn wave_len(plans: &[Plan]) -> usize {
    let mut bytes = 0_u64;
    for (i, plan) in plans.iter().enumerate() {
        if plan.database.is_some() {
            return i;
        }
        let ext = Path::new(&plan.source).extension().and_then(|s| s.to_str());
        bytes = bytes.saturating_add(plan.stamp.size.saturating_sub(plan.offset));
        if !plan.inputs.is_empty()
            || matches!(ext, Some("zstd" | "zst" | "gz" | "db"))
            || bytes > MAX_INPUT_BYTES
        {
            return i.max(1);
        }
    }
    plans.len()
}

fn sync_group(
    writer: &Mutex<impl BorrowMut<Store>>,
    adapter: &dyn HarnessAdapter,
    group: &[Plan],
    workers: usize,
    report: &mut SyncReport,
    updated: &mut impl FnMut(String),
) -> Result<()> {
    let mut ready = VecDeque::new();
    for (plan, result) in parse_group(adapter, group, workers) {
        match result {
            Ok(batch) => {
                let count = batch.sessions.iter().map(|s| s.events.len()).sum::<usize>();
                ready.push_back((plan, batch, count));
            }
            Err(err) => report.errors.push(format!("{}: {err}", plan.source)),
        }
    }
    while !ready.is_empty() {
        let mut guard = lock_writer(writer)?;
        let start = Instant::now();
        let mut tx = (*guard).borrow_mut().db.transaction()?;
        let mut ids = Vec::new();
        let mut written = Vec::new();
        let mut events = 0;
        while let Some((_, _, count)) = ready.front() {
            // Never split one file from its cursor, even for oversized snapshots.
            if !written.is_empty()
                && (events + count > MAX_EVENTS || start.elapsed() >= WRITE_BUDGET)
            {
                break;
            }
            let (plan, batch, count) = ready.pop_front().unwrap();
            let save = tx.savepoint()?;
            match plan.write(&save, batch) {
                Ok(Some(changed)) => {
                    save.commit()?;
                    events += count;
                    written.push((plan, count));
                    ids.extend(changed);
                }
                Ok(None) => report.skipped += 1,
                Err(err) => report.errors.push(format!("{}: {err}", plan.source)),
            }
        }
        lineage::resolve(&tx, &ids)?;
        // Earlier files can change while later files or lineage are written.
        // Roll back and reparse the survivors outside the lock in discovery order.
        if let Some((index, err)) = written
            .iter()
            .enumerate()
            .find_map(|(i, (plan, _))| plan.check_source().err().map(|err| (i, err)))
        {
            tx.rollback()?;
            drop(guard);
            let (stale, _) = written.remove(index);
            report.errors.push(format!("{}: {err}", stale.source));
            for (plan, count) in written.into_iter().rev() {
                match plan.parse(adapter) {
                    Ok(batch) => ready.push_front((plan, batch, count)),
                    Err(err) => report.errors.push(format!("{}: {err}", plan.source)),
                }
            }
            continue;
        }
        tx.commit()?;
        drop(guard);
        report.updated += written.len() as u32;
        ids.into_iter().for_each(&mut *updated);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Borrow;
    use stratum_adapters::codex::Codex;

    #[test]
    fn commits_each_compressed_or_oversized_snapshot_before_parsing_another() -> Result<()> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use stratum_types::ParsedSession;

        struct Probe(AtomicUsize);

        impl HarnessAdapter for Probe {
            fn harness(&self) -> HarnessKind {
                HarnessKind::DeepseekHarness
            }
            fn discover(&self) -> Result<Vec<PathBuf>> {
                unreachable!()
            }
            fn parse(&self, path: &Path, _: u64, _: &[SessionSummary]) -> Result<ParseBatch> {
                // Counting until notification catches both parallel parsing and
                // a serial parser accumulating results in an unbounded queue.
                assert_eq!(self.0.fetch_add(1, Ordering::SeqCst), 0);
                let id = path.file_name().unwrap().to_string_lossy();
                Ok(ParseBatch {
                    sessions: vec![ParsedSession::new(SessionSummary::new(
                        self.harness(),
                        id,
                        "",
                    ))],
                    next_offset: 0,
                })
            }
        }

        let dir = tempfile::tempdir()?;
        let paths =
            ["a.jsonl", "b.zstd", "c.zstd", "d.jsonl", "e.jsonl"].map(|name| dir.path().join(name));
        for path in &paths {
            fs::write(path, b"x")?;
        }
        fs::File::create(&paths[3])?.set_len(MAX_INPUT_BYTES + 1)?;
        let writer = Mutex::new(Store::open(":memory:")?);
        let probe = Probe(AtomicUsize::new(0));
        let mut report = SyncReport::default();
        sync_paths(
            &writer,
            &probe,
            paths.to_vec(),
            &HashMap::new(),
            false,
            &mut report,
            &mut |_| {
                assert_eq!(probe.0.fetch_sub(1, Ordering::SeqCst), 1);
            },
        )?;
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(report.updated as usize, paths.len());
        assert_eq!(probe.0.load(Ordering::SeqCst), 0);
        Ok(())
    }

    // The first borrow snapshots cursors. The second opens the write transaction
    // after every parser has returned, independent of worker scheduling.
    struct ChangeBeforeWrite {
        store: Store,
        borrows: usize,
        root: PathBuf,
    }

    impl Borrow<Store> for ChangeBeforeWrite {
        fn borrow(&self) -> &Store {
            &self.store
        }
    }

    impl BorrowMut<Store> for ChangeBeforeWrite {
        fn borrow_mut(&mut self) -> &mut Store {
            self.borrows += 1;
            if self.borrows == 2 {
                let path = self.root.join("rollout-rewrite.jsonl");
                let file = fs::File::create(&path).unwrap();
                file.set_len(LOG.len() as u64).unwrap();
                file.set_modified(UNIX_EPOCH).unwrap();
                fs::remove_file(self.root.join("rollout-removed.jsonl")).unwrap();
            }
            &mut self.store
        }
    }

    const LOG: &str = include_str!("../../../fixtures/codex/rollout-main.jsonl");

    #[test]
    fn rejects_same_size_rewrite_and_removal_after_parallel_parse() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let paths = ["rewrite", "removed"].map(|name| root.join(format!("rollout-{name}.jsonl")));
        for path in &paths {
            fs::write(path, LOG)?;
        }
        let writer = Mutex::new(ChangeBeforeWrite {
            store: Store::open(root.join("index.sqlite"))?,
            borrows: 0,
            root: root.into(),
        });
        let mut report = SyncReport::default();
        sync_paths(
            &writer,
            &Codex(root.into()),
            paths.to_vec(),
            &HashMap::new(),
            false,
            &mut report,
            &mut |_| panic!("stale update"),
        )?;
        assert_eq!(report.updated, 0);
        assert_eq!(report.errors.len(), 2);
        assert!(report.errors[0].contains("source changed before commit"));
        let db = writer.into_inner().unwrap().store.db;
        for table in ["sources", "sessions", "events"] {
            let count: i64 =
                db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))?;
            assert_eq!(count, 0, "{table}");
        }
        Ok(())
    }
}
