use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

/// Collision-safe, atomic file output helper.
/// Writes to a temporary `.aetherdrop-*` file in the target directory, validates,
/// and atomically renames to a non-colliding path (`name.ext`, `name (2).ext`, ...).
pub struct SafeOutput;

impl SafeOutput {
    pub const TEMP_PREFIX: &'static str = ".aetherdrop-";

    /// Finds a non-colliding destination path inside `dir` for `stem` + `ext` (e.g. `".jpg"`).
    pub fn free_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
        let clean_ext = if ext.is_empty() || ext.starts_with('.') {
            ext.to_string()
        } else {
            format!(".{ext}")
        };
        let candidate = dir.join(format!("{stem}{clean_ext}"));
        if !candidate.exists() {
            return candidate;
        }
        for n in 2..=999 {
            let next = dir.join(format!("{stem} ({n}){clean_ext}"));
            if !next.exists() {
                return next;
            }
        }
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        dir.join(format!("{stem} ({stamp}){clean_ext}"))
    }

    /// Writes output atomically using a temp file in `dir`, then renames to a collision-free name.
    pub fn write<F>(dir: &Path, stem: &str, ext: &str, writer: F) -> io::Result<PathBuf>
    where
        F: FnOnce(&Path) -> io::Result<()>,
    {
        fs::create_dir_all(dir)?;
        let target = Self::free_path(dir, stem, ext);
        Self::write_to_path(&target, true, writer)
    }

    /// Writes to an exact target path (finding a collision-free sibling if it already exists),
    /// using an adjacent `.aetherdrop-*` temp file so originals are never corrupted or overwritten.
    pub fn write_to_path<F>(
        desired: &Path,
        temp_keeps_extension: bool,
        writer: F,
    ) -> io::Result<PathBuf>
    where
        F: FnOnce(&Path) -> io::Result<()>,
    {
        let dir = desired
            .parent()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "target has no parent"))?;
        fs::create_dir_all(dir)?;

        let stem = desired
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("output");
        let ext = desired
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| format!(".{e}"))
            .unwrap_or_default();

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let temp_name = if temp_keeps_extension && !ext.is_empty() {
            format!("{}{nonce}{ext}", Self::TEMP_PREFIX)
        } else {
            format!("{}{nonce}.tmp", Self::TEMP_PREFIX)
        };
        let temp_path = dir.join(temp_name);

        if let Err(err) = writer(&temp_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }

        if !temp_path.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "operation did not produce an output file",
            ));
        }

        let final_path = if desired.exists() {
            Self::free_path(dir, stem, &ext)
        } else {
            desired.to_path_buf()
        };

        if let Err(err) = fs::rename(&temp_path, &final_path) {
            let _ = fs::remove_file(&temp_path);
            return Err(err);
        }

        Ok(final_path)
    }

    /// Creates a collision-free folder inside `dir` (e.g. `archive`, `archive (2)`).
    pub fn write_folder<F>(dir: &Path, name: &str, writer: F) -> io::Result<PathBuf>
    where
        F: FnOnce(&Path) -> io::Result<()>,
    {
        fs::create_dir_all(dir)?;
        let final_dir = Self::free_path(dir, name, "");
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let temp_dir = dir.join(format!("{}{nonce}", Self::TEMP_PREFIX));
        fs::create_dir_all(&temp_dir)?;

        if let Err(err) = writer(&temp_dir) {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(err);
        }

        if let Err(err) = fs::rename(&temp_dir, &final_dir) {
            let _ = fs::remove_dir_all(&temp_dir);
            return Err(err);
        }

        Ok(final_dir)
    }

    /// Computes lowercase hex SHA-256 digest of a file.
    pub fn sha256(path: &Path) -> io::Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let digest = hasher.finalize();
        Ok(digest.iter().map(|b| format!("{b:02x}")).collect())
    }

    /// Finds any leftover `.aetherdrop-*` temp files in `dir`.
    pub fn leftover_temps(dir: &Path) -> Vec<PathBuf> {
        let Ok(entries) = fs::read_dir(dir) else {
            return Vec::new();
        };
        entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.starts_with(Self::TEMP_PREFIX))
                    .unwrap_or(false)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_never_overwrites_existing() {
        let dir = std::env::temp_dir().join(format!(
            "aetherdrop-safeoutput-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let first = SafeOutput::write(&dir, "photo", ".txt", |p| fs::write(p, b"one")).unwrap();
        let second = SafeOutput::write(&dir, "photo", ".txt", |p| fs::write(p, b"two")).unwrap();

        assert_eq!(first.file_name().unwrap(), "photo.txt");
        assert_eq!(second.file_name().unwrap(), "photo (2).txt");
        assert_eq!(fs::read_to_string(&first).unwrap(), "one");
        assert_eq!(fs::read_to_string(&second).unwrap(), "two");
        assert!(SafeOutput::leftover_temps(&dir).is_empty());

        let _ = fs::remove_dir_all(&dir);
    }
}
