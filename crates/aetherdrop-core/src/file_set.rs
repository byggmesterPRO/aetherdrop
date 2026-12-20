use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// Deduplicated, normalized collection of input file/folder paths.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileSet {
    paths: Vec<PathBuf>,
}

impl FileSet {
    pub fn empty() -> Self {
        Self { paths: Vec::new() }
    }

    pub fn from_paths<I, P>(iter: I) -> Self
    where
        I: IntoIterator<Item = P>,
        P: Into<PathBuf>,
    {
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for p in iter {
            let pb = p.into();
            if pb.as_os_str().is_empty() {
                continue;
            }
            let normalized = normalize_path(&pb);
            let key = normalized.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                paths.push(normalized);
            }
        }
        Self { paths }
    }

    pub fn is_empty(&self) -> bool {
        self.paths.is_empty()
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    pub fn paths(&self) -> &[PathBuf] {
        &self.paths
    }

    pub fn iter(&self) -> std::slice::Iter<'_, PathBuf> {
        self.paths.iter()
    }

    pub fn first(&self) -> Option<&PathBuf> {
        self.paths.first()
    }

    /// Lowercase dotted extensions (e.g. `".png"`, `".jpg"`) across all files.
    pub fn extensions(&self) -> BTreeSet<String> {
        self.paths
            .iter()
            .filter_map(|p| extension_of(p))
            .collect()
    }

    pub fn all<F>(&self, predicate: F) -> bool
    where
        F: Fn(&Path) -> bool,
    {
        !self.paths.is_empty() && self.paths.iter().all(|p| predicate(p))
    }

    pub fn any<F>(&self, predicate: F) -> bool
    where
        F: Fn(&Path) -> bool,
    {
        self.paths.iter().any(|p| predicate(p))
    }

    pub fn all_files(&self) -> bool {
        self.all(|p| p.is_file())
    }

    pub fn any_dir(&self) -> bool {
        self.paths.iter().any(|p| p.is_dir())
    }

    /// Lowercase dotted extension of a path, e.g. `".png"`.
    pub fn ext_of(path: &Path) -> Option<String> {
        extension_of(path)
    }
}

fn extension_of(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{}", e.to_lowercase()))
}

fn normalize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deduplicates_case_insensitively() {
        let fs = FileSet::from_paths(["C:\\Temp\\A.PNG", "c:\\temp\\a.png", "C:\\Temp\\b.jpg"]);
        assert_eq!(fs.len(), 2);
        let exts = fs.extensions();
        assert!(exts.contains(".png"));
        assert!(exts.contains(".jpg"));
    }
}
