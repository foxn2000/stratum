//! Shared shell invocation detection for adapter hints and indexed lineage.
use crate::{normalize_cwd, HarnessKind, SpawnHint};
use serde_json::Value;

impl SpawnHint {
    /// Parse a shell string or an argv array without evaluating the command.
    pub fn from_shell(
        command: Option<&str>,
        arguments: &Value,
        base: Option<&str>,
    ) -> Option<Self> {
        let cwd = arguments["workdir"]
            .as_str()
            .or(arguments["cwd"].as_str())
            .unwrap_or(".");
        let value = arguments.get("command").or_else(|| arguments.get("cmd"));
        let argv = value
            .and_then(Value::as_array)
            .map(|items| shell_words::join(items.iter().filter_map(Value::as_str)));
        let cmd = command
            .or_else(|| value.and_then(Value::as_str))
            .or(argv.as_deref())?;
        headless(cmd, normalize_cwd(base, cwd))
    }
}

fn option<'a>(args: &'a [String], keys: &[&str]) -> Option<&'a str> {
    args.iter().enumerate().find_map(|(i, arg)| {
        if keys.contains(&arg.as_str()) {
            args.get(i + 1).map(String::as_str)
        } else {
            let (key, value) = arg.split_once('=')?;
            keys.contains(&key).then_some(value)
        }
    })
}

fn headless(cmd: &str, mut cwd: Option<String>) -> Option<SpawnHint> {
    // Split operators only outside quotes. In particular, quoted examples in
    // echo/printf and prompt strings must never become an invocation.
    let mut quote = None;
    let mut escaped = false;
    for segment in cmd.split(|c| {
        if escaped {
            escaped = false;
            return false;
        }
        if c == '\\' && quote != Some('\'') {
            escaped = true;
            return false;
        }
        if Some(c) == quote {
            quote = None;
        } else if quote.is_none() && matches!(c, '\'' | '"') {
            quote = Some(c);
        }
        quote.is_none() && matches!(c, ';' | '&' | '|' | '\n')
    }) {
        // POSIX shell splitting otherwise consumes separators in unquoted
        // Windows executables, cd arguments and --cwd paths.
        let windows;
        let segment =
            if segment.contains(r":\") || segment.contains(r"..\") || segment.contains(r"\\?\") {
                windows = segment.replace('\\', "/");
                &windows
            } else {
                segment
            };
        let words = shell_words::split(segment).ok()?;
        let mut args = words.as_slice();
        while args.first().is_some_and(|w| {
            matches!(w.as_str(), "env" | "command" | "exec" | "[REDACTED]") || w.contains('=')
        }) {
            args = &args[1..];
        }
        let Some((exe, args)) = args.split_first() else {
            continue;
        };
        let exe = exe.rsplit(['/', '\\']).next()?;
        let exe = exe.strip_suffix(".exe").unwrap_or(exe);
        let has = |flag: &str| args.iter().any(|s| s == flag);
        let harness = match exe {
            "cd" => {
                cwd = normalize_cwd(cwd.as_deref(), args.last()?);
                continue;
            }
            "sh" | "bash" | "zsh"
                if args
                    .first()
                    .is_some_and(|s| s.starts_with('-') && s.ends_with('c')) =>
            {
                return headless(args.get(1)?, cwd);
            }
            "codex" if has("exec") => HarnessKind::Codex,
            "claude" if has("-p") || has("--print") => HarnessKind::ClaudeCode,
            "opencode" if has("run") => HarnessKind::OpenCode,
            "pi" if has("-p") || has("--print") || option(args, &["--mode"]) == Some("json") => {
                HarnessKind::Pi
            }
            "dsh" if option(args, &["--profile"]) == Some("headless") => {
                HarnessKind::DeepseekHarness
            }
            _ => continue,
        };
        if let Some(dir) = option(args, &["-C", "--cd", "--cwd", "--dir"]) {
            cwd = normalize_cwd(cwd.as_deref(), dir);
        }
        return Some(SpawnHint {
            harness,
            cwd,
            model: option(args, &["-m", "--model"]).map(str::to_owned),
            native_id: option(args, &["--session-id", "--session", "-s"])
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            prompt: None,
        });
    }
    None
}
