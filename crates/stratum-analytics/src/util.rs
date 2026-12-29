use stratum_types::{CognitivePhase, EventKind, TrajectoryEvent};

pub(crate) fn is_result_error(is_error: bool, exit_code: Option<i32>) -> bool {
    is_error || exit_code.is_some_and(|code| code != 0)
}

pub(crate) fn phase_key(phase: CognitivePhase) -> &'static str {
    match phase {
        CognitivePhase::Orient => "orient",
        CognitivePhase::Hypothesize => "hypothesize",
        CognitivePhase::Plan => "plan",
        CognitivePhase::Act => "act",
        CognitivePhase::Verify => "verify",
        CognitivePhase::Backtrack => "backtrack",
        CognitivePhase::Conclude => "conclude",
    }
}

/// Returns events ordered by `(event.index, original_position)` so non-zero or
/// out-of-order event indices are handled deterministically.
pub(crate) fn ordered_events(events: &[TrajectoryEvent]) -> Vec<&TrajectoryEvent> {
    let mut ordered: Vec<_> = events.iter().collect();
    ordered.sort_by_key(|e| e.index);
    ordered
}

pub(crate) fn extract_shell_command(command: Option<&str>, arguments_preview: &str) -> String {
    if let Some(cmd) = command {
        let trimmed = cmd.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    let preview = arguments_preview.trim();
    if preview.is_empty() || preview == "{}" {
        return String::new();
    }
    for key in ["\"command\"", "\"cmd\""] {
        if let Some(pos) = preview.find(key) {
            let rest = &preview[pos + key.len()..];
            if let Some(colon) = rest.find(':') {
                let after_colon = rest[colon + 1..].trim_start();
                if let Some(stripped) = after_colon.strip_prefix('"') {
                    let mut out = String::new();
                    let mut escaped = false;
                    for ch in stripped.chars() {
                        if escaped {
                            match ch {
                                'n' | 'r' | 't' => out.push(' '),
                                other => out.push(other),
                            }
                            escaped = false;
                        } else if ch == '\\' {
                            escaped = true;
                        } else if ch == '"' {
                            break;
                        } else {
                            out.push(ch);
                        }
                    }
                    let cleaned = out.trim();
                    if !cleaned.is_empty() {
                        return cleaned.to_string();
                    }
                }
            }
        }
    }
    if !preview.starts_with('{') && !preview.starts_with('[') {
        return collapse_whitespace(preview);
    }
    String::new()
}

pub(crate) fn strip_env_and_cd_prefix(cmd: &str) -> &str {
    let mut cur = cmd.trim();
    loop {
        let next = cur.trim_start();
        if let Some(rest) = next.strip_prefix("cd ") {
            if let Some(idx) = rest.find("&&") {
                cur = &rest[idx + 2..];
                continue;
            }
            if let Some(idx) = rest.find(';') {
                cur = &rest[idx + 1..];
                continue;
            }
        }
        if let Some(rest) = next.strip_prefix("export ") {
            if let Some(idx) = rest.find("&&") {
                cur = &rest[idx + 2..];
                continue;
            }
            if let Some(idx) = rest.find(';') {
                cur = &rest[idx + 1..];
                continue;
            }
        }
        // Inline VAR=value prefix before actual command token
        if let Some(space_idx) = next.find(char::is_whitespace) {
            let first_tok = &next[..space_idx];
            if first_tok.contains('=')
                && !first_tok.starts_with('-')
                && first_tok.split('=').next().is_some_and(|k| {
                    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                })
            {
                let after = next[space_idx..].trim_start();
                if !after.is_empty() && !after.starts_with("&&") && !after.starts_with(';') {
                    cur = after;
                    continue;
                }
            }
        }
        return next;
    }
}

pub(crate) fn normalize_shell_command(cmd: &str) -> String {
    let stripped = strip_env_and_cd_prefix(cmd);
    collapse_whitespace(stripped).to_lowercase()
}

pub(crate) fn is_verification_command(tool_name: &str, raw_cmd: &str) -> bool {
    let tool_lower = tool_name.trim().to_ascii_lowercase();
    if tool_lower.contains("test")
        || tool_lower.contains("verify")
        || tool_lower.contains("lint")
        || tool_lower.contains("typecheck")
    {
        return true;
    }

    let stripped = strip_env_and_cd_prefix(raw_cmd);
    if stripped.is_empty() {
        return false;
    }

    for seg in split_shell_segments(stripped) {
        let s = strip_env_and_cd_prefix(seg).to_ascii_lowercase();
        let tokens: Vec<&str> = s.split_whitespace().collect();
        let Some(&prog_raw) = tokens.first() else {
            continue;
        };
        let prog = prog_raw.rsplit('/').next().unwrap_or(prog_raw);
        let second = tokens.get(1).copied().unwrap_or("");
        let third = tokens.get(2).copied().unwrap_or("");

        match prog {
            "cargo" => {
                if matches!(
                    second,
                    "test" | "nextest" | "check" | "clippy" | "build" | "bench" | "miri"
                ) {
                    return true;
                }
            }
            "pytest" | "py.test" | "tox" | "nox" | "mypy" | "pyright" | "flake8" | "vitest"
            | "jest" | "tsc" | "eslint" | "rustc" | "ctest" => return true,
            "ruff" if matches!(second, "check" | "format") => return true,
            "biome" if matches!(second, "check" | "lint" | "ci") => return true,
            "python" | "python3" | "uv" => {
                if s.contains("pytest")
                    || s.contains("unittest")
                    || s.contains("mypy")
                    || s.contains("ruff")
                    || s.contains("compileall")
                {
                    return true;
                }
            }
            "pnpm" | "npm" | "yarn" | "bun" | "npx" => {
                if tokens.iter().any(|t| {
                    matches!(
                        *t,
                        "test"
                            | "build"
                            | "check"
                            | "lint"
                            | "typecheck"
                            | "vitest"
                            | "jest"
                            | "tsc"
                    )
                }) {
                    return true;
                }
            }
            "go" if matches!(second, "test" | "vet" | "build") => return true,
            "make" | "just"
                if matches!(
                    second,
                    "" | "test" | "check" | "build" | "lint" | "verify" | "all"
                ) =>
            {
                return true;
            }
            "gradle" | "gradlew" | "mvn" | "mvnw"
                if matches!(second, "test" | "check" | "verify" | "compile" | "build") =>
            {
                return true;
            }
            "dotnet" | "swift" | "zig"
                if matches!(second, "test" | "build" | "check")
                    || (prog == "zig" && second == "build" && third == "test") =>
            {
                return true;
            }
            _ => {}
        }
    }
    false
}

pub(crate) fn is_execution_or_check_command(tool_name: &str, raw_cmd: &str) -> bool {
    if is_verification_command(tool_name, raw_cmd) {
        return true;
    }
    let stripped = strip_env_and_cd_prefix(raw_cmd);
    if stripped.is_empty() || is_readonly_shell_command(stripped) {
        return false;
    }
    for seg in split_shell_segments(stripped) {
        let s = strip_env_and_cd_prefix(seg);
        let Some(prog_raw) = s.split_whitespace().next() else {
            continue;
        };
        if prog_raw.starts_with("./") {
            return true;
        }
        let prog = prog_raw
            .rsplit('/')
            .next()
            .unwrap_or(prog_raw)
            .to_ascii_lowercase();
        if matches!(
            prog.as_str(),
            "python"
                | "python3"
                | "node"
                | "tsx"
                | "ts-node"
                | "deno"
                | "bun"
                | "cargo"
                | "rustc"
                | "go"
                | "ruby"
                | "php"
                | "java"
                | "javac"
                | "sh"
                | "bash"
                | "zsh"
                | "make"
                | "cmake"
                | "ninja"
        ) {
            return true;
        }
    }
    false
}

pub(crate) fn is_readonly_shell_command(raw_cmd: &str) -> bool {
    let stripped = strip_env_and_cd_prefix(raw_cmd);
    if stripped.is_empty() {
        return false;
    }
    // Output redirection or heredoc writes are not read-only.
    if stripped.contains(" >")
        || stripped.contains(">>")
        || stripped.contains("| tee ")
        || stripped.contains("<<")
    {
        return false;
    }

    let mut saw_segment = false;
    for chain_seg in split_shell_segments(stripped) {
        for pipe_part in chain_seg.split('|') {
            let s = strip_env_and_cd_prefix(pipe_part);
            let mut iter = s.split_whitespace();
            let Some(prog_raw) = iter.next() else {
                continue;
            };
            saw_segment = true;
            let prog = prog_raw.rsplit('/').next().unwrap_or(prog_raw);
            let second = iter.next().unwrap_or("");
            let rest_lower = s.to_ascii_lowercase();

            if (prog == "sed" || prog == "perl") && rest_lower.contains(" -i") {
                return false;
            }
            if prog == "git" {
                if !matches!(
                    second,
                    "status"
                        | "log"
                        | "show"
                        | "diff"
                        | "branch"
                        | "rev-parse"
                        | "ls-files"
                        | "grep"
                        | "blame"
                ) {
                    return false;
                }
                continue;
            }

            if !matches!(
                prog,
                "ls" | "cat"
                    | "head"
                    | "tail"
                    | "less"
                    | "more"
                    | "rg"
                    | "grep"
                    | "egrep"
                    | "fgrep"
                    | "ag"
                    | "ack"
                    | "find"
                    | "fd"
                    | "tree"
                    | "wc"
                    | "pwd"
                    | "which"
                    | "whereis"
                    | "type"
                    | "stat"
                    | "file"
                    | "du"
                    | "df"
                    | "echo"
                    | "printf"
                    | "sed"
                    | "awk"
                    | "cut"
                    | "sort"
                    | "uniq"
                    | "tr"
                    | "jq"
                    | "nl"
                    | "true"
            ) {
                return false;
            }
        }
    }
    saw_segment
}

fn split_shell_segments(cmd: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for part in cmd.split("&&") {
        for sub in part.split("||") {
            for seg in sub.split(';') {
                let trimmed = seg.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed);
                }
            }
        }
    }
    out
}

