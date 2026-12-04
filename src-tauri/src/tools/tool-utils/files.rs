use std::path::Path;

/// Write the file whole or not at all. The mode of the file that is replaced is kept.
pub fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    crate::paths::write_atomic(path, content, false)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn write_atomic_keeps_the_mode_of_the_file() {
        let dir = std::env::temp_dir().join(format!("k-agent-atomic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("script.sh");
        std::fs::write(&path, "old").unwrap();
        let before = std::fs::metadata(&path).unwrap().permissions().mode();
        write_atomic(&path, "new").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let after = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(after & 0o7777, before & 0o7777);
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().to_string())
            .filter(|name| name.contains("k-agent-write"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
