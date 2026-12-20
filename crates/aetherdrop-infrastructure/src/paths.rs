use std::path::PathBuf;

/// Standard Windows application directories matching the C# AetherDrop layout.
pub struct AppPaths;

impl AppPaths {
    pub fn roaming_directory() -> PathBuf {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("AetherDrop")
    }

    pub fn local_directory() -> PathBuf {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("AetherDrop")
    }

    pub fn settings_file() -> PathBuf {
        Self::roaming_directory().join("settings.json")
    }

    pub fn backups_directory() -> PathBuf {
        Self::roaming_directory().join("backups")
    }

    pub fn logs_directory() -> PathBuf {
        Self::local_directory().join("logs")
    }

    pub fn clipboard_directory() -> PathBuf {
        Self::local_directory().join("Clipboard")
    }
}
