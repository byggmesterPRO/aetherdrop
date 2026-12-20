use std::collections::HashSet;
use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};

use crate::file_set::FileSet;
use crate::operations::{FileOutcome, OperationDescriptor, OutcomeStatus};

/// Determines which newly-created output files can safely be undone (recycled).
/// Originals are never included in undo targets.
pub struct Undo;

impl Undo {
    pub fn is_undoable(op: &OperationDescriptor) -> bool {
        !op.id.starts_with("action.move-to") && !op.id.starts_with("action.rename")
    }

    pub fn targets(
        op: &OperationDescriptor,
        sources: &FileSet,
        outcomes: &[FileOutcome],
        job_created_utc: DateTime<Utc>,
    ) -> Vec<PathBuf> {
        if !Self::is_undoable(op) {
            return Vec::new();
        }
        let source_keys: HashSet<String> = sources
            .iter()
            .map(|p| p.to_string_lossy().to_lowercase())
            .collect();
        let threshold = job_created_utc - chrono::Duration::seconds(2);

        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for outcome in outcomes {
            if outcome.status != OutcomeStatus::Succeeded {
                continue;
            }
            let Some(ref output) = outcome.output else {
                continue;
            };
            let key = output.to_string_lossy().to_lowercase();
            if source_keys.contains(&key) || !seen.insert(key) {
                continue;
            }
            if !output.exists() {
                continue;
            }
            if let Ok(meta) = std::fs::metadata(output) {
                if let Ok(modified) = meta.modified() {
                    let dt: DateTime<Utc> = modified.into();
                    if dt < threshold {
                        continue;
                    }
                }
            }
            let _ = Duration::from_secs(2);
            out.push(output.clone());
        }
        out
    }
}
