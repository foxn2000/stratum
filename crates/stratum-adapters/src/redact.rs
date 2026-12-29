//! Apply before deriving summaries, previews, search text or lazy payloads.
use regex::Regex;
use serde_json::Value;
use std::{path::Path, sync::LazyLock};

const MASK: &str = "[REDACTED]";

pub fn is_sensitive(path: &Path) -> bool {
    SECRETS.is_match(&path.to_string_lossy())
        || path.to_string_lossy().split(['/', '\\']).any(|part| {
            let name = part.to_ascii_lowercase();
            [
                "auth.json",
                ".credentials.yaml",
                ".credentials.json",
                "service.json",
                ".env",
            ]
            .iter()
            .any(|base| {
                name == *base
                    || name
                        .strip_prefix(base)
                        .is_some_and(|tail| tail.starts_with(['.', '-']))
            })
        })
}

// ASCII token boundaries keep searches fast on long multilingual tool output.
// The first capture retains assignment names and CLI flags, never their values.
static SECRETS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
    ((?-u:\b)(?:[a-z0-9_]+_)?(?:api[_-]?key|(?:access[_-]?|refresh[_-]?|auth[_-]?|private[_-]?)?token|password|passwd|(?:client[_-]?)?secret|secret_access_key|secret[_-]?key|credential(?:[_-]?id)?|authorization)(?-u:\b)["']?\s*[:=]\s*|--(?:api-key|password|token|secret)\s+)
    (?:"(?:\\.|[^"\\])*"|'[^']*'|(?:(?:bearer|basic)\s+)?["']?[^\s,;}"'&]+)
    |(?-u:\b)bearer\s+[a-z0-9._~+/=-]+
    |(?-u:\b)(?:(?:sk-|rk-|key-|glpat-|hf_)[a-z0-9_-]{8,}|gh[pousr]_[a-z0-9_]{8,}|github_pat_[a-z0-9_]+|xox[baprs]-[a-z0-9-]+|AKIA[A-Z0-9]{16}|AIza[a-z0-9_-]{30,}|eyJ[a-z0-9_-]+\.[a-z0-9_-]+\.[a-z0-9_-]+)
    |(?s:-----BEGIN\s[^-]*PRIVATE\sKEY-----.*?-----END\s[^-]*PRIVATE\sKEY-----)
        "#,
    ).unwrap()
});

