import { type MockSession, TrajectoryBuilder } from "./builder";

const MIN = 60_000;
const REPO = "/Users/dev/src/tracekit";

const CARGO_FAIL = `   Compiling tracekit-reader v0.4.2 (${REPO}/crates/reader)
    Finished \`test\` profile [unoptimized + debuginfo] target(s) in 6.18s
     Running unittests src/lib.rs (target/debug/deps/tracekit_reader-5e0c1b7a2f)

running 14 tests
test cursor::tests::resumes_at_newline ... ok
test cursor::tests::resumes_mid_record ... ok
test zstd::tests::single_frame ... ok
test zstd::tests::truncated_tail_is_not_an_error ... ok
test zstd::tests::appended_frames ... FAILED
test zstd::tests::skippable_frame ... ok

failures:

---- zstd::tests::appended_frames stdout ----
thread 'zstd::tests::appended_frames' panicked at crates/reader/src/zstd.rs:142:9:
assertion \`left == right\` failed: second frame was dropped
  left: 128
 right: 256
note: run with \`RUST_BACKTRACE=1\` environment variable to display a backtrace

test result: FAILED. 13 passed; 1 failed; 0 ignored; finished in 0.21s

error: test failed, to rerun pass \`-p tracekit-reader --lib\``;

const CARGO_OK = `   Compiling tracekit-reader v0.4.2 (${REPO}/crates/reader)
    Finished \`test\` profile [unoptimized + debuginfo] target(s) in 5.02s
     Running unittests src/lib.rs

running 16 tests
test cursor::tests::resumes_at_newline ... ok
test cursor::tests::resumes_mid_record ... ok
test zstd::tests::appended_frames ... ok
test zstd::tests::append_during_read ... ok
test zstd::tests::single_frame ... ok
test zstd::tests::skippable_frame ... ok

test result: ok. 16 passed; 0 failed; 0 ignored; finished in 0.24s`;

const ZSTD_DIFF = `--- a/crates/reader/src/zstd.rs
+++ b/crates/reader/src/zstd.rs
@@ -31,18 +31,27 @@ impl FrameReader {
     pub fn read_from(&mut self, offset: u64) -> io::Result<Vec<u8>> {
         self.file.seek(SeekFrom::Start(offset))?;
-        let mut decoder = Decoder::new(&mut self.file)?.single_frame();
         let mut out = Vec::new();
-        decoder.read_to_end(&mut out)?;
-        self.offset = self.file.stream_position()?;
+        let mut input = BufReader::new(&mut self.file);
+        loop {
+            if input.fill_buf()?.is_empty() {
+                break;
+            }
+            let before = input.stream_position()?;
+            let mut frame = Decoder::with_buffer(&mut input)?.single_frame();
+            match frame.read_to_end(&mut out) {
+                Ok(_) => self.offset = before,
+                Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
+                Err(e) => return Err(e),
+            }
+        }
         Ok(out)
     }
 }`;

const OFFSET_DIFF = `--- a/crates/reader/src/zstd.rs
+++ b/crates/reader/src/zstd.rs
@@ -40,9 +40,13 @@ impl FrameReader {
             let before = input.stream_position()?;
+            let committed = out.len();
             let mut frame = Decoder::with_buffer(&mut input)?.single_frame();
             match frame.read_to_end(&mut out) {
-                Ok(_) => self.offset = before,
-                Err(e) if e.kind() == ErrorKind::UnexpectedEof => break,
+                Ok(_) => self.offset = input.stream_position()?,
+                Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
+                    out.truncate(committed);
+                    self.offset = before;
+                    break;
+                }
                 Err(e) => return Err(e),
             }`;

export function scenarios(now: number): MockSession[] {
  return [...crossHarness(now), ...reasoningRun(now), liveRun(now), loopRun(now), sweRun(now), longRun(now)];
}

