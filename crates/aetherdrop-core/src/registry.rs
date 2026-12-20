use std::sync::Arc;

use crate::file_set::FileSet;
use crate::loc::Loc;
use crate::operations::{OperationDescriptor, OperationMode, OperationProvider};

/// Central registry of all operation providers, responsible for querying,
/// localizing, ordering, and dispatching operations.
pub struct OperationRegistry {
    providers: Vec<Arc<dyn OperationProvider>>,
}

impl OperationRegistry {
    pub fn new(providers: Vec<Arc<dyn OperationProvider>>) -> Self {
        Self { providers }
    }

    pub fn providers(&self) -> &[Arc<dyn OperationProvider>] {
        &self.providers
    }

    /// Queries all providers for operations applicable to `files` in `mode`,
    /// localizes labels/descriptions, and sorts by `(order, label)`.
    pub fn query(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if files.is_empty() {
            return Vec::new();
        }
        let mut results = Vec::new();
        for provider in &self.providers {
            for op in provider.get_operations(files, mode) {
                results.push(self.localize(op));
            }
        }
        results.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.label.cmp(&b.label)));
        results
    }

    /// Localizes user-facing strings on an operation descriptor via `Loc`.
    pub fn localize(&self, mut op: OperationDescriptor) -> OperationDescriptor {
        op.label = Loc::t(&op.label);
        op.drop_text = Loc::t(&op.drop_text);
        op.progress_title = Loc::t(&op.progress_title);
        if let Some(ref mut done) = op.done_title {
            *done = Loc::t(done);
        }
        if let Some(ref mut group) = op.group {
            group.label = Loc::t(&group.label);
        }
        op
    }

    pub fn provider_for(&self, op: &OperationDescriptor) -> Option<Arc<dyn OperationProvider>> {
        self.providers
            .iter()
            .find(|p| p.id() == op.provider_id)
            .cloned()
    }

    pub fn describe_all_capabilities(&self) -> Vec<(String, Vec<String>)> {
        self.providers
            .iter()
            .map(|p| (p.id().to_string(), p.describe_capabilities()))
            .filter(|(_, caps)| !caps.is_empty())
            .collect()
    }
}
