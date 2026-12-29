# Harnesses, Datasets, and Privacy

**English** | [日本語](harnesses-and-datasets.ja.md)

Stratum discovers local session logs across six AI coding-agent harnesses on macOS, Windows, and Linux, and imports or exports Hugging Face-compatible trajectory datasets. Every adapter filters out symlinks and credential files during discovery and redacts secrets before data enters the SQLite index or an exported file.

## Home Directory and Data Root Resolution

All adapters resolve user directories through `stratum_types::home_dir()` and `stratum_adapters::data_roots(name)`:

- **Home directory (`~`)**:
  - **macOS / Linux**: `$HOME` (if set and absolute), falling back to `%USERPROFILE%`, `%HOMEDRIVE%%HOMEPATH%`, and `std::env::home_dir()`.
  - **Windows**: `%USERPROFILE%` (if set and absolute), falling back to `%HOMEDRIVE%%HOMEPATH%`, `$HOME`, and `std::env::home_dir()`.
- **Shared data roots (`<data_dir>`)** used by OpenCode and mini-swe-agent:
  - **macOS / Linux**: `$XDG_DATA_HOME/<name>` (when `$XDG_DATA_HOME` is absolute) and `~/.local/share/<name>`.
  - **Windows**: `$XDG_DATA_HOME/<name>`, `%LOCALAPPDATA%\<name>`, `%APPDATA%\<name>` (each when absolute), and `%USERPROFILE%\.local\share\<name>`.
