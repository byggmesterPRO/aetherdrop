use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::file_set::FileSet;
use crate::inputs::{ExactSize, TrimRange};
use crate::metadata::MetadataEdit;

/// Top-level wheel modes cycled by the trigger key (Shift/Ctrl) or hub click.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OperationMode {
    Convert = 0,
    Tools = 1,
    Actions = 2,
}

impl OperationMode {
    pub const ALL: [OperationMode; 3] = [
        OperationMode::Convert,
        OperationMode::Tools,
        OperationMode::Actions,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn next(self) -> Self {
        match self {
            Self::Convert => Self::Tools,
            Self::Tools => Self::Actions,
            Self::Actions => Self::Convert,
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Convert => "Convert",
            Self::Tools => "Tools",
            Self::Actions => "Actions",
        }
    }
}

/// Per-file execution status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OutcomeStatus {
    Succeeded,
    Skipped,
    Failed,
    Canceled,
}

/// Where converted/processed files are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum OutputLocation {
    #[default]
    BesideOriginal,
    Folder,
}

/// Grouping metadata for collapsible wheel slices (e.g. Compress, Resize, Copy to).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OperationGroup {
    pub id: String,
    pub label: String,
    pub glyph: Option<String>,
    pub mirror_glyph: bool,
}

impl OperationGroup {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            glyph: None,
            mirror_glyph: false,
        }
    }

    pub fn with_glyph(mut self, glyph: impl Into<String>) -> Self {
        self.glyph = Some(glyph.into());
        self
    }

    pub fn with_mirror(mut self, mirror: bool) -> Self {
        self.mirror_glyph = mirror;
        self
    }
}

/// Describes a single slice or sub-group option on the radial wheel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperationDescriptor {
    pub id: String,
    pub provider_id: String,
    pub mode: OperationMode,
    pub label: String,
    pub glyph: Option<String>,
    pub drop_text: String,
    pub drop_insert: String,
    pub progress_title: String,
    pub order: i32,
    pub mirror_glyph: bool,
    pub group: Option<OperationGroup>,
    pub needs_input: bool,
    pub done_title: Option<String>,
}

impl OperationDescriptor {
    pub const GROUP_PREFIX: &'static str = "group.";

    pub fn is_group_header(&self) -> bool {
        self.id.starts_with(Self::GROUP_PREFIX)
    }

    pub fn group_header_id(&self) -> Option<&str> {
        self.id.strip_prefix(Self::GROUP_PREFIX)
    }
}

/// Result of running an operation on a single source file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileOutcome {
    pub source: PathBuf,
    pub status: OutcomeStatus,
    pub output: Option<PathBuf>,
    pub message: Option<String>,
}

impl FileOutcome {
    pub fn succeeded(source: impl Into<PathBuf>, output: Option<PathBuf>) -> Self {
        Self {
            source: source.into(),
            status: OutcomeStatus::Succeeded,
            output,
            message: None,
        }
    }

    pub fn succeeded_with_message(
        source: impl Into<PathBuf>,
        output: Option<PathBuf>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            source: source.into(),
            status: OutcomeStatus::Succeeded,
            output,
            message: Some(message.into()),
        }
    }

    pub fn skipped(source: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            status: OutcomeStatus::Skipped,
            output: None,
            message: Some(message.into()),
        }
    }

    pub fn failed(source: impl Into<PathBuf>, message: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            status: OutcomeStatus::Failed,
            output: None,
            message: Some(message.into()),
        }
    }

    pub fn canceled(source: impl Into<PathBuf>) -> Self {
        Self {
            source: source.into(),
            status: OutcomeStatus::Canceled,
            output: None,
            message: Some("Canceled".to_string()),
        }
    }
}

/// Output directory resolution options.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OutputOptions {
    pub location: OutputLocation,
    pub folder: Option<PathBuf>,
}

impl OutputOptions {
    pub fn beside_original() -> Self {
        Self {
            location: OutputLocation::BesideOriginal,
            folder: None,
        }
    }

    pub fn in_folder(folder: impl Into<PathBuf>) -> Self {
        Self {
            location: OutputLocation::Folder,
            folder: Some(folder.into()),
        }
    }

