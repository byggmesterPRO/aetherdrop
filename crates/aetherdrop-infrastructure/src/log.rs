use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use chrono::Local;
use parking_lot::Mutex;

use crate::paths::AppPaths;

static DETAILED: AtomicBool = AtomicBool::new(false);
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Privacy-preserving daily rolling log (`aetherdrop-yyyyMMdd.log`, keeps 7 files).
pub struct AppLog;

impl AppLog {
    pub const KEEP_DAYS: usize = 7;

    pub fn set_detailed(enabled: bool) {
        DETAILED.store(enabled, Ordering::Relaxed);
    }

    pub fn is_detailed() -> bool {
        DETAILED.load(Ordering::Relaxed)
    }

    /// Redacts file paths to `<.ext file>` unless detailed logging is enabled.
    pub fn redact_path(path: &Path) -> String {
        if Self::is_detailed() {
            return path.display().to_string();
        }
        match path.extension().and_then(|e| e.to_str()) {
            Some(ext) if !ext.is_empty() => format!("<.{} file>", ext.to_lowercase()),
            _ => "<file>".to_string(),
        }
    }

    pub fn info(msg: &str) {
        Self::write_line("INF", msg);
    }

    pub fn warn(msg: &str) {
        Self::write_line("WRN", msg);
    }

    pub fn error(msg: &str) {
        Self::write_line("ERR", msg);
    }

    fn write_line(level: &str, msg: &str) {
        let _guard = WRITE_LOCK.lock();
        let dir = AppPaths::logs_directory();
        if fs::create_dir_all(&dir).is_err() {
            return;
        }
        let now = Local::now();
        let file_path = dir.join(format!("aetherdrop-{}.log", now.format("%Y%m%d")));
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&file_path) {
            let _ = writeln!(f, "{} [{}] {}", now.format("%H:%M:%S%.3f"), level, msg);
        }
        Self::prune(&dir);
    }

    fn prune(dir: &Path) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut logs: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with("aetherdrop-") && n.ends_with(".log"))
                    .unwrap_or(false)
            })
            .collect();
        logs.sort();
        if logs.len() > Self::KEEP_DAYS {
            let drop_count = logs.len() - Self::KEEP_DAYS;
            for old in logs.into_iter().take(drop_count) {
                let _ = fs::remove_file(old);
            }
        }
    }
}
