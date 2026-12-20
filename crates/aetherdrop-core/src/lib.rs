//! Pure domain contracts, operation registry, wheel menu/filter/order/memory,
//! collision-safe atomic output, undo tracking, metadata types, web links,
//! plain-language error mapping, and 7-language localization.

pub mod custom_actions;
pub mod file_set;
pub mod inputs;
pub mod links;
pub mod loc;
pub mod menu;
pub mod metadata;
pub mod operations;
pub mod plain_error;
pub mod registry;
pub mod safe_output;
pub mod undo;

pub use custom_actions::{
    expand_template, has_file_placeholder, quote_win_arg, CustomActionKind, CustomWheelAction,
};
pub use file_set::FileSet;
pub use inputs::{ExactSize, TrimRange};
pub use links::{ClipboardCaptures, WebLink};
pub use loc::{LanguageInfo, Loc};
pub use menu::{
    OperationMenu, WheelCatalogBuilder, WheelCategory, WheelChoice, WheelEntry, WheelFilter,
    WheelMemory, WheelModeSection, WheelOrder,
};
pub use metadata::{
    ExifToolResult, ExifToolTag, MetadataEdit, MetadataField, MetadataFieldKind, MetadataSnapshot,
};
pub use operations::{
    CancellationToken, FileOutcome, OperationContext, OperationDescriptor, OperationGroup,
    OperationInput, OperationMode, OperationProvider, OutcomeStatus, OutputLocation, OutputOptions,
    ShellIntegration, SizeEstimator,
};
pub use plain_error::PlainError;
pub use registry::OperationRegistry;
pub use safe_output::SafeOutput;
pub use undo::Undo;
