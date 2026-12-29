//! cargo test --release -p stratum-core --test perf_loop -- --ignored --nocapture
//! Set STRATUM_SYNC_FILES=64 to stress the compressed backlog (about 3 GiB disk).
//! Requires Python 3 on macOS/Linux for per-child CPU time and peak RSS.
use anyhow::Result;
use std::{
    env, fs,
    io::{BufWriter, Write},
    path::{Path, PathBuf},
    process::Command,
};
use stratum_adapters::{dsh::DeepSeekHarnessAdapter, pi::PiAdapter};
use stratum_analytics::Engine;
use stratum_core::Store;
use stratum_types::*;

const MIB: usize = 1 << 20;
const STEPS: usize = 5_400;
const DSH_NAME: &str = "session.v3.jsonl.zstd";

// Only override discovery. Never use the user's actual home directory.
struct Snapshots(u32);

fn sync_files() -> u32 {
    env::var("STRATUM_SYNC_FILES").map_or(8, |s| s.parse().expect("number of files"))
}

impl HarnessAdapter for Snapshots {
    fn harness(&self) -> HarnessKind {
        HarnessKind::DeepseekHarness
    }
    fn discover(&self) -> Result<Vec<PathBuf>> {
        Ok((0..self.0)
            .map(|i| PathBuf::from(i.to_string()).join(DSH_NAME))
            .collect())
    }
    fn parse(&self, path: &Path, offset: u64, previous: &[SessionSummary]) -> Result<ParseBatch> {
        DeepSeekHarnessAdapter.parse(path, offset, previous)
    }
}