static HOME: LazyLock<Regex> = LazyLock::new(|| {
    // The optional separator lets a Windows profile contain spaces. Keep
    // that separator when replacing the profile portion of the path.
    Regex::new(r#"(?i:(?:[\\/]{2}\?[\\/])?[a-z]:[\\/]+users[\\/]+(?:[^\\/\r\n"':]+([\\/]|$)|[^\\/\s"':]+))|/(?:Users|home)/[^/\s"':]+"#).unwrap()
});

pub fn text(input: &str) -> String {
    clean(input, false)
}

// Tool arguments and nested payloads are often JSON encoded inside a string.
// Redact decoded fields so escaping stays valid when the JSON is exported.
fn clean(input: &str, hide_home: bool) -> String {
    if input.trim_start().starts_with(['{', '[']) {
        if let Ok(mut decoded) = serde_json::from_str::<Value>(input) {
            sanitize(&mut decoded, hide_home);
            return decoded.to_string();
        }
    }
    let masked = SECRETS.replace_all(input, "${1}[REDACTED]");
    if hide_home {
        HOME.replace_all(&masked, "~$1").into_owned()
    } else {
        masked.into_owned()
    }
}

pub fn value(v: &mut Value) {
    sanitize(v, false);
}

pub(crate) fn export(v: &mut Value) {
    sanitize(v, true);
}

fn sanitize(v: &mut Value, hide_home: bool) {
    match v {
        Value::Object(map) => {
            match map.get("type").and_then(Value::as_str) {
                Some("session-owner") => {
                    map.clear();
                    return;
                }
                Some("api-request-blob") => {
                    map.remove("message");
                }
                _ => {}
            }
            map.retain(|key, item| {
                if SECRETS.is_match(key) {
                    return false;
                }
                let key = key.to_ascii_lowercase().replace('-', "_");
                if key.starts_with("session_owner.")
                    || matches!(
                        key.as_str(),
                        "api_request_route.credential"
                            | "api_request_blob.message"
                            | "credential"
                            | "credentialid"
                            | "credential_id"
                            | "authorization"
                            | "signature"
                    )
                {
                    return false;
                }
                if matches!(
                    key.as_str(),
                    "apikey"
                        | "api_key"
                        | "token"
                        | "authtoken"
                        | "secret_key"
                        | "secretkey"
                        | "passwd"
                        | "clientsecret"
                        | "accesstoken"
                        | "refreshtoken"
                        | "password"
                        | "secret"
                        | "private_key"
                ) || [
                    "_api_key",
                    "_token",
                    "_password",
                    "_secret",
                    "_secret_access_key",
                ]
                .iter()
                .any(|suffix| key.ends_with(suffix))
                {
                    *item = Value::String(MASK.into());
                }
                true
            });
            map.values_mut().for_each(|item| sanitize(item, hide_home));
        }
        Value::Array(items) => items.iter_mut().for_each(|item| sanitize(item, hide_home)),
        Value::String(s)
            if hide_home || s.trim_start().starts_with(['{', '[']) || SECRETS.is_match(s) =>
        {
            *s = clean(s, hide_home)
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_profiles_and_cross_platform_credential_paths() {
        let mut data = json!([
            r"\\?\C:\Users\Alex Doe\repo",
            "c:/users/alex/repo",
            r"D:\Users\Alex\src"
        ]);
        export(&mut data);
        assert_eq!(data, json!([r"~\repo", "~/repo", r"~\src"]));
        assert!(is_sensitive(Path::new(r"C:\repo\.env.local")));
    }

    #[test]
    fn redacts_tokens_adjacent_to_multilingual_text_and_pem_blocks() {
        let clean = text("確認用sk-hidden123456 を確認\n-----BEGIN PRIVATE KEY-----\nhidden\n-----END PRIVATE KEY-----");
        assert!(!clean.contains("hidden"));
        assert!(clean.starts_with("確認用[REDACTED]"));
    }

    #[test]
    fn nested_and_inline_credentials_are_removed() {
        let mut data = json!([
            {"type":"api-request-route","credential":{"id":"hidden"}},
            {"type":"session-owner","accountUuid":"hidden"},
            {"type":"api-request-blob","message":"hidden"},
            {"credentialID":"hidden","name":"visible","access_token":"hidden"},
            "API_KEY='hidden value' GITHUB_TOKEN=hidden Authorization: Bearer hidden",
            "Authorization: Basic hidden",
            "sk-proj-hidden0000 ghp_hidden12345 --password hidden Bearer hidden",
            r#"{"apiKey":"hidden"}"#,
        ]);
        value(&mut data);
        assert!(!data.to_string().contains("hidden"));
        assert_eq!(data[3]["name"], "visible");
        for name in [
            "auth.json",
            ".credentials.yaml",
            "service.json",
            ".env",
            ".env.local",
            "AUTH.JSON.bak-1",
            "rollout-sk-proj-hidden1234.jsonl",
        ] {
            assert!(is_sensitive(Path::new(name)));
        }
    }
    #[test]
    fn redacts_text_and_removes_opencode_credentials() {
        let mut record = json!({
            "credentialID": "credential-fixture-id",
            "command": "TOKEN=sk-fixture123456 bearer abcdefghijkl",
            "nested": {"authorization": "Bearer fixture-token"}
        });
        value(&mut record);
        assert!(record.get("credentialID").is_none());
        let encoded = record.to_string();
        assert!(!encoded.contains("sk-fixture123456"));
        assert!(!encoded.contains("abcdefghijkl"));
        assert!(!encoded.contains("fixture-token"));
        assert!(is_sensitive(Path::new("service.json")));
    }

    #[test]
    fn recursively_redacts_structured_and_json_encoded_secrets() {
        let mut record = json!({
            "token": "opaque-token",
            "nested": {
                "secret_key": "opaque-secret-key",
                "accessToken": "opaque-access-token"
            },
            "arguments": "{\"password\":\"opaque-password\",\"credentialID\":\"private-example\",\"nested\":{\"token\":\"opaque-nested-token\"}}",
            "items": ["{\"auth_token\":\"opaque-array-token\"}"]
        });
        value(&mut record);
        let encoded = record.to_string();
        for secret in [
            "opaque-token",
            "opaque-secret-key",
            "opaque-access-token",
            "opaque-password",
            "private-example",
            "opaque-nested-token",
            "opaque-array-token",
        ] {
            assert!(!encoded.contains(secret), "leaked {secret}: {encoded}");
        }
        assert_eq!(record["token"], "[REDACTED]");
        assert_eq!(record["nested"]["secret_key"], "[REDACTED]");
        let arguments: Value = serde_json::from_str(record["arguments"].as_str().unwrap()).unwrap();
        assert_eq!(arguments["password"], "[REDACTED]");
        assert!(arguments.get("credentialID").is_none());
        assert_eq!(arguments["nested"]["token"], "[REDACTED]");
        let malformed = text("{\"password\":\"opaque-unparsed\"");
        assert!(malformed.contains("[REDACTED]"));
        assert!(!malformed.contains("opaque-unparsed"));
    }
}