    /// Resolves the output directory for a given source file.
    pub fn directory_for(&self, source: &Path) -> PathBuf {
        if self.location == OutputLocation::Folder {
            if let Some(ref dir) = self.folder {
                if !dir.as_os_str().is_empty() {
                    return dir.clone();
                }
            }
        }
        source
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

/// Cooperative cancellation token shared across a job's execution.
#[derive(Debug, Clone, Default)]
pub struct CancellationToken {
    canceled: Arc<AtomicBool>,
}

impl CancellationToken {
    pub fn new() -> Self {
        Self {
            canceled: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.canceled.store(true, Ordering::SeqCst);
    }

    pub fn is_canceled(&self) -> bool {
        self.canceled.load(Ordering::SeqCst)
    }
}

/// Typed interactive input gathered by UI dialogs for `NeedsInput` operations.
#[derive(Debug, Clone)]
pub enum OperationInput {
    Trim(TrimRange),
    ExactSize(ExactSize),
    Metadata(MetadataEdit),
    TargetFolder(PathBuf),
    EditedImageRgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Text(String),
}

/// Abstraction over OS shell actions so Core/Tools remain testable without Win32 UI.
pub trait ShellIntegration: Send + Sync {
    fn set_clipboard_text(&self, text: &str) -> Result<(), String>;
    fn reveal(&self, paths: &[PathBuf]) -> Result<(), String>;
    fn share(&self, paths: &[PathBuf]) -> Result<(), String>;
    fn float_files(&self, paths: &[PathBuf]) -> Result<(), String>;
    fn recycle(&self, paths: &[PathBuf]) -> Result<(), String>;
    fn copy_image(&self, path: &Path) -> Result<(), String>;
    fn copy_files(&self, paths: &[PathBuf]) -> Result<(), String>;
    fn open_url(&self, url: &str) -> Result<(), String>;
}

/// No-op shell integration useful for tests and headless verification.
#[derive(Debug, Default)]
pub struct NullShellIntegration;

impl ShellIntegration for NullShellIntegration {
    fn set_clipboard_text(&self, _text: &str) -> Result<(), String> {
        Ok(())
    }
    fn reveal(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn share(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn float_files(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn recycle(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn copy_image(&self, _path: &Path) -> Result<(), String> {
        Ok(())
    }
    fn copy_files(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn open_url(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Callback for reporting fractional progress (0.0..=1.0) within a file.
pub type FractionCallback = Arc<dyn Fn(f32) + Send + Sync>;

/// Runtime context passed to `OperationProvider::execute`.
#[derive(Clone)]
pub struct OperationContext {
    pub output: OutputOptions,
    pub link_download_folder: Option<PathBuf>,
    pub jpeg_quality: u8,
    pub shell: Arc<dyn ShellIntegration>,
    pub report_file_fraction: Option<FractionCallback>,
    pub input: Option<OperationInput>,
    pub copy_result_to_clipboard: bool,
}

impl OperationContext {
    pub fn new(shell: Arc<dyn ShellIntegration>) -> Self {
        Self {
            output: OutputOptions::beside_original(),
            link_download_folder: None,
            jpeg_quality: 92,
            shell,
            report_file_fraction: None,
            input: None,
            copy_result_to_clipboard: false,
        }
    }

    pub fn report_fraction(&self, fraction: f32) {
        if let Some(ref cb) = self.report_file_fraction {
            cb(fraction.clamp(0.0, 1.0));
        }
    }
}

/// Contract implemented by all 16 conversion, tool, and action providers.
pub trait OperationProvider: Send + Sync {
    fn id(&self) -> &str;

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor>;

    fn execute(
        &self,
        op: &OperationDescriptor,
        files: &FileSet,
        ctx: &OperationContext,
        report: &dyn Fn(FileOutcome),
        cancel: &CancellationToken,
    );

    fn describe_capabilities(&self) -> Vec<String> {
        Vec::new()
    }

    fn as_size_estimator(&self) -> Option<&dyn SizeEstimator> {
        None
    }
}

/// Optional interface for providers that can estimate output byte sizes in the background.
pub trait SizeEstimator: Send + Sync {
    fn estimate_sizes(&self, file: &Path, ctx: &OperationContext) -> Vec<(String, u64)>;
}
