//! Run with cargo test --release -p stratum-core --test scale -- --ignored --nocapture
use anyhow::Result;
use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use stratum_core::Store;
use stratum_types::*;

struct Synthetic(Vec<PathBuf>);

impl HarnessAdapter for Synthetic {
    fn harness(&self) -> HarnessKind {
        HarnessKind::Codex
    }
    fn discover(&self) -> Result<Vec<PathBuf>> {
        Ok(self.0.clone())
    }
    fn parse(&self, path: &Path, _: u64, _: &[SessionSummary]) -> Result<ParseBatch> {
        let file = fs::read_to_string(path)?;
        let start = file.parse::<u32>()? * 7;
        let sessions = (start..start + 7)
            .map(|i| {
                let mut s = SessionSummary::new(self.harness(), i.to_string(), "");
                s.cwd = Some(format!("/work/repo-{}/", i % 100));
                s.model = Some(format!("model-{}", i % 3));
                s.started_at_ms = i.into();
                s.error_count = u32::from(i % 7 == 0);
                s.subagent_count = u32::from(i % 23 == 0);
                s.step_count = 1;
                let mut session = ParsedSession::new(s);
                session.events.push(TrajectoryEvent {
                    id: format!("prompt-{i}"),
                    index: 0,
                    turn_index: 0,
                    timestamp_ms: None,
                    duration_ms: None,
                    kind: EventKind::UserPrompt {
                        content: "synthetic session".into(),
                    },
                });
                session
            })
            .collect();
        Ok(ParseBatch {
            sessions,
            next_offset: file.len() as u64,
        })
    }
}

fn median(mut query: impl FnMut() -> Result<()>) -> Result<Duration> {
    let mut times = [Duration::ZERO; 11];
    for t in &mut times {
        let now = Instant::now();
        query()?;
        *t = now.elapsed();
    }
    times.sort();
    Ok(times[5])
}

#[test]
#[ignore = "disk-backed timing benchmark, run in release mode"]
fn synthetic_batch_and_queries() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let mut paths = Vec::new();
    for i in 0..2048 {
        let path = tmp.path().join(format!("{i}.jsonl"));
        fs::write(&path, i.to_string())?;
        paths.push(path);
    }
    let adapters: Vec<Box<dyn HarnessAdapter>> = vec![Box::new(Synthetic(paths))];
    let path = tmp.path().join("scale.db");
    let mut store = Store::open(&path)?;
    let observer = rusqlite::Connection::open(path)?;
    let mut batches = 0;
    let mut notified = 0;
    let mut visible = 0;
    let now = Instant::now();
    let mut last = now;
    let mut longest = Duration::ZERO;
    let report = store.discover_and_sync(&adapters, false, |_| {
        // A separate connection sees only committed files. One notification
        // per session lets us count transactions without tracing SQLite.
        if notified == visible * 7 {
            longest = longest.max(last.elapsed());
            last = Instant::now();
            let files: usize = observer
                .query_row("SELECT count(*) FROM sources", [], |r| r.get(0))
                .unwrap();
            assert!((1..=64).contains(&(files - visible)));
            visible = files;
            batches += 1;
        }
        notified += 1;
    });
    eprintln!("2,048 files / 14,336 sessions in {batches} commits: {:?}, longest interval including parsing: {longest:?}", now.elapsed());
    assert_eq!(notified, 14336);
    assert!(batches < 64);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.updated, 2048);
    let now = Instant::now();
    assert_eq!(
        store.discover_and_sync(&adapters, false, |_| {}).skipped,
        2048
    );
    eprintln!("unchanged scan: {:?}", now.elapsed());
    let projects = median(|| {
        let rows = store.list_projects(&SessionFilter::default())?;
        assert_eq!(rows.len(), 100);
        assert_eq!(rows.iter().map(|r| r.session_count).sum::<u32>(), 14336);
        Ok(())
    })?;
    eprintln!("list_projects median: {projects:?}");
    let filter = SessionFilter {
        project: Some("/work/repo-21".into()),
        model: Some("model-1".into()),
        only_roots: true,
        has_errors: Some(false),
        has_subagents: Some(false),
        ..Default::default()
    };
    let page = median(|| {
        let rows = store.list_sessions(&filter)?;
        assert!(!rows.sessions.is_empty());
        Ok(())
    })?;
    eprintln!("filtered list_sessions median: {page:?}");
    for (label, item) in [
        (
            "roots",
            SessionFilter {
                only_roots: true,
                ..Default::default()
            },
        ),
        (
            "errors",
            SessionFilter {
                has_errors: Some(true),
                ..Default::default()
            },
        ),
        (
            "parents",
            SessionFilter {
                has_subagents: Some(true),
                ..Default::default()
            },
        ),
        (
            "no children",
            SessionFilter {
                has_subagents: Some(false),
                ..Default::default()
            },
        ),
        (
            "combined",
            SessionFilter {
                source_kind: Some(SourceKind::Local),
                model: Some("model-1".into()),
                has_errors: Some(false),
                ..Default::default()
            },
        ),
    ] {
        let time = median(|| {
            assert!(!store.list_sessions(&item)?.sessions.is_empty());
            Ok(())
        })?;
        eprintln!("{label} median: {time:?}");
        assert!(time < Duration::from_millis(5), "{label}: {time:?}");
    }
    assert!(page < Duration::from_millis(5));
    assert!(projects < Duration::from_millis(5));
    Ok(())
}