/** Codex → headless Claude Code (exact) → native subagent, plus a heuristic link to DeepSeek Harness. */
function crossHarness(now: number): MockSession[] {
  const start = now - 96 * MIN;
  const ids = {
    codex: "codex:019a7c42-5be1-7d03-9f10-c6e2d18ba8f2",
    claude: "claude:7e3b1f60-2c94-4d1e-8a57-0b6df29391c0",
    agent: "claude:agent-a41c97e2",
    dsh: "dsh:session-20261229-5d20e7",
  };

  const codex = new TrajectoryBuilder({
    id: ids.codex,
    harness: "codex",
    title: "Fix dropped records when a zstd log gains a second frame",
    cwd: REPO,
    git_branch: "fix/zstd-frames",
    model: "gpt-6.3-astra",
    provider: "openai",
    started_at_ms: start,
    tags: ["cross_harness_parent"],
    source_path: "/Users/dev/.codex/sessions/2026/12/29/rollout-019a7c42.jsonl",
  })
    .user(
      "Live sessions stop updating after the first flush when the log is zstd-compressed. Find out why, fix it, and get an independent review from Claude Code before you finish.",
    )
    .think(
      "orient",
      "The symptom is specific: the first flush shows up, later ones do not. That points at the incremental reader rather than the file watcher, because the watcher does not know about compression. I'll look at how the reader resumes and what it treats as the end of a stream.",
      6.4,
    )
    .search("single_frame|Decoder::new", "crates/", "crates/reader/src/zstd.rs:33:        let mut decoder = Decoder::new(&mut self.file)?.single_frame();\ncrates/reader/src/import.rs:88:    let decoder = zstd::Decoder::new(file)?;")
    .read("crates/reader/src/zstd.rs", "1-96", "use std::io::{self, Read, Seek, SeekFrom};\nuse zstd::stream::read::Decoder;\n\npub struct FrameReader {\n    file: File,\n    offset: u64,\n}")
    .read("crates/reader/src/cursor.rs", "1-140", "/// Byte position up to which a log has been indexed.\npub struct Cursor {\n    pub mtime: i64,\n    pub len: u64,\n    pub offset: u64,\n}")
    .read("crates/watch/src/lib.rs", "40-118", "fn on_modify(&self, path: &Path) -> Result<()> {\n    let cursor = self.index.cursor(path)?;\n    let bytes = self.reader(path)?.read_from(cursor.offset)?;")
    .think(
      "hypothesize",
      "`FrameReader::read_from` builds its decoder with `.single_frame()`. A writer that flushes by closing the frame produces a file of concatenated frames, so everything after frame one is ignored.\n\nThere is a second problem hiding behind it. The reader stores `self.file.stream_position()` as the new offset, but the decoder has its own input buffer and reads ahead. If the file is larger than that buffer the offset lands somewhere inside frame two, and the next resume would start on garbage. Fixing only the first issue would turn silent loss into a decode error.\n\nI should write the failing test first so both behaviours are pinned.",
      14.8,
    )
    .edit(
      "crates/reader/src/zstd.rs",
      `--- a/crates/reader/src/zstd.rs
+++ b/crates/reader/src/zstd.rs
@@ -128,4 +128,17 @@ mod tests {
+    #[test]
+    fn appended_frames() {
+        let mut log = TempLog::new();
+        log.append_frame(&[b'a'; 128]);
+        log.append_frame(&[b'b'; 128]);
+        let bytes = log.reader().read_from(0).unwrap();
+        assert_eq!(bytes.len(), 256, "second frame was dropped");
+    }
 }`,
    )
    .run("cargo test -p tracekit-reader --lib", CARGO_FAIL, 11.6, 101)
    .think(
      "plan",
      "Confirmed: 128 of 256 bytes. The fix is to loop over frames on one shared `BufReader`, so that read-ahead is owned by us and not by the decoder, and to record an offset only at a frame boundary. A truncated last frame is normal while the writer is active and must leave the offset where the frame began.",
      7.9,
    )
    .edit("crates/reader/src/zstd.rs", ZSTD_DIFF)
    .run("cargo test -p tracekit-reader --lib", CARGO_OK.replace("16 tests", "15 tests").replace("16 passed", "15 passed").replace("test zstd::tests::append_during_read ... ok\n", ""), 9.3)
    .think(
      "verify",
      "Tests pass, but I wrote both the test and the fix, so they share my assumptions about where the offset should land. This is the point to get the independent review that was asked for. I'll run Claude Code headless with JSON output so its session ID is captured, and limit it to reading.",
      5.2,
    );

  const claudeStart = codex.now + 1400;
  codex
    .tool("shell", "exec_command", {
      command: `claude -p "Review the uncommitted diff in crates/reader for correctness. Focus on offset handling when a frame is truncated. Do not edit files." --output-format json --permission-mode plan`,
      hint: { harness: "claude_code", cwd: REPO, native_id: "7e3b1f60-2c94-4d1e-8a57-0b6df29391c0" },
      sec: 101,
      out: JSON.stringify(
        {
          type: "result",
          subtype: "success",
          session_id: "7e3b1f60-2c94-4d1e-8a57-0b6df29391c0",
          num_turns: 9,
          result:
            "One blocking issue. In read_from, `self.offset = before` runs on success, so the offset points to the start of the frame that was just decoded. The next resume decodes it again and duplicates its records. It should be the position after the frame. On UnexpectedEof, partially decoded bytes also stay in `out`.",
        },
        null,
        2,
      ),
    })
    .link(ids.claude, "cross_harness_headless", 1, "session_id in the command's JSON output matches this Claude Code session")
    .think(
      "backtrack",
      "The review is right, and my test could not have caught it: I only read once from offset 0. On success I store `before`, which is the start of the frame I just consumed, so every resume would replay the last frame. That trades dropped records for duplicated ones.\n\nThe partial output on `UnexpectedEof` is a real bug too. Half a frame would be handed to the JSONL splitter, then handed over again once the frame completes.",
      9.7,
    )
    .edit("crates/reader/src/zstd.rs", OFFSET_DIFF)
    .edit(
      "crates/reader/src/zstd.rs",
      `--- a/crates/reader/src/zstd.rs
+++ b/crates/reader/src/zstd.rs
@@ -141,4 +141,19 @@ mod tests {
+    #[test]
+    fn append_during_read() {
+        let mut log = TempLog::new();
+        log.append_frame(b"one\\n");
+        log.append_truncated_frame(b"two\\n");
+        let mut reader = log.reader();
+        assert_eq!(reader.read_from(0).unwrap(), b"one\\n");
+        log.complete_frame();
+        assert_eq!(reader.resume().unwrap(), b"two\\n");
+        assert!(reader.resume().unwrap().is_empty());
+    }
 }`,
    )
    .run("cargo test -p tracekit-reader --lib", CARGO_OK, 8.8);

  const dshStart = codex.now + 9_200;
  codex
    .think(
      "verify",
      "Both cases are covered now. One question is outside this crate: whether any harness writes frames without a content checksum, in which case a torn write could decode as valid. DeepSeek Harness is the only one here that writes zstd, so I'll ask it to check its own logs.",
      6.1,
    )
    .tool("shell", "exec_command", {
      command: `cd ${REPO} && dsh --profile headless "Check whether the session.v3 logs under fixtures/dsh set the zstd content checksum flag. Answer with the frame header bytes."`,
      hint: { harness: "deepseek_harness", cwd: REPO },
      sec: 21,
      out: "All 6 fixture files set Content_Checksum_flag (frame header descriptor 0x24, bit 2 = 1). A torn write fails the checksum and is reported as a decode error, not as valid data.",
    })
    .link(ids.dsh, "cross_harness_headless", 0.86, "dsh started 0.8s after the command in the same directory; no session ID in the output")
    .run("cargo clippy --workspace -- -D warnings", "    Checking tracekit-reader v0.4.2\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 4.40s", 4.6)
    .think("conclude", "Checksums are on, so torn frames surface as errors. Tests and clippy are clean. The change stays inside one function plus two tests.", 3.1)
    .say(
      "Live zstd sessions update again. The reader stopped after the first frame; it now reads every complete frame and resumes at the exact boundary.\n\nClaude Code's review caught a bug in my first version that would have duplicated the last frame on every resume. That is fixed and covered by `append_during_read`.",
    );

  const claude = new TrajectoryBuilder({
    id: ids.claude,
    harness: "claude_code",
    title: "Review the uncommitted diff in crates/reader for correctness",
    cwd: REPO,
    git_branch: "fix/zstd-frames",
    model: "claude-opus-5-6",
    provider: "anthropic",
    started_at_ms: claudeStart,
    parent_session_id: ids.codex,
    tags: ["cross_harness_child"],
    source_path: "/Users/dev/.claude/projects/-Users-dev-src-tracekit/7e3b1f60.jsonl",
  })
    .user("Review the uncommitted diff in crates/reader for correctness. Focus on offset handling when a frame is truncated. Do not edit files.")
    .run("git diff --stat && git diff crates/reader", ZSTD_DIFF, 0.3)
    .think(
      "orient",
      "The change replaces a single-frame decode with a loop. The invariant I need to check is what `self.offset` means after each exit path: success, truncated tail, hard error. I'll trace each one instead of reading for style.",
      8.3,
    )
    .read("crates/reader/src/zstd.rs", "24-70")
    .read("crates/index/src/scan.rs", "102-176")
    .think(
      "hypothesize",
      "On success the loop assigns `self.offset = before`. `before` was taken ahead of decoding, so it is the start of the frame just read. After the final frame the stored offset is therefore one frame behind.\n\nThe caller in `scan.rs` appends whatever `read_from` returns without deduplicating. If that is right, each resume replays the last frame. I want a second pair of eyes on the callers, since the severity depends on whether anything downstream deduplicates.",
      17.5,
    );
  const agentStart = claude.now + 300;
  claude
    .tool("subagent", "Agent", {
      args: { description: "Check callers of read_from", subagent_type: "Explore", prompt: "Find every caller of FrameReader::read_from and report whether duplicate records are filtered before insert." },
      hint: { harness: "claude_code", cwd: REPO },
      sec: 52,
      out: "Two callers. Neither deduplicates: scan.rs:131 inserts with INSERT INTO, watch/lib.rs:74 appends to the live buffer.",
    })
    .link(ids.agent, "native_subagent", 1, "agentId recorded in the subagent log")
    .run("cargo test -p tracekit-reader appended_frames -- --nocapture", CARGO_OK.split("\n").slice(-3).join("\n"), 7.2)
    .think(
      "conclude",
      "Neither caller filters duplicates, so this corrupts the index and not only the live view. That makes it blocking. The partial-output issue on `UnexpectedEof` is separate, and also reachable whenever the writer is mid-flush.",
      9.4,
    )
    .say(
      "One blocking issue. In `read_from`, `self.offset = before` runs on success, so the offset points to the start of the frame that was just decoded. The next resume decodes it again and duplicates its records. It should be the position after the frame. On `UnexpectedEof`, partially decoded bytes also stay in `out`.",
    );

  const agent = new TrajectoryBuilder({
    id: ids.agent,
    harness: "claude_code",
    title: "Check callers of read_from",
    cwd: REPO,
    model: "claude-haiku-5-5",
    provider: "anthropic",
    started_at_ms: agentStart,
    parent_session_id: ids.claude,
    source_path: "/Users/dev/.claude/projects/-Users-dev-src-tracekit/7e3b1f60/subagents/agent-a41c97e2.jsonl",
  })
    .user("Find every caller of FrameReader::read_from and report whether duplicate records are filtered before insert.")
    .search("read_from\\(", "crates/", "crates/index/src/scan.rs:131\ncrates/watch/src/lib.rs:74\ncrates/reader/src/zstd.rs:148")
    .read("crates/index/src/scan.rs", "110-160")
    .read("crates/watch/src/lib.rs", "60-96")
    .search("INSERT (OR|INTO)", "crates/index/", "crates/index/src/store.rs:58: INSERT INTO events (session_id, idx, body) VALUES (?1, ?2, ?3)")
    .think(
      "verify",
      "The insert has no `OR IGNORE`, and `idx` is assigned from a running counter rather than from the log, so a replayed record gets a fresh index and no uniqueness constraint would fire.",
      31,
    )
    .say("Two callers. Neither deduplicates: `scan.rs:131` inserts with `INSERT INTO`, `watch/lib.rs:74` appends to the live buffer.");

  const dsh = new TrajectoryBuilder({
    id: ids.dsh,
    harness: "deepseek_harness",
    title: "Check zstd content checksum flag in session.v3 fixtures",
    cwd: REPO,
    model: "deepseek-v4",
    provider: "deepseek",
    started_at_ms: dshStart,
    parent_session_id: ids.codex,
    tags: ["cross_harness_child"],
    source_path: "/Users/dev/.dsh/sessions/tracekit/session-20261229-5d20e7/session.v3.jsonl.zstd",
  })
    .user("Check whether the session.v3 logs under fixtures/dsh set the zstd content checksum flag. Answer with the frame header bytes.")
    .think(
      "plan",
      "The zstd frame starts with magic 28 B5 2F FD, followed by the Frame_Header_Descriptor. Content_Checksum_flag is bit 2 of that byte. Reading five bytes per file is enough; there is no need to decode anything.",
      11,
    )
    .run("for f in fixtures/dsh/*.zstd; do xxd -l 5 -p $f; done", "28b52ffd24\n28b52ffd24\n28b52ffd24\n28b52ffd24\n28b52ffd24\n28b52ffd24", 0.2)
    .think("conclude", "0x24 is 0010 0100. Bit 2 is set, bit 5 is Single_Segment. All six agree.", 6)
    .say("All 6 fixture files set Content_Checksum_flag (frame header descriptor 0x24, bit 2 = 1).");

  return [codex, claude, agent, dsh].map((b) => b.build());
}

