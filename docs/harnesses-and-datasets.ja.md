# 対応ハーネス、データセット、プライバシー設計

[English](harnesses-and-datasets.md) | **日本語**

Stratum は macOS、Windows、Linux 上で 6 種類の AI コーディングエージェントハーネスのローカルログを自動検出し、Hugging Face 互換の軌跡データセットをインポートおよびエクスポートする。すべてのアダプタは検出段階でシンボリックリンクと認証情報ファイルを除外し、SQLite 索引やエクスポートファイルへ書き出す前に機密情報を伏字化する。

## ホームディレクトリとデータディレクトリの解決規則

すべてのアダプタは `stratum_types::home_dir()` と `stratum_adapters::data_roots(name)` を通じて参照先ディレクトリを決定する。

- **ホームディレクトリ（`~`）**：
  - **macOS と Linux**：絶対パスの `$HOME` を優先し、未設定時は `%USERPROFILE%`、`%HOMEDRIVE%%HOMEPATH%`、`std::env::home_dir()` の順に参照する。
  - **Windows**：絶対パスの `%USERPROFILE%` を優先し、未設定時は `%HOMEDRIVE%%HOMEPATH%`、`$HOME`、`std::env::home_dir()` の順に参照する。
- **共有データディレクトリ（`<data_dir>`）**（OpenCode と mini-swe-agent が使用）：
  - **macOS と Linux**：絶対パスの `$XDG_DATA_HOME/<name>` と `~/.local/share/<name>`。
  - **Windows**：絶対パスの `$XDG_DATA_HOME/<name>`、`%LOCALAPPDATA%\<name>`、`%APPDATA%\<name>`、および `%USERPROFILE%\.local\share\<name>`。
- **作業ディレクトリの正規化（`project_key` と `normalize_cwd`）**：ログに記録された `cwd` は閲覧側の OS と異なる OS で生成されている場合がある。Stratum はバックスラッシュを `/` へ統一し、Win32 逐語的接頭辞（`\\?\` および大文字小文字を区別しない `\\?\UNC\`）を取り除く。ルート（`/`、`C:/`）と UNC サーバー共有部（`//server/share`）は保護しつつ末尾のスラッシュを除去する。

## ローカルハーネスの自動検出パスと取り込み方式

各ハーネスの正規 ID 接頭辞、OS 別パス、取り込み方式は次の表の通りである。

| ハーネス | 正規 ID 接頭辞 | macOS と Linux の検出パス | Windows の検出パス | 取り込み方式 |
| --- | --- | --- | --- | --- |
| **Codex** | `codex:` | `~/.codex/sessions/**/rollout-*.jsonl`<br>`~/.codex/archived_sessions/**/rollout-*.jsonl` | `%USERPROFILE%\.codex\sessions\**\rollout-*.jsonl`<br>`%USERPROFILE%\.codex\archived_sessions\**\rollout-*.jsonl` | 追記型 JSONL |
| **Claude Code** | `claude:` | `~/.claude/projects/<project>/*.jsonl`<br>`~/.claude/projects/<project>/<session>/subagents/agent-*.jsonl` | `%USERPROFILE%\.claude\projects\<project>\*.jsonl`<br>`%USERPROFILE%\.claude\projects\<project>\<session>\subagents\agent-*.jsonl` | 追記型 JSONL |
| **OpenCode** | `opencode:` | `$XDG_DATA_HOME/opencode/opencode.db`<br>`~/.local/share/opencode/opencode.db`<br>`.../opencode/exports/**/*.json` | `%LOCALAPPDATA%\opencode\opencode.db`<br>`%APPDATA%\opencode\opencode.db`<br>`%USERPROFILE%\.local\share\opencode\opencode.db`<br>`...\opencode\exports\**\*.json` | 増分 SQLite WAL スナップショット（`opencode.db`）とスナップショット JSON（`exports`） |
| **Pi Coding Agent** | `pi:` | `~/.pi/agent/sessions/**/*.jsonl` | `%USERPROFILE%\.pi\agent\sessions\**\*.jsonl` | 追記型 v3 JSONL |
| **mini-swe-agent** | `mini_swe_agent:` | `$XDG_DATA_HOME/mini-swe-agent/**/*.traj.json`<br>`~/.local/share/mini-swe-agent/**/*.traj.json`<br>`~/.mini-swe-agent/**/*.traj.json` | `%LOCALAPPDATA%\mini-swe-agent\**\*.traj.json`<br>`%APPDATA%\mini-swe-agent\**\*.traj.json`<br>`%USERPROFILE%\.local\share\mini-swe-agent\**\*.traj.json`<br>`%USERPROFILE%\.mini-swe-agent\**\*.traj.json` | スナップショット JSON |
| **DeepSeek Harness** | `dsh:` | `~/.dsh/sessions/**/session.v3.jsonl.zstd` | `%USERPROFILE%\.dsh\sessions\**\session.v3.jsonl.zstd` | スナップショット Zstd v3 JSONL |

