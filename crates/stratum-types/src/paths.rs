//! Filesystem lookup uses native paths. Recorded working directories may come
//! from another OS and must be interpreted independently of the viewing host.
use std::{env, ffi::OsString, path::PathBuf};

pub fn home_dir() -> Option<PathBuf> {
    home_from(cfg!(windows), |key| {
        env::var_os(key).filter(|v| !v.is_empty())
    })
    .filter(|p| p.is_absolute())
    .or_else(|| env::home_dir().filter(|p| p.is_absolute()))
}

fn home_from(windows: bool, get: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let profile = || {
        get("USERPROFILE").or_else(|| {
            let mut drive = get("HOMEDRIVE")?;
            drive.push(get("HOMEPATH")?);
            Some(drive)
        })
    };
    if windows {
        profile().or_else(|| get("HOME"))
    } else {
        get("HOME").or_else(profile)
    }
    .map(PathBuf::from)
}

fn drive(path: &str) -> bool {
    matches!(path.as_bytes(), [b'a'..=b'z' | b'A'..=b'Z', b':', b'/', ..])
}

/// Also used in the project's indexed SQLite key and the UI's projectKey.
pub fn project_key(path: &str) -> String {
    let path = path.replace('\\', "/");
    let path = if let Some(rest) = path.strip_prefix("//?/") {
        if rest
            .get(..4)
            .is_some_and(|p| p.eq_ignore_ascii_case("UNC/"))
        {
            return format!("//{}", rest[4..].trim_end_matches('/'));
        }
        rest
    } else {
        &path
    };
    let trimmed = path.trim_end_matches('/');
    if !path.is_empty() && trimmed.is_empty() {
        "/".into()
    } else if drive(path) && trimmed.len() == 2 {
        path[..3].into()
    } else {
        trimmed.into()
    }
}

pub fn normalize_cwd(base: Option<&str>, dir: &str) -> Option<String> {
    let mut path = project_key(dir);
    if path == "~" || path.starts_with("~/") {
        path = format!("{}{}", project_key(home_dir()?.to_str()?), &path[1..]);
    } else if !path.starts_with('/') && !drive(&path) {
        let base = project_key(base?);
        if !base.starts_with('/') && !drive(&base) {
            return None;
        }
        path = format!("{}/{path}", base.trim_end_matches('/'));
    }
    let (root, tail, protected) = if drive(&path) {
        (&path[..3], &path[3..], 0)
    } else if path.starts_with("//") && !path.starts_with("///") {
        ("//", &path[2..], 2) // UNC server and share are part of the root.
    } else {
        ("/", path.as_str(), 0)
    };
    let mut parts = Vec::new();
    for part in tail.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.len() > protected {
                    parts.pop();
                }
            }
            _ => parts.push(part),
        }
    }
    Some(format!("{root}{}", parts.join("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_home_precedence_and_split_drive() {
        let get = |key: &str| match key {
            "HOME" => Some("/home/alex".into()),
            "USERPROFILE" => Some(r"C:\Users\alex".into()),
            "HOMEDRIVE" => Some("D:".into()),
            "HOMEPATH" => Some(r"\Profiles\alex".into()),
            _ => None,
        };
        assert_eq!(home_from(false, get).unwrap(), PathBuf::from("/home/alex"));
        assert_eq!(
            home_from(true, get).unwrap(),
            PathBuf::from(r"C:\Users\alex")
        );
        assert_eq!(
            home_from(true, |key| if key == "USERPROFILE" {
                None
            } else {
                get(key)
            })
            .unwrap(),
            PathBuf::from(r"D:\Profiles\alex")
        );
    }

    #[test]
    fn foreign_paths_are_lexical_and_cannot_escape_roots() {
        for (base, dir, expected) in [
            (None, r"\\?\C:\work\.\repo\", "C:/work/repo"),
            (Some(r"D:\work\app"), r"..\src", "D:/work/src"),
            (Some("C:/"), r"..\..", "C:/"),
            (None, r"\\?\UNC\server\share\..\repo", "//server/share/repo"),
            (Some("/work"), "../src/", "/src"),
            (None, "/../../", "/"),
        ] {
            assert_eq!(normalize_cwd(base, dir).as_deref(), Some(expected));
        }
        assert_eq!(normalize_cwd(None, "relative"), None);
    }
}