/** Reasoning-heavy DeepSeek Harness run with a wrong turn and a forked subagent. */
function reasoningRun(now: number): MockSession[] {
  const cwd = "/Users/dev/src/ranker";
  const parentId = "dsh:session-20261229-1b9f04";
  const forkId = "dsh:session-20261229-1b9f04-f1";
  const main = new TrajectoryBuilder({
    id: parentId,
    harness: "deepseek_harness",
    title: "Explain why recall drops at exactly 512 tokens",
    cwd,
    git_branch: "main",
    model: "deepseek-v4",
    provider: "deepseek",
    started_at_ms: now - 205 * MIN,
    source_path: "/Users/dev/.dsh/sessions/ranker/session-20261229-1b9f04/session.v3.jsonl.zstd",
  })
    .user("Recall@10 is flat up to 512-token queries, then falls from 0.81 to 0.64. The model supports 2048. Find the cause before changing anything.")
    .think(
      "orient",
      "A cliff at a power of two is almost never a property of the model. Gradual degradation would suggest the encoder was trained on short text. A step at exactly 512 suggests something is truncating, padding or bucketing at that size.\n\nCandidates, from cheapest to check:\n1. The tokenizer's `max_length` default.\n2. A batch bucket boundary, where longer queries go down a different path.\n3. Position embeddings interpolated beyond a trained range.\n4. The evaluation set itself: queries over 512 tokens may simply be harder.\n\nThe fourth one matters most, because it would mean there is no bug. I should rule it out first.",
      41,
      1890,
    )
    .run("python tools/recall_by_length.py --bins 256,384,512,513,640,1024 --control bm25", "bin        n    dense   bm25\n<=256   1204    0.812  0.611\n<=384    655    0.809  0.608\n<=512    410    0.811  0.615\n=513      38    0.642  0.612\n<=640    377    0.640  0.609\n<=1024   298    0.637  0.604", 38)
    .think(
      "verify",
      "BM25 is flat across the same bins, so long queries are not intrinsically harder. And the 513 bin already sits at the lower plateau. One extra token costs 0.17 recall. That rules out both gradual effects and dataset difficulty.\n\nIt also argues against plain truncation. Losing one token out of 513 should change almost nothing. Whatever happens at 513 changes the representation of the whole query.",
      33,
      1420,
    )
    .search("512", "src/", "src/encode/batch.py:41:BUCKETS = (64, 128, 256, 512, 2048)\nsrc/encode/pool.py:19:    # mask is (batch, 512) for short inputs\nsrc/index/build.py:77:CHUNK = 512")
    .read("src/encode/batch.py", "30-94")
    .read("src/encode/pool.py", "1-58")
    .read("src/index/build.py", "60-120")
    .think(
      "hypothesize",
      "There is a bucket edge at 512, and the next bucket is 2048. So a 513-token query is padded with 1535 pad tokens. If the mask were ignored anywhere, a 513-token query would be 75% padding, and a mean pool would be dominated by it. That fits the step shape exactly.\n\nPrediction: with bucket padding disabled, recall at 513 should return to 0.81. If it does not, the mask is not the problem.",
      27,
      1105,
    )
    .run("python tools/recall_by_length.py --bins 512,513 --no-bucket-padding", "bin        n    dense\n<=512    410    0.811\n=513      38    0.644", 21)
    .think(
      "backtrack",
      "Prediction failed. Without padding, 513 is still at 0.644, so the pooling mask is fine and my explanation is wrong. I was drawn to it because it explained the shape, but the shape only says that something switches at 512.\n\nWhat else switches? I assumed the query side. The index is built with `CHUNK = 512`, which concerns documents, and the query path should not touch it. Unless queries over the chunk size are chunked too, and then combined. A combined vector would differ as a whole, which is what the 513 bin shows.\n\nI'll check who imports `build.chunk`.",
      46,
      2210,
    )
    .search("from .*build import|chunk\\(", "src/", "src/query/encode.py:12:from ..index.build import chunk\nsrc/query/encode.py:37:    parts = chunk(tokens)")
    .read("src/query/encode.py", "25-61", "def encode_query(tokens):\n    parts = chunk(tokens)\n    vecs = [model.encode(p) for p in parts]\n    return np.mean(vecs, axis=0)")
    .think(
      "hypothesize",
      "There it is. `encode_query` splits at 512 and takes an unweighted mean of the parts. A 513-token query becomes a 512-token vector averaged with the vector of a single token, at equal weight. Half of the final embedding is one word.\n\nThis predicts something odd: recall should be worst just above 512 and recover as the second part gets longer. The table shows 0.642, 0.640, 0.637, which is flat. That does not match. Before I claim the cause, I need to know why. I'll fork so that one branch tests the weighting while I examine the flat plateau.",
      52,
      2470,
    )
    .tool("subagent", "subagent_fork", {
      args: { task: "Measure recall with length-weighted mean and with no chunking, bins 512/513/1024" },
      hint: { harness: "deepseek_harness", cwd },
      sec: 96,
      out: "no chunking: 0.812 / 0.810 / 0.808. length-weighted: 0.812 / 0.809 / 0.744.",
    })
    .link(forkId, "fork", 1, "child session ID returned by subagent_fork")
    .read("src/query/encode.py", "1-24", "# vectors are renormalised per part before averaging\nNORMALISE_PARTS = True")
    .think(
      "verify",
      "The fork settles the main question: with no chunking, recall is 0.81 at every length. And the header explains the plateau. Parts are normalised to unit length before averaging, so a one-token part and a 500-token part pull equally hard. The damage does not depend on the length of the second part, which is why the line is flat.\n\nBoth observations now follow from one cause.",
      29,
      1310,
    )
    .think(
      "conclude",
      "The model accepts 2048 tokens, so queries do not need chunking at all. The smallest correct change is to remove the call, not to fix the weighting. Weighting still loses 0.07 at 1024. I was asked to find the cause before changing anything, so I'll stop here and propose it.",
      12,
      540,
    )
    .say(
      "Queries over 512 tokens are split by the document chunker and their parts averaged with equal weight. For a 513-token query, half of the embedding comes from one token.\n\nCalling `model.encode(tokens)` directly in `src/query/encode.py:37` restores 0.81 at every length I measured. Nothing has been changed.",
    );

  const fork = new TrajectoryBuilder({
    id: forkId,
    harness: "deepseek_harness",
    title: "Measure recall with weighted mean and without chunking",
    cwd,
    model: "deepseek-v4",
    provider: "deepseek",
    started_at_ms: now - 205 * MIN + 291_000,
    parent_session_id: parentId,
    source_path: "/Users/dev/.dsh/sessions/ranker/session-20261229-1b9f04-f1/session.v3.jsonl.zstd",
  })
    .user("Measure recall with length-weighted mean and with no chunking, bins 512/513/1024")
    .think("plan", "Two variants, three bins. I can monkeypatch `chunk` from the evaluation script so the working tree stays clean.", 9, 310)
    .run("python tools/recall_by_length.py --bins 512,513,1024 --patch weighted", "bin        n    dense\n<=512    410    0.812\n=513      38    0.809\n<=1024   298    0.744", 34)
    .run("python tools/recall_by_length.py --bins 512,513,1024 --patch nochunk", "bin        n    dense\n<=512    410    0.812\n=513      38    0.810\n<=1024   298    0.808", 33)
    .think("conclude", "No chunking dominates at every bin. Weighting fixes the edge but still degrades with length.", 7, 240)
    .say("no chunking: 0.812 / 0.810 / 0.808. length-weighted: 0.812 / 0.809 / 0.744.");
  return [main.build(), fork.build()];
}