初回スキャン（`discover_and_sync`）とライブ監視（`watch_roots`）は同一のディレクトリ集合を対象とする。

### 各アダプタの解析仕様

6 つのアダプタはそれぞれのログ形式に合わせて以下を解析する。

1. **Codex（`crates/stratum-adapters/src/codex.rs`）**
   - `session_meta`、`turn_context`、`response_item`（`message`、`reasoning`、`function_call`、`custom_tool_call`、各種出力、`compaction`）、`event_msg`、`token_usage_record` を解析する。
   - `source.subagent.thread_spawn.parent_thread_id`、`forked_from_id`、`parent_thread_id` から `parent_session_id` を抽出する。
   - `encrypted_content` は削除し、`compaction` 項目は不透明データを索引化せず `SystemOrState` の区切りイベントとして記録する。
   - 終了コードは構造化フィールド `output.exit_code`、または出力先頭の `Process exited with code` および `Exit code:` 行から抽出する。

2. **Claude Code（`crates/stratum-adapters/src/claude_code.rs`）**
   - 検出対象を 2 階層のプロジェクトログ（`<project>/*.jsonl`）と 4 階層のサブエージェントログ（`<project>/<session>/subagents/agent-*.jsonl`）に限定する。
   - `user`、`assistant`、`fork-context-ref`、`custom-title` の 4 種のみを許可リストで取り込み、リクエスト本文、ルーティング認証情報、所有者情報、添付ファイルは取り込まない。
   - UUID 名のトランスクリプトでは、ファイル名と異なる `sessionId` を持つ複製履歴行を除外し、再開やフォーク時に元のセッションが上書きされないようにする。
   - `agentId`、`parentSessionId`、`toolUseResult.agentId`、および `fork-context-ref`（`parentLastUuid` と親の `Agent` または `Task` メッセージ UUID の一致）でサブエージェント系譜を結ぶ。

3. **OpenCode（`crates/stratum-adapters/src/opencode.rs`）**
   - `opencode.db` を読み取り専用（`PRAGMA query_only = ON`、キャッシュ 4 MiB、`mmap_size = 0`）で開き、同期ごとに単一の WAL スナップショットを固定する。
   - `session_v2`、`session_message`、`session_part` と旧形式の `session`、`message`、`part` の双方に対応する。同一 ID が両方に存在する場合は `session_v2` を採用し、旧形式の行を混ぜない。
   - セッション単位の `DatabaseCursor`（`updated_ms` とメタデータ、スキーマ種別、子件数、メッセージとパートの rowid および更新時刻から計算するハッシュ値）で差分を判定し、変化したセッションのみを復号して書き換える。
   - `parent_id` は `NativeSubagent`、`fork_session_id` は `fork_boundary` 付きの `Fork` エッジとして出力する。同じディレクトリ配下の `exports/` にある JSON エクスポートも読み込む。

4. **Pi Coding Agent（`crates/stratum-adapters/src/pi.rs`）**
   - バージョン 3 のセッション JSONL（`type: "session"`、`version: 3`）を解析し、ヘッダの `sessionId` または `id`（未指定時はファイル名の `_` 以降）をネイティブ ID とする。
   - `message`（`user`、`system`、`assistant` の `thinking`、`text`、`toolCall` ブロック、`toolResult`）、`model_change`、`thinking_level_change`、`compaction`、`branch_summary`、`context_edit`（ラベル `context_edit` の `SystemOrState`）、`session_info`（タイトル）、`parentSession` を取り込む。

