use std::io;
use std::path::{Component, Path, PathBuf};

pub fn canonicalize_path(path: &Path) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// Canonicalize the path when it exists, otherwise the deepest existing
/// ancestor with the missing tail appended.
pub fn canonical_or_normalize(path: &Path) -> PathBuf {
    if let Ok(canonical) = dunce::canonicalize(path) {
        return canonical;
    }
    let mut suffix = Vec::new();
    let mut cursor = path.to_path_buf();
    while !cursor.exists() {
        let Some(name) = cursor.file_name().map(|name| name.to_os_string()) else {
            break;
        };
        suffix.push(name);
        if !cursor.pop() {
            break;
        }
    }
    let mut base = dunce::canonicalize(&cursor).unwrap_or_else(|_| normalize(&cursor));
    for name in suffix.into_iter().rev() {
        base.push(name);
    }
    base
}

fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn home_dir() -> Option<PathBuf> {
    crate::compat::paths::home_dir()
}

fn unify_separators(raw: &str) -> String {
    raw.replace('\\', "/")
}

#[cfg_attr(not(windows), allow(dead_code))]
fn strip_prefix_ci<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if path.len() >= prefix.len() && path[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&path[prefix.len()..])
    } else {
        None
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn windows_drive_path(drive: char, rest: &str) -> String {
    let rest = rest.trim_start_matches('/');
    if rest.is_empty() {
        format!("{}:/", drive.to_ascii_uppercase())
    } else {
        format!("{}:/{rest}", drive.to_ascii_uppercase())
    }
}

#[cfg_attr(not(windows), allow(dead_code))]
fn remap_windows_prefix(path: &str) -> String {
    for prefix in ["/cygdrive/", "/mnt/"] {
        if let Some(rest) = strip_prefix_ci(path, prefix) {
            let mut chars = rest.chars();
            if let (Some(drive), Some('/')) = (chars.next(), chars.next()) {
                if drive.is_ascii_alphabetic() {
                    return windows_drive_path(drive, chars.as_str());
                }
            }
        }
    }
    let bytes = path.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() {
        if bytes[2] == b'/' {
            return windows_drive_path(bytes[1] as char, &path[3..]);
        }
        if bytes[2] == b':' {
            return remap_windows_prefix(&path[1..]);
        }
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        if bytes.len() == 2 {
            return windows_drive_path(bytes[0] as char, "");
        }
        if bytes[2] != b'/' {
            return windows_drive_path(bytes[0] as char, &path[2..]);
        }
    }
    path.to_string()
}

fn apply_windows_map(path: &str) -> String {
    #[cfg(windows)]
    {
        remap_windows_prefix(path)
    }
    #[cfg(not(windows))]
    {
        path.to_string()
    }
}

pub fn expand_user(input: &str) -> PathBuf {
    let unified = unify_separators(input.trim());
    if unified == "~" {
        return home_dir().unwrap_or_else(|| PathBuf::from("~"));
    }
    if let Some(rest) = unified.strip_prefix("~/") {
        if let Some(home) = home_dir() {
            return if rest.is_empty() {
                home
            } else {
                home.join(rest)
            };
        }
    }
    PathBuf::from(apply_windows_map(&unified))
}

pub fn sanitize_path(raw: &str) -> PathBuf {
    expand_user(raw)
}

pub fn resolve_tool_path(raw: &str, workspace: Option<&Path>) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return workspace.map(Path::to_path_buf).ok_or_else(|| {
            "Workspace is not set; pass an absolute path or configure the workspace.".into()
        });
    }
    let candidate = sanitize_path(trimmed);
    if candidate.is_absolute() {
        return Ok(candidate);
    }
    match workspace {
        Some(root) => Ok(root.join(candidate)),
        None => {
            Err("Workspace is not set; pass an absolute path or configure the workspace.".into())
        }
    }
}

pub fn relative_to_workspace(path: &Path, workspace: Option<&Path>) -> String {
    let path_str = path.to_string_lossy();
    if let Some(root) = workspace {
        let root_str = root.to_string_lossy();
        let root_trim = root_str.trim_end_matches(['/', '\\']);
        if let Some(rest) = path_str.strip_prefix(&*root_str) {
            let rest = rest.trim_start_matches(['/', '\\']);
            if !rest.is_empty() {
                return rest.to_owned();
            }
        }
        if let Some(rest) = path_str.strip_prefix(root_trim) {
            let rest = rest.trim_start_matches(['/', '\\']);
            if !rest.is_empty() {
                return rest.to_owned();
            }
        }
    }
    path_str.into_owned()
}

pub fn workspace_from_app(app: &tauri::AppHandle) -> Option<PathBuf> {
    use tauri::Manager;
    app.state::<crate::LocalWorkspace>()
        .path
        .lock()
        .ok()
        .and_then(|guard| guard.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unify_mixed_separators() {
        let path = sanitize_path(r"foo/bar\baz");
        assert_eq!(path, PathBuf::from("foo/bar/baz"));
    }

    #[test]
    fn expand_user_handles_home() {
        let original_home = std::env::var_os("HOME");
        let original_profile = std::env::var_os("USERPROFILE");
        std::env::set_var("HOME", "/tmp/home");
        std::env::remove_var("USERPROFILE");
        assert_eq!(expand_user("~"), PathBuf::from("/tmp/home"));
        assert_eq!(expand_user("~/docs"), PathBuf::from("/tmp/home/docs"));
        assert_eq!(expand_user(r"~\docs"), PathBuf::from("/tmp/home/docs"));
        assert_eq!(expand_user("/abs/path"), PathBuf::from("/abs/path"));
        match original_home {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        match original_profile {
            Some(value) => std::env::set_var("USERPROFILE", value),
            None => std::env::remove_var("USERPROFILE"),
        }
    }

    #[test]
    fn remap_windows_unix_prefixes() {
        assert_eq!(remap_windows_prefix("/c/Users/me"), "C:/Users/me");
        assert_eq!(remap_windows_prefix("/C:/Users/me"), "C:/Users/me");
        assert_eq!(remap_windows_prefix("/cygdrive/c/Users/me"), "C:/Users/me");
        assert_eq!(remap_windows_prefix("/mnt/c/Users/me"), "C:/Users/me");
        assert_eq!(remap_windows_prefix("C:foo/bar"), "C:/foo/bar");
        assert_eq!(remap_windows_prefix("C:/already"), "C:/already");
    }

    #[test]
    fn resolve_relative_joins_workspace() {
        let root = PathBuf::from("/workspace");
        let resolved = resolve_tool_path("src\\lib\\mod.rs", Some(&root)).unwrap();
        assert_eq!(resolved, root.join("src/lib/mod.rs"));
    }

    #[test]
    fn resolve_empty_uses_workspace() {
        let root = PathBuf::from("/workspace");
        let resolved = resolve_tool_path("  ", Some(&root)).unwrap();
        assert_eq!(resolved, root);
    }

    #[test]
    fn relative_to_workspace_strips_root() {
        let root = PathBuf::from("/workspace");
        let path = root.join("src/lib.rs");
        assert_eq!(relative_to_workspace(&path, Some(&root)), "src/lib.rs");
    }
}