function liveRun(now: number): MockSession {
  return new TrajectoryBuilder({
    id: "opencode:ses_71c0e2f4aa",
    harness: "opencode",
    title: "Move billing webhooks to the outbox table",
    cwd: "/Users/dev/src/ledger",
    git_branch: "outbox",
    model: "kimi-k3.1-pro",
    provider: "moonshot",
    status: "running",
    started_at_ms: now - 4 * MIN,
    source_path: "/Users/dev/.local/share/opencode/opencode.db",
  })
    .user("Webhook deliveries are lost when the process dies between commit and send. Move them to an outbox table and keep the public API unchanged.")
    .think(
      "orient",
      "The failure window is between the database commit and the HTTP call. An outbox closes it by making the intent to send part of the same transaction. First I need to see where deliveries are created and whether they already share a transaction with the ledger write.",
      9,
    )
    .search("deliverWebhook", "src/", "src/billing/charge.ts:88\nsrc/billing/refund.ts:51\nsrc/webhooks/deliver.ts:14")
    .read("src/billing/charge.ts", "60-120")
    .read("src/billing/refund.ts", "30-74")
    .read("src/webhooks/deliver.ts", "1-66")
    .think(
      "plan",
      "Both call sites run `deliverWebhook` after `tx.commit()`. I can keep that function's signature and have it insert a row when it is given a transaction. A worker then drains the table with `FOR UPDATE SKIP LOCKED`, so several processes can run it safely.",
      13,
    )
    .tool("file_edit", "write", {
      path: "migrations/0042_webhook_outbox.sql",
      diff: `--- /dev/null
+++ b/migrations/0042_webhook_outbox.sql
@@ -0,0 +1,9 @@
+CREATE TABLE webhook_outbox (
+  id          bigserial PRIMARY KEY,
+  endpoint    text        NOT NULL,
+  payload     jsonb       NOT NULL,
+  attempts    int         NOT NULL DEFAULT 0,
+  deliver_at  timestamptz NOT NULL DEFAULT now(),
+  sent_at     timestamptz
+);
+CREATE INDEX ON webhook_outbox (deliver_at) WHERE sent_at IS NULL;`,
      sec: 0.1,
    })
    .run("pnpm db:migrate", "Applying 0042_webhook_outbox.sql\nDone in 0.4s", 2.1)
    .build();
}

