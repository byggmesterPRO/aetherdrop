//! Native Win32 + Direct2D + DirectWrite UI for AetherDrop:
//! Design tokens (Light/Dark/Glass/HighContrast), radial wheel geometry & hit-testing,
//! per-pixel transparent layered RadialWheel, ToastManager, TrayFlyout, PointerHint,
//! InputLockBadge, ShelfWindow, and SettingsWindow.

pub mod custom_action_dialog;
pub mod d2d_ui;
pub mod dialogs;
pub mod geometry;
pub mod guide_window;
pub mod info_window;
pub mod settings_window;
pub mod surfaces;
pub mod toast_window;
pub mod tokens;
pub mod tray_flyout;
pub mod wheel;

pub use custom_action_dialog::open_modern_custom_action_dialog;
pub use dialogs::{
    file_display_name, open_custom_action_dialog, open_exact_size_dialog, open_file_info_dialog,
    open_photo_edit_dialog, open_trim_dialog, pick_file_dialog, pick_folder_dialog, show_info_box,
    FileInfoAction, PhotoEditParams,
};
pub use geometry::{HitResult, WheelGeometry, WheelPlacement, DWELL_MS};
pub use guide_window::open_guide_async;
pub use info_window::{open_modern_file_info, FileInfoModel, InfoProgressEvent};
pub use settings_window::{open_settings_async, open_settings_dialog, SettingsEvent};
pub use surfaces::{
    InputLockBadge, PointerHint, SettingsWindow, ShelfWindow, ToastKind, ToastManager, ToastSpec,
    TrayCommand, TrayFlyout,
};
pub use toast_window::{show_toast_popup, ToastService};
pub use tokens::{ColorRgba, ThemePalette};
pub use wheel::{RadialWheel, WheelInputEvent, WheelState};
