use std::path::PathBuf;

use tauri::AppHandle;

const CRASH_FILE: &str = "crash.log";
const MAX_LOG_BYTES: usize = 256 * 1024;

/// Where the crash records live.
pub fn log_path(app: &AppHandle) -> Option<PathBuf> {
    Some(crate::paths::app_data_dir(app).ok()?.join(CRASH_FILE))
}

/// Append a record to the crash log. The app detaches from the terminal, so the
/// file is the only place a crash survives.
pub fn record(app: &AppHandle, text: &str) {
    let Some(path) = log_path(app) else { return };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut existing = std::fs::read_to_string(&path).unwrap_or_default();
    if existing.len() > MAX_LOG_BYTES {
        let mut cut = existing.len() - MAX_LOG_BYTES;
        while cut < existing.len() && !existing.is_char_boundary(cut) {
            cut += 1;
        }
        let cut = existing[cut..]
            .find('\n')
            .map(|index| cut + index + 1)
            .unwrap_or(cut);
        existing = existing[cut..].to_string();
    }
    let stamp = chrono::Utc::now().to_rfc3339();
    let entry = format!("\n=== {stamp} ===\n{text}\n");
    if let Err(error) = std::fs::write(&path, format!("{existing}{entry}")) {
        eprintln!("k-agent crash log: {error}");
    }
}

/// Keep a record of every panic.
pub fn install(app: AppHandle) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|value| format!("{}:{}:{}", value.file(), value.line(), value.column()))
            .unwrap_or_else(|| "unknown".to_string());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|value| (*value).to_string())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "the panic payload is not a string".to_string());
        let backtrace = std::backtrace::Backtrace::capture();
        record(
            &app,
            &format!("panic at {location}\n{message}\n{backtrace}\n"),
        );
        previous(info);
    }));
}