/** Steps the browser preview appends to the running session, one per tick. */
export const liveSteps: ((b: TrajectoryBuilder) => void)[] = [
  (b) => b.think("act", "The migration is in. Next is the insert path: `deliverWebhook(event, tx)` writes a row when `tx` is present, and falls back to a direct send for callers outside a transaction.", 7),
  (b) =>
    b.edit(
      "src/webhooks/deliver.ts",
      `--- a/src/webhooks/deliver.ts
+++ b/src/webhooks/deliver.ts
@@ -14,6 +14,10 @@
-export async function deliverWebhook(event: WebhookEvent) {
+export async function deliverWebhook(event: WebhookEvent, tx?: Transaction) {
+  if (tx) {
+    await tx.insert("webhook_outbox", { endpoint: event.endpoint, payload: event.body });
+    return;
+  }
   await send(event);
 }`,
    ),
  (b) => b.run("pnpm tsc --noEmit", "", 3.4),
  (b) => b.think("verify", "Types are clean. The case that matters is a crash after commit, so the test should kill the worker between commit and send, restart it, and expect exactly one delivery.", 8),
  (b) => b.run("pnpm vitest run webhooks", " ✓ webhooks/outbox.test.ts (3 tests) 412ms\n\n Test Files  1 passed (1)\n      Tests  3 passed (3)", 4.2),
];