5. **mini-swe-agent（`crates/stratum-adapters/src/mini_swe.rs`）**
   - 旧 v1 形式（アシスタント本文の `THOUGHT:` と ```` ```bash ```` コードブロックを分離し、直後の `user` メッセージを `ToolResult` として対応付ける）と、v2 および `mini-swe-agent-1.1` 形式（ネイティブの `tool_calls`、`reasoning_content` または `thinking`、トークン使用量、`instance_cost`、`resolved`、`reward`、`exit_status`）の両方に対応する。
   - `trajectory_format` が含まれる場合は `mini-swe-agent-*` 接頭辞を検証する。

6. **DeepSeek Harness（`crates/stratum-adapters/src/dsh.rs`）**
   - Zstandard 圧縮された v3 JSONL（`session.v3.jsonl.zstd`）をストリーム復号する。複数行にまたがる JSON オブジェクト、改行を挟まない連結 Zstd フレーム、書き込み途中の不完全な末尾フレームを許容する。
   - `user/message`、`system/message`、`assistant/message`（`reasoning-chunks`、`text-chunks`、`tool-call-chunks`）、`tool/call`、`tool/result`、`session/title`、`model/selection`、`session/end`、`session/error`、承認および再試行の状態イベントを解析する。
   - 委譲ツールまたはその出力に明示的な `childSessionId` がある場合に限り `SubagentSpawn` エッジを生成し、`claude -p` や `codex exec` といった他ハーネスのシェル実行を DSH の子セッションと誤認しない。

## Hugging Face データセットのインポートとエクスポート

ローカルハーネスの自動検出に加え、`stratum-adapters` は外部データセットの入出力を提供する。

### 対応するインポート形式

`import_dataset`（`crates/stratum-adapters/src/hf_dataset.rs`）は、インポート画面へのドラッグアンドドロップまたは改行区切りのパス入力から以下のファイルを取り込む。

- **対応拡張子**：`.jsonl`、`.json`、`.jsonl.gz`、`.json.gz`、`.jsonl.zst`、`.json.zst`、`.parquet`（Snappy と Zstd 圧縮に対応）。
- **同梱サンプル**：インポート画面で「サンプルデータセットを使う」を選ぶと、`fixtures/hf/sample_swe_traces.jsonl`（SWE 軌跡 10 件、合格 6 件、不合格 4 件、差分、ツールエラー、サブエージェント呼び出しを含む）を読み込む。このサンプルは `include_bytes!` でバイナリに埋め込まれているため、ソースリポジトリがない環境でも動作する。
- **先頭 `~` の展開**：パスの先頭が `~/` の場合は `stratum_types::home_dir()` で展開する。シンボリックリンクと機密ファイルパスは拒否する。

### 受け付ける行スキーマ

各レコード（JSONL の 1 行、JSON 配列の要素、単一 JSON オブジェクト、または Parquet の 1 行）は、次のいずれかの配列フィールド（JSON 配列または配列をエンコードした JSON 文字列）を持つ必要がある。

- `messages`（OpenAI および Anthropic チャット形式）
- `conversations`（ShareGPT および Hermes 形式）
- `history`（SWE-agent の history 形式）
- `trajectory`（SWE および強化学習の軌跡形式）

ロールと内容の正規化規則は以下の通りである。

- **ロール**（`role`、`from`、`type`）：`human` を `user` へ、`gpt`、`bot`、`model` を `assistant` へ、`thought`、`thinking` を `reasoning` へ、`function`、`function_call`、`tool_use`、`toolCall`、`action` を `ToolCall` へ、`observation`、`tool_result`、`toolResult` を `ToolResult` へ写像する。
- **推論テキスト**：`reasoning_content`、`thinking`、`thought`、または `type: "thinking"` もしくは `"reasoning"` のコンテンツブロックを抽出する。
- **ツール呼び出し**：`tool_calls[]`、`function_call`、`type: "tool_call" | "tool_use" | "toolCall" | "function_call"` のブロック、JSON 文字列化された ShareGPT の `value`、および SWE の `action` 文字列（`Bash` ツールの `{"command": ...}` として正規化）を処理する。
- **セッションメタデータ**：`instance_id`、`session_id`、`id`（`hf:<dataset_name>:<source_id>` として正規化し、同一バッチ内の重複には `:duplicate-<N>` を付与）、`model`、`reward` または `score`、`resolved` または `/info/resolved`、`repo` と `split` タグ、`started_at_ms`、`timestamp_ms`、`timestamp`、および `token_usage` または `usage`（`output_tokens_details.reasoning_tokens`、`prompt_tokens_details.cached_tokens`、`cost.total`、`/info/model_stats/instance_cost` を含む）を読み取る。

### エクスポート形式

`export_dataset` は、選択したセッションを 1 行 1 セッションの Hugging Face 互換 JSONL として出力する（UI の既定保存先は `~/Downloads/trajectories.jsonl`）。書き出し前に SQLite から遅延ペイロード（`EventFullPayload`）を読み込み、プレビューで省略されたプロンプト、推論、応答、ツール引数、ツール出力、差分の全文を復元する。

出力される各行のトップレベル構造は次の通りである。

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

セッションタグに `repo:` または `split:` が含まれる場合は、同名のトップレベル文字列フィールドとして出力する。

## プライバシーと機密情報の伏字化規則

伏字化の処理は `crates/stratum-adapters/src/redact.rs` に集約されており、要約、プレビュー、FTS5 検索本文、遅延ペイロード、およびエラーメッセージを生成する前に適用される。

### ファイルとシンボリックリンクの保護

- **シンボリックリンクの拒否**：ファイル検出（`collect_inner`）、行読み取り（`read_complete_lines`）、同期スタンプ確認（`Stamp::read`）、データセット入出力（`dataset_path`）のすべてで `symlink_metadata` を確認し、シンボリックリンクを辿らない。
- **認証情報ファイルの拒否（`is_sensitive`）**：パスの構成要素に（大文字小文字を区別せず）`auth.json`、`.credentials.yaml`、`.credentials.json`、`service.json`、`.env` を含むもの（`.env.local` や `auth.json.bak-1` のように `.` または `-` で続く派生名を含む）、および機密情報正規表現に一致するパスは読み込みを拒否する。

### 構造化 JSON のサニタイズ

構造化 JSON 値に対するサニタイズは `redact::value` が実行する。

- **削除するレコードとキー**：
  - `"type": "session-owner"` のオブジェクトは全項目を消去する。
  - `"type": "api-request-blob"` のオブジェクトからは `"message"` を削除する。
  - `session_owner.` で始まるキー、`api_request_route.credential`、`api_request_blob.message`、`credential`、`credentialid`、`credential_id`、`authorization`、`signature`、および機密情報正規表現に一致するキーを削除する。
- **`[REDACTED]` へ置換するキー**：
  - `apikey`、`api_key`、`token`、`authtoken`、`accesstoken`、`refreshtoken`、`secret`、`secret_key`、`secretkey`、`clientsecret`、`password`、`passwd`、`private_key`、および `_api_key`、`_token`、`_password`、`_secret`、`_secret_access_key` で終わるキーの値を `"[REDACTED]"` へ置換する。
- **文字列内に埋め込まれた JSON**：`{` または `[` で始まる文字列値（JSON 文字列化されたツール引数など）は一度デコードして再帰的にサニタイズしてから再シリアライズするため、JSON 構文を壊さずに内側の機密値を伏字化できる。

### 平文テキストの伏字化

平文テキストに対する伏字化は `redact::text` が実行する。正規表現 `SECRETS` は、変数名や CLI オプション名を残したまま次の機密値のみを `[REDACTED]` へ置換する。

- 設定代入と CLI オプション：`<prefix>_api_key`、`token`（`access_`、`refresh_`、`auth_`、`private_` 付きを含む）、`password`、`passwd`、`secret`、`secret_key`、`secret_access_key`、`credential`、`credential_id`、`authorization` に続く `:` または `=` の値、および `--api-key`、`--password`、`--token`、`--secret` の引数。
- `Bearer <token>` 形式の認証ヘッダ。
- 主要サービスのトークン接頭辞：`sk-`、`rk-`、`key-`、`glpat-`、`hf_`、`ghp_`、`gho_`、`ghu_`、`ghs_`、`ghr_`、`github_pat_`、`xox[baprs]-`、`AKIA[A-Z0-9]{16}`、`AIza...`、および 3 セグメント JWT（`eyJ...`）。
- 複数行の PEM 秘密鍵ブロック（`-----BEGIN ... PRIVATE KEY-----` から `-----END ... PRIVATE KEY-----`）。

### エクスポート時のホームパス伏字化

エクスポート時に「機密情報とホームディレクトリのパスを伏せる」（既定で有効）が選択されている場合、`redact::export` は上記の規則に加えて各 OS のホームディレクトリ接頭辞を `~` へ書き換える。

- Unix：`/Users/<name>` および `/home/<name>` を `~` へ置換する。
- Windows および Win32 逐語的パス：`C:\Users\<name>\`、`c:/users/<name>/`、`\\?\C:\Users\<name Name>\` を `~\` または `~/` へ置換する。

自動伏字化は意図しない漏えいのリスクを低減するが、独自形式の秘密情報をすべて検出できるわけではない。外部へ共有する前に、エクスポート済み JSONL の内容を確認することが望ましい。
