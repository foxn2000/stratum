use crate::{sync::Stamp, Store};
use anyhow::Result;
use notify::{Event, EventKind, RecursiveMode, Watcher};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use stratum_types::{HarnessAdapter, HarnessKind};

// macOS can defer a change event until close, even for a flushed append.
// Probe a bounded set of recent sources. Revalidate changes through discovery.
fn recent_appends(store: &Store) -> rusqlite::Result<HashSet<PathBuf>> {
    let mut stmt = store.db.prepare_cached(
        "SELECT path,size,modified_ns FROM sources ORDER BY modified_ns DESC LIMIT 64",
    )?;
    let mut rows = stmt.query([])?;
    let mut paths = HashSet::new();
    while let Some(row) = rows.next()? {
        let path = PathBuf::from(row.get::<_, String>(0)?);
        let size: u64 = row.get(1)?;
        if path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() != size)
            || (path.ends_with("opencode.db") && crate::sync::database_changed(&path, row.get(2)?))
        {
            paths.insert(path);
        }
    }
    Ok(paths)
}

// A mount or directory replacement can change identity between probes
// without the path ever appearing absent.
fn root_id(path: &Path) -> Option<(u64, u64)> {
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some((meta.dev(), meta.ino()))
    }
    #[cfg(windows)]
    {
        crate::windows_id(path).ok()
    }
    #[cfg(not(any(unix, windows)))]
    Some((0, 0))
}

// Unattached roots stay eligible for the worker's periodic retry.
fn attach_roots(
    roots: &[(HarnessKind, PathBuf)],
    mut watch: impl FnMut(&Path) -> notify::Result<()>,
) -> HashMap<PathBuf, (u64, u64)> {
    let mut attached = HashMap::new();
    for (_, root) in roots {
        if let Some(id) = root_id(root) {
            match watch(root) {
                Ok(()) => {
                    attached.insert(root.clone(), id);
                }
                Err(err) => eprintln!("Cannot watch {} yet: {err}", root.display()),
            }
        }
    }
    attached
}

// The sources table is keyed by transcript for paired Cursor sessions.
// Track database stamps separately so a writer keeping its WAL open cannot
// hide changes behind an unchanged transcript. No database reads on a probe.
fn cursor_databases(adapter: &dyn HarnessAdapter, files: &[PathBuf]) -> HashMap<PathBuf, Stamp> {
    files
        .iter()
        .flat_map(|file| std::iter::once(file.clone()).chain(adapter.snapshot_inputs(file)))
        .filter(|file| file.ends_with("store.db"))
        .filter_map(|path| Some((path.clone(), Stamp::read(&path).ok()?)))
        .collect()
}