function loopRun(now: number): MockSession {
  const b = new TrajectoryBuilder({
    id: "pi:2026-12-28T21-14-09_b7d1",
    harness: "pi",
    title: "Get the iOS build passing in CI",
    cwd: "/Users/dev/src/fieldnotes",
    git_branch: "ci-ios",
    model: "qwen-4-coder",
    provider: "openrouter",
    status: "failed",
    started_at_ms: now - 6.4 * 60 * MIN,
    tags: ["loop_detected"],
    source_path: "/Users/dev/.pi/agent/sessions/fieldnotes/2026-12-28T21-14-09_b7d1.jsonl",
  })
    .user("CI fails on the iOS job. Make it pass.")
    .think("orient", "I'll reproduce the CI command locally and work from the first error.", 3)
    .run("xcodebuild -scheme Fieldnotes -sdk iphonesimulator build", "error: No profiles for 'com.fieldnotes.app' were found: Xcode couldn't find any iOS App Development provisioning profiles.\n** BUILD FAILED **", 44, 65)
    .think("hypothesize", "Signing should not be needed for a simulator build. Turning it off on the command line should be enough.", 4);
  for (let i = 0; i < 4; i++) {
    b.run("xcodebuild -scheme Fieldnotes -sdk iphonesimulator CODE_SIGNING_ALLOWED=NO build", "error: Multiple commands produce '/build/Fieldnotes.app/Info.plist'\n    note: Target 'Fieldnotes' has copy command from Info.plist\n    note: Target 'Fieldnotes' has process command with output Info.plist\n** BUILD FAILED **", 39 + i, 65);
    if (i < 3) b.think(i === 0 ? "act" : null, ["The build may have used stale artifacts. I'll run it again.", "Same error. It could be intermittent, so I'll retry.", "I'll try the build once more."][i]!, 2);
  }
  return b
    .state("Stopped", "Reached the limit of 4 consecutive failures")
    .build();
}