pub(crate) fn short_path(path: &str) -> String {
    let normalized = path.trim().replace('\\', "/");
    let parts: Vec<&str> = normalized
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect();
    match parts.len() {
        0 => String::new(),
        1 => parts[0].to_string(),
        n => {
            let parent = parts[n - 2];
            let file = parts[n - 1];
            if matches!(parent, "Users" | "home" | "tmp" | "var") {
                file.to_string()
            } else {
                format!("{parent}/{file}")
            }
        }
    }
}

pub(crate) fn basename(path: &str) -> &str {
    let trimmed = path.trim().trim_end_matches(['/', '\\']);
    trimmed
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(trimmed)
}

pub(crate) fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len().min(256));
    for word in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

pub(crate) fn truncate_chars(s: &str, max_chars: usize) -> String {
    let clean = collapse_whitespace(s);
    if max_chars == 0 {
        return String::new();
    }
    let char_count = clean.chars().count();
    if char_count <= max_chars {
        return clean;
    }
    let keep = max_chars.saturating_sub(1);
    let byte_end = clean
        .char_indices()
        .nth(keep)
        .map(|(idx, _)| idx)
        .unwrap_or(clean.len());
    let mut prefix = clean[..byte_end].trim_end().to_string();
    // Prefer trimming at last space when close to the limit so words aren't chopped mid-syllable.
    if let Some(last_space) = prefix.rfind(' ') {
        if prefix[..last_space].chars().count() >= keep * 3 / 4 {
            prefix.truncate(last_space);
        }
    }
    let prefix = prefix.trim_end_matches([',', ';', ':', '-', '.']);
    format!("{prefix}…")
}