- **Working directory normalization (`project_key` / `normalize_cwd`)**: Recorded `cwd` values may originate on a different OS than the viewing host. Stratum converts backslashes to `/`, strips Win32 verbatim prefixes (`\\?\` and case-insensitive `\\?\UNC\`), preserves root slashes (`/` and `C:/`) and UNC server/share roots (`//server/share`), and trims trailing slashes.

## Local Harness Discovery and Parsing

| Harness | Canonical ID Prefix | macOS / Linux Paths | Windows Paths | Ingestion Mode |
| --- | --- | --- | --- | --- |
| **Codex** | `codex:` | `~/.codex/sessions/**/rollout-*.jsonl`<br>`~/.codex/archived_sessions/**/rollout-*.jsonl` | `%USERPROFILE%\.codex\sessions\**\rollout-*.jsonl`<br>`%USERPROFILE%\.codex\archived_sessions\**\rollout-*.jsonl` | Append-only JSONL |
| **Claude Code** | `claude:` | `~/.claude/projects/<project>/*.jsonl`<br>`~/.claude/projects/<project>/<session>/subagents/agent-*.jsonl` | `%USERPROFILE%\.claude\projects\<project>\*.jsonl`<br>`%USERPROFILE%\.claude\projects\<project>\<session>\subagents\agent-*.jsonl` | Append-only JSONL |
| **OpenCode** | `opencode:` | `$XDG_DATA_HOME/opencode/opencode.db`<br>`~/.local/share/opencode/opencode.db`<br>`.../opencode/exports/**/*.json` | `%LOCALAPPDATA%\opencode\opencode.db`<br>`%APPDATA%\opencode\opencode.db`<br>`%USERPROFILE%\.local\share\opencode\opencode.db`<br>`...\opencode\exports\**\*.json` | Incremental SQLite WAL snapshot (`opencode.db`) + snapshot JSON (`exports`) |
| **Pi Coding Agent** | `pi:` | `~/.pi/agent/sessions/**/*.jsonl` | `%USERPROFILE%\.pi\agent\sessions\**\*.jsonl` | Append-only v3 JSONL |
| **mini-swe-agent** | `mini_swe_agent:` | `$XDG_DATA_HOME/mini-swe-agent/**/*.traj.json`<br>`~/.local/share/mini-swe-agent/**/*.traj.json`<br>`~/.mini-swe-agent/**/*.traj.json` | `%LOCALAPPDATA%\mini-swe-agent\**\*.traj.json`<br>`%APPDATA%\mini-swe-agent\**\*.traj.json`<br>`%USERPROFILE%\.local\share\mini-swe-agent\**\*.traj.json`<br>`%USERPROFILE%\.mini-swe-agent\**\*.traj.json` | Snapshot JSON |
| **DeepSeek Harness** | `dsh:` | `~/.dsh/sessions/**/session.v3.jsonl.zstd` | `%USERPROFILE%\.dsh\sessions\**\session.v3.jsonl.zstd` | Snapshot Zstd v3 JSONL |

Both initial discovery (`discover_and_sync`) and the live watcher (`watch_roots`) monitor the exact same directories.

### Adapter-Specific Details

1. **Codex (`crates/stratum-adapters/src/codex.rs`)**
   - Parses `session_meta`, `turn_context`, `response_item` (`message`, `reasoning`, `function_call`, `custom_tool_call`, `function_call_output`, `custom_tool_call_output`, `compaction`), `event_msg`, and `token_usage_record`.
   - Extracts `parent_session_id` from `source.subagent.thread_spawn.parent_thread_id`, `forked_from_id`, or `parent_thread_id`.
   - Removes `encrypted_content` and emits a compact `SystemOrState` marker for `compaction` items without indexing opaque blobs.
   - Extracts shell exit codes from structured `output.exit_code` or leading `Process exited with code` / `Exit code:` lines.

2. **Claude Code (`crates/stratum-adapters/src/claude_code.rs`)**
   - Restricts discovery strictly to two-level project transcripts (`<project>/*.jsonl`) and four-level subagent transcripts (`<project>/<session>/subagents/agent-*.jsonl`).
   - Allowlists only `user`, `assistant`, `fork-context-ref`, and `custom-title` rows; request blobs, routing credentials, session-owner rows, and attachments are never indexed.
   - For UUID-named transcripts, skips copied-history lines whose `sessionId` does not match the filename so resumed or forked logs never overwrite the original session.
   - Links subagents via `agentId`, `parentSessionId`, `toolUseResult.agentId`, and `fork-context-ref` (`parentLastUuid` matched to the spawning `Agent`/`Task` message UUID).

3. **OpenCode (`crates/stratum-adapters/src/opencode.rs`)**
   - Opens `opencode.db` read-only with `PRAGMA query_only = ON`, a 4 MiB page cache, and `mmap_size = 0`, pinning one WAL snapshot per sync.
   - Supports both `session_v2`/`session_message`/`session_part` and legacy `session`/`message`/`part` tables. When a session ID appears in both schemas, `session_v2` takes precedence and legacy rows are ignored.
   - Uses per-session `DatabaseCursor` rows (`updated_ms` + fingerprint of session metadata, schema version, native child count, and ordered message/part row IDs and update timestamps) so only modified sessions are decoded and rewritten.
   - Emits `NativeSubagent` edges for `parent_id` and `Fork` edges (with `fork_boundary` event index) for `fork_session_id`. Also parses JSON session exports in the sibling `exports/` directory.

4. **Pi Coding Agent (`crates/stratum-adapters/src/pi.rs`)**
   - Parses version 3 session JSONL (`type: "session"`, `version: 3`), deriving native IDs from the header (`sessionId` / `id`) or filename stem after `_`.
   - Maps `message` (`user`, `system`, `assistant` blocks `thinking`/`text`/`toolCall`, `toolResult`), `model_change`, `thinking_level_change`, `compaction`, `branch_summary`, `context_edit` (recorded as `SystemOrState` with label `context_edit`), `session_info` (title), and `parentSession` lineage.

5. **mini-swe-agent (`crates/stratum-adapters/src/mini_swe.rs`)**
   - Supports legacy v1 trajectories (extracts `THOUGHT:` text and ```` ```bash ```` fenced commands from assistant messages and pairs subsequent `user` observation turns as `ToolResult` events) as well as v2 / `mini-swe-agent-1.1` trajectories (native `tool_calls`, `reasoning_content`/`thinking`, token usage, `instance_cost`, `resolved`, `reward`, and `exit_status`).
   - Validates `trajectory_format` when present (`mini-swe-agent-*`).

6. **DeepSeek Harness (`crates/stratum-adapters/src/dsh.rs`)**
   - Streams Zstandard-compressed v3 JSONL (`session.v3.jsonl.zstd`), tolerating multiline JSON objects, concatenated zstd frames without intervening newlines, and incomplete trailing frames from active writers.
   - Maps `user/message`, `system/message`, `assistant/message` (including `reasoning-chunks`, `text-chunks`, and `tool-call-chunks`), `tool/call`, `tool/result`, `session/title`, `model/selection`, `session/end`, `session/error`, and approval/retry/inbox state events.
   - Emits exact `SubagentSpawn` edges when a delegation call or its result contains an explicit `childSessionId` (without misclassifying foreign shell calls such as `claude -p` or `codex exec` as DSH children).

## Hugging Face Dataset Import and Export

### Supported Import Formats

`import_dataset` (`crates/stratum-adapters/src/hf_dataset.rs`) accepts local files via drag-and-drop or newline-separated paths in the Import dialog:

- **Extensions**: `.jsonl`, `.json`, `.jsonl.gz`, `.json.gz`, `.jsonl.zst`, `.json.zst`, and `.parquet` (Snappy and Zstd compression supported).
- **Bundled sample**: Clicking **Use sample dataset** in the Import dialog loads `fixtures/hf/sample_swe_traces.jsonl` (10 SWE traces: 6 resolved, 4 unresolved, with diffs, tool errors, and subagent calls), embedded directly into the desktop binary via `include_bytes!` so it works without a repository checkout.
- **Leading `~` expansion**: A leading `~/` expands using `stratum_types::home_dir()`. Symlinks and sensitive paths are rejected.

### Accepted Row Schemas

Each row (JSONL line, JSON array element, single JSON object, or Parquet row) must contain one of the following sequence fields (either as a JSON array or a JSON-encoded string containing an array):

- `messages` (OpenAI / Anthropic chat format)
- `conversations` (ShareGPT / Hermes format)
- `history` (SWE-agent history format)
- `trajectory` (SWE / RL trajectory format)

Role and content normalization covers:
- **Roles** (`role`, `from`, or `type`): `human` -> `user`; `gpt`/`bot`/`model` -> `assistant`; `thought`/`thinking` -> `reasoning`; `function`/`function_call`/`tool_use`/`toolCall`/`action` -> `ToolCall`; `observation`/`tool_result`/`toolResult` -> `ToolResult`.
- **Reasoning fields**: `reasoning_content`, `thinking`, `thought`, or content blocks with `type: "thinking" | "reasoning"`.
- **Tool calls**: `tool_calls[]`, `function_call`, content blocks with `type: "tool_call" | "tool_use" | "toolCall" | "function_call"`, JSON-encoded ShareGPT `value`, and SWE `action` strings (normalized as `Bash` with `{"command": ...}`).
- **Session metadata**: `instance_id` / `session_id` / `id` (prefixed as `hf:<dataset_name>:<source_id>`, with `:duplicate-<N>` suffix if repeated within a batch), `model`, `reward` or `score`, `resolved` or `/info/resolved`, `repo` and `split` tags, `started_at_ms`/`timestamp_ms`/`timestamp`, and `token_usage`/`usage` (including `output_tokens_details.reasoning_tokens`, `prompt_tokens_details.cached_tokens`, `cost.total`, and `/info/model_stats/instance_cost`).

### Export Format

`export_dataset` writes one JSON object per selected session as Hugging Face-compatible JSONL (default destination in UI: `~/Downloads/trajectories.jsonl`). Before writing, Stratum loads lazy `EventFullPayload` rows from SQLite and reconstructs full unclipped text for prompts, reasoning, assistant outputs, tool arguments, tool outputs, and diffs.

Each exported line has the following top-level shape:

```json
{
  "session_id": "codex:example-id",
  "instance_id": "example-id",
  "harness": "codex",
  "dataset_name": null,
  "model": "example-model",
  "token_usage": {
    "input_tokens": 1200,
    "output_tokens": 450,
    "reasoning_tokens": 200,
    "cached_tokens": 800,
    "cost_usd": null
  },
  "reward": null,
  "resolved": null,
  "messages": [
    { "role": "user", "content": "..." },
    {
      "role": "assistant",
      "content": "...",
      "reasoning_content": "...",
      "tool_calls": [
        { "id": "call-1", "type": "function", "function": { "name": "Bash", "arguments": "{\"command\":\"cargo test\"}" } }
      ]
    },
    { "role": "tool", "tool_call_id": "call-1", "name": "Bash", "content": "...", "exit_code": 0 }
  ]
}
```

When present in session tags, `repo` and `split` are written back as top-level string fields.

## Privacy and Secret Redaction Rules

All redaction logic lives in `crates/stratum-adapters/src/redact.rs` and runs before deriving summaries, previews, FTS5 search text, lazy payloads, or parser error messages.

### File and Symlink Safeguards

- **No symlink traversal**: Discovery (`collect_inner`), line readers (`read_complete_lines`), `Store::sync_file` (`Stamp::read`), and dataset import/export (`dataset_path`) all inspect `symlink_metadata` and reject symlinks.
- **Refused credential filenames (`is_sensitive`)**: Any path whose component matches (case-insensitively) `auth.json`, `.credentials.yaml`, `.credentials.json`, `service.json`, or `.env` — including dot- or hyphen-suffixed variants such as `.env.local` or `auth.json.bak-1` — or any path matching the secret regex is refused outright.

### Structured JSON Sanitization (`redact::value`)

- **Dropped records and fields**:
  - Objects with `"type": "session-owner"` are cleared completely.
  - Objects with `"type": "api-request-blob"` have `"message"` removed.
  - Keys starting with `session_owner.` or matching `api_request_route.credential`, `api_request_blob.message`, `credential`, `credentialid`/`credential_id`, `authorization`, `signature`, or the secret regex are removed.
- **Masked values (`[REDACTED]`)**:
  - Keys matching `apikey`, `api_key`, `token`, `authtoken`, `accesstoken`, `refreshtoken`, `secret`, `secret_key`, `secretkey`, `clientsecret`, `password`, `passwd`, `private_key`, or ending with `_api_key`, `_token`, `_password`, `_secret`, `_secret_access_key` are replaced with `"[REDACTED]"`.
- **Nested JSON strings**: String values beginning with `{` or `[` (such as stringified tool arguments) are parsed, sanitized recursively, and re-serialized so escaped secrets inside JSON strings are masked cleanly without breaking JSON syntax.

### Inline Text Redaction (`redact::text`)

The compiled regex (`SECRETS`) masks the following patterns while preserving assignment key names and CLI flags:

- Environment/config assignments and CLI flags: `<prefix>_api_key`, `token` (`access_`/`refresh_`/`auth_`/`private_`), `password`/`passwd`, `secret`/`secret_key`/`secret_access_key`, `credential`/`credential_id`, `authorization` followed by `:` or `=`, and `--api-key`, `--password`, `--token`, `--secret`.
- `Bearer <token>` headers.
- Common token prefixes: `sk-`, `rk-`, `key-`, `glpat-`, `hf_`, `ghp_`/`gho_`/`ghu_`/`ghs_`/`ghr_`, `github_pat_`, `xox[baprs]-`, `AKIA[A-Z0-9]{16}`, `AIza...`, and three-segment JWTs (`eyJ...`).
- Multi-line PEM blocks (`-----BEGIN ... PRIVATE KEY-----` through `-----END ... PRIVATE KEY-----`).

### Export Home-Path Scrubbing (`redact::export`)

When **Redact secrets and home paths** is checked during export (on by default), `redact::export` runs all rules above and additionally replaces user home directory prefixes with `~`:

- Unix: `/Users/<name>` and `/home/<name>` -> `~`
- Windows and Win32 verbatim paths: `C:\Users\<name>\`, `c:/users/<name>/`, `\\?\C:\Users\<name Name>\` -> `~\` or `~/`

Automated redaction reduces accidental leakage but cannot guarantee detection of arbitrary custom secret formats. Always review exported JSONL files before sharing them externally.