function sweRun(now: number): MockSession {
  return new TrajectoryBuilder({
    id: "mini_swe_agent:astropy__astropy-14182",
    harness: "mini_swe_agent",
    title: "Support header_rows in the RST table writer",
    cwd: "/testbed",
    model: "glm-5.5",
    provider: "zai",
    started_at_ms: now - 27 * 60 * MIN,
    resolved: true,
    reward: 1,
    source_path: "/Users/dev/runs/mini/astropy__astropy-14182.traj.json",
  })
    .user("Please support header rows in RestructuredText output. Table.write(format='ascii.rst', header_rows=['name', 'unit']) raises TypeError.")
    .think("orient", "The fixed-width writer already accepts `header_rows`. RST derives from it, so the constructor probably does not forward the argument.", 5)
    .run("sed -n 1,80p astropy/io/ascii/rst.py", "class RST(FixedWidth):\n    data_class = SimpleRSTData\n    header_class = SimpleRSTHeader\n\n    def __init__(self):\n        super().__init__(delimiter_pad=None, bookend=False)", 0.2)
    .think("plan", "Two changes: accept and forward `header_rows`, and stop assuming that the separator is at line index 1 when writing.", 6)
    .tool("file_edit", "bash", {
      path: "astropy/io/ascii/rst.py",
      diff: `--- a/astropy/io/ascii/rst.py
+++ b/astropy/io/ascii/rst.py
@@ -57,10 +57,13 @@ class RST(FixedWidth):
-    def __init__(self):
-        super().__init__(delimiter_pad=None, bookend=False)
+    def __init__(self, header_rows=None):
+        super().__init__(delimiter_pad=None, bookend=False, header_rows=header_rows)
 
     def write(self, lines):
         lines = super().write(lines)
-        lines = [lines[1]] + lines + [lines[1]]
+        idx = len(self.header.header_rows)
+        lines = [lines[idx]] + lines + [lines[idx]]
         return lines`,
      sec: 0.3,
    })
    .run("pytest astropy/io/ascii/tests/test_rst.py -q", "..........                                                               [100%]\n10 passed in 1.32s", 3.1)
    .think("verify", "Writing works. Reading a table back with two header rows needs `start_line` to move as well, so I'll test the round trip.", 5)
    .run("python -c \"from astropy.table import QTable; ...\"", "round trip ok", 1.4)
    .say("`ascii.rst` now accepts `header_rows` for writing and reading.")
    .build();
}