/// Estimates generated output tokens from events when harness usage metadata is absent.
/// Returns `(estimated_reasoning_tokens, estimated_total_output_tokens)`.
pub(crate) fn estimate_event_output_tokens(events: &[TrajectoryEvent]) -> (u64, u64) {
    let mut reasoning_tokens: u64 = 0;
    let mut non_reasoning_tokens: u64 = 0;

    for event in events {
        match &event.kind {
            EventKind::Reasoning {
                content,
                summary,
                token_count,
                ..
            } => {
                let est = if let Some(tc) = token_count.filter(|&c| c > 0) {
                    u64::from(tc)
                } else {
                    let text_bytes = content.len() + summary.as_deref().map_or(0, str::len);
                    approx_tokens_from_bytes(text_bytes)
                };
                reasoning_tokens = reasoning_tokens.saturating_add(est);
            }
            EventKind::AssistantOutput { content } => {
                non_reasoning_tokens =
                    non_reasoning_tokens.saturating_add(approx_tokens_from_bytes(content.len()));
            }
            EventKind::ToolCall {
                tool_name,
                arguments_preview,
                command,
                target_path,
                ..
            } => {
                let bytes = tool_name.len()
                    + arguments_preview.len()
                    + command.as_deref().map_or(0, str::len)
                    + target_path.as_deref().map_or(0, str::len);
                non_reasoning_tokens =
                    non_reasoning_tokens.saturating_add(approx_tokens_from_bytes(bytes));
            }
            _ => {}
        }
    }

    (
        reasoning_tokens,
        reasoning_tokens.saturating_add(non_reasoning_tokens),
    )
}

pub(crate) fn estimate_total_trajectory_tokens(events: &[TrajectoryEvent]) -> u64 {
    let mut total: u64 = 0;
    for event in events {
        let bytes = match &event.kind {
            EventKind::UserPrompt { content } | EventKind::AssistantOutput { content } => {
                content.len()
            }
            EventKind::Reasoning {
                content,
                summary,
                token_count,
                ..
            } => {
                if let Some(tc) = token_count.filter(|&c| c > 0) {
                    total = total.saturating_add(u64::from(tc));
                    continue;
                }
                content.len() + summary.as_deref().map_or(0, str::len)
            }
            EventKind::ToolCall {
                tool_name,
                arguments_preview,
                command,
                target_path,
                ..
            } => {
                tool_name.len()
                    + arguments_preview.len()
                    + command.as_deref().map_or(0, str::len)
                    + target_path.as_deref().map_or(0, str::len)
            }
            EventKind::ToolResult {
                output_preview,
                output_byte_len,
                diff_preview,
                ..
            } => (*output_byte_len)
                .max(output_preview.len())
                .min(32_768)
                .saturating_add(diff_preview.as_deref().map_or(0, str::len)),
            EventKind::SubagentSpawn { link } => link.evidence_reason.len(),
            EventKind::SystemOrState { label, detail } => label.len() + detail.len(),
        };
        total = total.saturating_add(approx_tokens_from_bytes(bytes));
    }
    total
}

fn approx_tokens_from_bytes(bytes: usize) -> u64 {
    (bytes as u64).div_ceil(4)
}
