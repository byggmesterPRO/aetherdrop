use std::fs;
use std::io;
use std::path::PathBuf;

use chrono::{DateTime, Utc};

use crate::paths::AppPaths;
use crate::settings::{AppSettings, SettingsStore};

#[derive(Debug, Clone)]
pub struct SettingsBackup {
    pub path: PathBuf,
    pub taken: DateTime<Utc>,
    pub reason: String,
}

/// Keeps the newest 10 timestamped backups in `%APPDATA%\AetherDrop\backups`.
pub struct SettingsBackups;

impl SettingsBackups {
    pub const MAX_BACKUPS: usize = 10;

    pub fn take(settings: &AppSettings, reason: &str) -> io::Result<PathBuf> {
        let dir = AppPaths::backups_directory();
        fs::create_dir_all(&dir)?;
        let stamp = Utc::now().format("%Y%m%d-%H%M%S");
        let safe_reason: String = reason
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
            .collect();
        let path = dir.join(format!("settings {stamp} {safe_reason}.json"));
        SettingsStore::save_to(&path, settings)?;
        Self::prune();
        Ok(path)
    }

    pub fn list() -> Vec<SettingsBackup> {
        let dir = AppPaths::backups_directory();
        let Ok(entries) = fs::read_dir(&dir) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let taken = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .map(DateTime::<Utc>::from)
                .unwrap_or_else(Utc::now);
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("backup");
            let reason = stem.split_whitespace().skip(2).collect::<Vec<_>>().join(" ");
            out.push(SettingsBackup {
                path,
                taken,
                reason: if reason.is_empty() { "manual".to_string() } else { reason },
            });
        }
        out.sort_by(|a, b| b.taken.cmp(&a.taken));
        out
    }

    fn prune() {
        let list = Self::list();
        for old in list.into_iter().skip(Self::MAX_BACKUPS) {
            let _ = fs::remove_file(old.path);
        }
    }
}
