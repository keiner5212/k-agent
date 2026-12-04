use std::path::{Path, PathBuf};

use tauri::{AppHandle, Manager};

pub const APP_CONFIG_DIR: &str = ".k-agent";

pub fn home_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().home_dir().map_err(|error| error.to_string())
}

pub fn config_root(home: &Path) -> PathBuf {
    home.join(APP_CONFIG_DIR)
}

pub fn config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    Ok(config_root(&home_dir(app)?))
}

pub fn config_file(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    Ok(config_dir(app)?.join(name))
}

pub fn app_data_dir(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|error| error.to_string())
}

pub fn app_data_file(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    Ok(app_data_dir(app)?.join(name))
}

/// The app data dir before the app exists, for the settings read at startup.
pub fn app_data_dir_for_identifier(identifier: &str) -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join(identifier))
}

pub fn tool_cache_dir(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let path = app_data_dir(app)?.join("cache").join(name);
    std::fs::create_dir_all(&path).map_err(|error| error.to_string())?;
    Ok(path)
}

pub fn set_user_private(path: &Path) {
    crate::compat::paths::set_user_private(path);
}

/// Write the file whole or not at all.
///
/// The text goes to a file of its own next to the target and the target is
/// replaced with a rename, so a failure never leaves a half written file. The
/// mode of the file that is replaced is kept. A private file is restricted to
/// the current user before it takes the name of the target.
pub fn write_atomic(path: &Path, contents: &str, private: bool) -> Result<(), String> {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let name = path
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    // Two writes of the same file can overlap. The temp name is unique.
    let unique = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let temp = path.with_file_name(format!(
        ".{name}.{}.{unique}.k-agent-write",
        std::process::id()
    ));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let written = (|| {
        use std::io::Write;
        let mut file = options.open(&temp)?;
        file.write_all(contents.as_bytes())
    })();
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    if private {
        set_user_private(&temp);
    } else if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&temp, meta.permissions());
    }
    if let Err(error) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(error.to_string());
    }
    Ok(())
}