fn logs(root: &Path) -> Result<()> {
    let mut pi = BufWriter::new(fs::File::create(root.join("giant.jsonl"))?);
    writeln!(pi, r#"{{"type":"session","id":"giant","version":3}}"#)?;
    let mut dsh = zstd::Encoder::new(fs::File::create(root.join(DSH_NAME))?, 1)?;
    writeln!(
        dsh,
        r#"{{"type":"session","data":{{"id":"giant","version":3}}}}"#
    )?;
    let large = "x".repeat(2 * MIB);
    let small = "result  ".repeat(1024);
    for i in 0..STEPS {
        let text = if i % 900 == 0 { &large } else { &small };
        writeln!(
            pi,
            r#"{{"type":"message","message":{{"role":"toolResult","toolCallId":"{i}","content":"{text}"}}}}"#
        )?;
        writeln!(
            dsh,
            r#"{{"type":"tool/result","data":{{"callId":"{i}","output":"{text}"}}}}"#
        )?;
    }
    pi.flush()?;
    dsh.finish()?;
    for path in Snapshots(sync_files()).discover()? {
        let dir = path.parent().unwrap();
        fs::create_dir(root.join(dir))?;
        let mut out = zstd::Encoder::new(fs::File::create(root.join(&path))?, 1)?;
        writeln!(
            out,
            r#"{{"type":"session","data":{{"id":"{}","version":3}}}}"#,
            dir.display()
        )?;
        for i in 0..4 {
            writeln!(
                out,
                r#"{{"type":"tool/result","data":{{"callId":"{i}","output":"{large}"}}}}"#
            )?;
        }
        out.finish()?;
    }
    Ok(())
}

fn session(i: u32, steps: u32) -> ParsedSession {
    let mut s = SessionSummary::new(HarnessKind::Codex, i.to_string(), "synthetic");
    s.started_at_ms = i.into();
    s.step_count = steps;
    s.model = Some(format!("model-{}", i % 4));
    let mut parsed = ParsedSession::new(s);
    for index in 0..steps {
        let kind = match index % 3 {
            0 => EventKind::UserPrompt {
                content: format!("Inspect parser module {} and fix failing tests", i % 20),
            },
            1 => EventKind::Reasoning {
                content: "Check parser invariants and malformed inputs. ".repeat(16),
                phase: None,
                summary: None,
                token_count: None,
            },
            _ => EventKind::AssistantOutput {
                content: "Added coverage for the parser. ".repeat(24),
            },
        };
        parsed.events.push(TrajectoryEvent {
            id: format!("{i}-{index}"),
            index,
            turn_index: index / 3,
            timestamp_ms: None,
            duration_ms: None,
            kind,
        });
    }
    parsed
}

fn build_index() -> Result<()> {
    let mut store = Store::open("index.db")?;
    for start in (0..10_000).step_by(100) {
        let batch: Vec<_> = (start..start + 100)
            .map(|i| session(i, if i < 9_000 { 1 } else { 96 }))
            .collect();
        store.upsert_sessions(&batch)?;
    }
    Ok(())
}

fn payload_db(root: &Path) -> Result<()> {
    let path = root.join("payloads.db");
    let mut store = Store::open(&path)?;
    for i in 0..48 {
        let mut s = session(i, 16);
        for index in 0..16 {
            s.payloads.push(EventFullPayload {
                session_id: s.summary.id.clone(),
                event_index: index,
                raw: Some(serde_json::Value::String("x".repeat(MIB))),
                ..Default::default()
            });
        }
        store.upsert_sessions(&[s])?;
    }
    drop(store);
    let bytes = fs::metadata(path)?.len();
    assert!(bytes > 700 * MIB as u64);
    eprintln!("reader database: {bytes} bytes");
    Ok(())
}

fn measure(case: &str) -> Result<()> {
    match case {
        "pi" | "dsh" => {
            let batch = if case == "pi" {
                let path = Path::new("giant.jsonl");
                let batch = PiAdapter.parse(path, 0, &[])?;
                assert_eq!(batch.next_offset, fs::metadata(path)?.len());
                batch
            } else {
                DeepSeekHarnessAdapter.parse(Path::new(DSH_NAME), 0, &[])?
            };
            let s = &batch.sessions[0];
            assert_eq!(s.events.len(), STEPS);
            assert_eq!(s.payloads[0].output.as_ref().unwrap().len(), 2 * MIB);
        }
        "sync" => {
            let mut store = Store::open("sync.db")?;
            let count = sync_files();
            let report = store.discover_and_sync(&[Box::new(Snapshots(count))], true, |_| {});
            assert!(report.errors.is_empty(), "{:?}", report.errors);
            assert_eq!(report.updated, count);
            assert_eq!(
                store.list_sessions(&Default::default())?.total,
                u64::from(count)
            );
        }
        "index" => {
            build_index()?;
            eprintln!(
                "session database: {} bytes",
                fs::metadata("index.db")?.len()
            );
        }
        "detail" => {
            for i in 9990..10_000 {
                let reader = Store::open_reader("index.db")?;
                let detail = reader.get_session_detail(&format!("codex:{i}"), &Engine)?;
                assert_eq!(detail.events.len(), 96);
                assert!(!detail.insights.similar_sessions.is_empty());
            }
        }
        "cohort" => {
            let reader = Store::open_reader("index.db")?;
            let cohort = reader.cohort(&Default::default(), &Engine)?;
            assert_eq!(cohort.session_count, 10_000);
            assert!(!cohort.clusters.is_empty());
        }
        "readers" => {
            // Keep eight snapshots alive while each fetches a disjoint 96 MiB.
            let readers: Vec<_> = (0..8)
                .map(|_| Store::open_reader("payloads.db"))
                .collect::<Result<_>>()?;
            for (i, reader) in readers.iter().enumerate() {
                for j in i * 6..i * 6 + 6 {
                    for k in 0..16 {
                        let p = reader.get_event_full_payload(&format!("codex:{j}"), k)?;
                        assert_eq!(p.raw.unwrap().as_str().unwrap().len(), MIB);
                    }
                }
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}

#[test]
#[ignore = "release CPU/RSS benchmark, needs Python 3 and ~2 GiB free disk"]
fn perf_loop() -> Result<()> {
    if let Ok(case) = env::var("STRATUM_PERF_CASE") {
        return measure(&case);
    }

    let dir = tempfile::tempdir()?;
    logs(dir.path())?;
    payload_db(dir.path())?;
    // Launch a fresh process per workload. RUSAGE_CHILDREN excludes the Python
    // runner and fixture creation. Each runner has exactly one child.
    for case in ["pi", "dsh", "sync", "index", "detail", "cohort", "readers"] {
        let status = Command::new("python3")
            .current_dir(dir.path())
            .env("STRATUM_PERF_CASE", case)
            .args([
                "-c",
                r#"
import resource, subprocess, sys
subprocess.run([sys.argv[1], '--ignored', '--nocapture'], check=True)
r = resource.getrusage(resource.RUSAGE_CHILDREN)
rss = r.ru_maxrss * (1 if sys.platform == 'darwin' else 1024)
print(f'{sys.argv[2]}: cpu_ms={(r.ru_utime + r.ru_stime)*1000:.3f} peak_rss_bytes={rss}')
"#,
            ])
            .arg(env::current_exe()?)
            .arg(case)
            .status()?;
        anyhow::ensure!(status.success(), "benchmark failed: {case}");
    }
    Ok(())
}