/// Drop the watcher to disconnect the worker. Only adapter-approved files can
/// reach the parser, including when a new session appears under a watched root.
pub fn watch_sessions(
    writer: Arc<Mutex<Store>>,
    adapters: Vec<Box<dyn HarnessAdapter>>,
    roots: Vec<(HarnessKind, PathBuf)>,
    mut updated: impl FnMut(String) + Send + 'static,
) -> Result<impl Send> {
    let (send, recv) = mpsc::channel();
    let cursor_roots: Vec<_> = roots
        .iter()
        .filter(|(kind, _)| *kind == HarnessKind::Cursor)
        .map(|(_, root)| root.clone())
        .collect();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(event) = event {
            if !matches!(event.kind, EventKind::Access(_)) {
                for mut path in event.paths {
                    if path.extension().is_some_and(|ext| ext == "db-wal") {
                        path.set_extension("db");
                    }
                    if matches!(event.kind, EventKind::Remove(_)) {
                        // Losing one Cursor input can change the discovered path
                        // for the surviving half. Reconcile both roots on removal.
                        if (path.ends_with("store.db")
                            || path.ends_with("meta.json")
                            || path.extension().is_some_and(|e| e == "jsonl"))
                            && cursor_roots.iter().any(|root| path.starts_with(root))
                        {
                            for root in &cursor_roots {
                                let _ = send.send(root.clone());
                            }
                        }
                        continue;
                    }
                    let _ = send.send(path);
                }
            }
        }
    })?;
    let mut attached = attach_roots(&roots, |root| watcher.watch(root, RecursiveMode::Recursive));
    // The worker must not keep its own event channel alive after drop.
    let watcher = Arc::new(Mutex::new(watcher));
    let handle = Arc::downgrade(&watcher);
    thread::Builder::new()
        .name("stratum-watch".into())
        .spawn(move || {
            let interval = Duration::from_secs(2);
            let mut probe = Instant::now() + interval;
            let mut databases = HashMap::new();
            let mut retry_cursor = false;
            for adapter in &adapters {
                if adapter.harness() == HarnessKind::Cursor {
                    if let Ok(files) = adapter.discover() {
                        databases = cursor_databases(adapter.as_ref(), &files);
                    }
                }
            }
            loop {
                let mut paths = HashSet::new();
                match recv.recv_timeout(probe.saturating_duration_since(Instant::now())) {
                    Ok(first) => {
                        // Batch bursts without waiting for an active writer to go silent.
                        paths.insert(first);
                        thread::sleep(Duration::from_millis(150));
                        paths.extend(recv.try_iter());
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                let mut retrying = false;
                if Instant::now() >= probe {
                    if std::mem::take(&mut retry_cursor) {
                        retrying = true;
                        paths.extend(
                            roots
                                .iter()
                                .filter(|(kind, _)| *kind == HarnessKind::Cursor)
                                .map(|(_, root)| root.clone()),
                        );
                    }
                    probe = Instant::now() + interval;
                    {
                        let Some(handle) = handle.upgrade() else {
                            return;
                        };
                        let Ok(mut watcher) = handle.lock() else {
                            return;
                        };
                        for (_, root) in &roots {
                            let current = root_id(root);
                            if attached.get(root).copied() == current {
                                continue;
                            }
                            if attached.remove(root).is_some() {
                                let _ = watcher.unwatch(root);
                            }
                            if let Some(id) = current {
                                if watcher.watch(root, RecursiveMode::Recursive).is_ok() {
                                    attached.insert(root.clone(), id);
                                    // Discover files written before registration.
                                    paths.insert(root.clone());
                                }
                            }
                        }
                    }
                    for (path, stamp) in &databases {
                        if Stamp::read(path).is_ok_and(|current| current != *stamp) {
                            paths.insert(path.clone());
                        }
                    }
                    let Ok(store) = writer.lock() else { return };
                    if let Ok(recent) = recent_appends(&store) {
                        paths.extend(recent);
                    }
                }
                for adapter in &adapters {
                    if !roots.iter().any(|(kind, root)| {
                        *kind == adapter.harness() && paths.iter().any(|p| p.starts_with(root))
                    }) {
                        continue;
                    }
                    let Ok(pairs) = crate::sync::cursor_pairs(&writer, adapter.as_ref()) else {
                        continue;
                    };
                    let Ok(files) = adapter.discover() else {
                        continue;
                    };
                    if adapter.harness() == HarnessKind::Cursor {
                        let current = cursor_databases(adapter.as_ref(), &files);
                        paths.extend(
                            current
                                .iter()
                                .filter(|(p, s)| databases.get(*p) != Some(*s))
                                .map(|(p, _)| p.clone()),
                        );
                        databases = current;
                    }
                    let files = files
                        .into_iter()
                        .filter(|file| {
                            let changed =
                                |p: &std::path::Path| p.ancestors().any(|a| paths.contains(a));
                            changed(file)
                                || adapter.snapshot_inputs(file).iter().any(|p| changed(p))
                        })
                        .collect();
                    let mut report = Default::default();
                    let result = crate::sync::sync_paths(
                        &writer,
                        adapter.as_ref(),
                        files,
                        &pairs,
                        false,
                        &mut report,
                        &mut updated,
                    );
                    // A concurrent scan may have committed another snapshot
                    // after discovery. Retry even if no file changes again: until
                    // a conflict clears, but only once for an error that may stay.
                    if adapter.harness() == HarnessKind::Cursor
                        && (report
                            .errors
                            .iter()
                            .any(|e| e.ends_with("retry on next sync"))
                            || !retrying && (result.is_err() || !report.errors.is_empty()))
                    {
                        retry_cursor = true;
                    }
                    if let Err(err) = result {
                        eprintln!("Live session update failed: {err}");
                    }
                }
            }
        })?;
    Ok(watcher)
}

#[test]
fn failed_initial_root_does_not_block_other_watches() -> Result<()> {
    let bad = tempfile::tempdir()?;
    let good = tempfile::tempdir()?;
    let roots = [
        (HarnessKind::Codex, bad.path().to_owned()),
        (HarnessKind::Pi, good.path().to_owned()),
    ];
    let attached = attach_roots(&roots, |path| {
        if path == bad.path() {
            Err(notify::Error::generic("unavailable"))
        } else {
            Ok(())
        }
    });
    assert_eq!(attached.len(), 1);
    assert_eq!(attached.get(good.path()).copied(), root_id(good.path()));
    Ok(())
}