/** 1,200+ events, to keep the stream honest about large sessions. */
function longRun(now: number): MockSession {
  const b = new TrajectoryBuilder({
    id: "codex:019a7b90-11d7-7c52-b1a0-6f7b0e55d3a1",
    harness: "codex",
    title: "Migrate 140 components from styled-components to CSS modules",
    cwd: "/Users/dev/src/storefront",
    git_branch: "css-modules",
    model: "gpt-6.3-astra",
    provider: "openai",
    started_at_ms: now - 31 * 60 * MIN,
    source_path: "/Users/dev/.codex/sessions/2026/12/28/rollout-019a7b90.jsonl",
  }).user("Migrate every component under src/components from styled-components to CSS modules. Keep the visual snapshots identical.");
  const names = ["Button", "Card", "Dialog", "Field", "Grid", "Header", "Menu", "Price", "Rating", "Tabs"];
  for (let i = 0; i < 140; i++) {
    const name = `${names[i % 10]}${i >= 10 ? Math.floor(i / 10) : ""}`;
    const failed = i % 23 === 11;
    b.think(
      failed ? "hypothesize" : i % 4 === 0 ? "plan" : "act",
      i % 4 === 0
        ? `\`${name}\` reads the theme through props and has two variants. Variants become data attributes, and theme values map to the custom properties that were defined at the start. The hover rule depends on a parent selector, so it needs \`:global\`.`
        : `\`${name}\` has static styles only. This is a direct move.`,
      3 + (i % 7),
    )
      .read(`src/components/${name}/index.tsx`, "1-80")
      .edit(
        `src/components/${name}/index.tsx`,
        `--- a/src/components/${name}/index.tsx\n+++ b/src/components/${name}/index.tsx\n@@ -1,6 +1,6 @@\n-import styled from "styled-components";\n+import css from "./${name}.module.css";\n-const Root = styled.div\`padding: 12px;\`;\n-  return <Root>{children}</Root>;\n+  return <div className={css.root}>{children}</div>;`,
      )
      .run(
        `pnpm test:visual ${name}`,
        failed ? `1 snapshot differs\n  ${name} › hover: 214 pixels changed (threshold 0)` : "1 passed",
        4 + (i % 5) * 1.7,
        failed ? 1 : 0,
      );
  }
  return b.say("All 140 components use CSS modules and every visual snapshot matches.").build();
}
