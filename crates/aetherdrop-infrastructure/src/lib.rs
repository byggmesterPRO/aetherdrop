//! Application paths, JSON settings store, automatic backups, portable `ODS1.`
//! settings sync, shortcut key-combo parser, daily redacted logging, and
//! GitHub Releases update verification.

pub mod backups;
pub mod key_combo;
pub mod log;
pub mod paths;
pub mod settings;
pub mod sync;
pub mod updates;

pub use backups::{SettingsBackup, SettingsBackups};
pub use key_combo::{KeyCombo, MouseButtonShortcut};
pub use log::AppLog;
pub use aetherdrop_core::{CustomActionKind, CustomWheelAction};
pub use paths::AppPaths;
pub use settings::{AppSettings, AppTheme, SettingsStore, SleepApp, TriggerKey, WheelSize};
pub use sync::SettingsSync;
pub use updates::{ReleaseInfo, SemVersion, UpdateService};

pub const GITHUB_URL: &str = "https://github.com/xyris-co/aetherdrop";
pub const COMMUNITY_INVITE_URL: &str = "https://github.com/xyris-co/aetherdrop";
pub const FEEDBACK_URL: &str = "https://github.com/xyris-co/aetherdrop/issues";
pub const REPO_SLUG: &str = "xyris-co/aetherdrop";
