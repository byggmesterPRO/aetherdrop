use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;

use chrono::{DateTime, Utc};
use aetherdrop_core::{CustomWheelAction, OutputLocation};
use serde::{Deserialize, Serialize};

use crate::paths::AppPaths;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AppTheme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum WheelSize {
    Small,
    Compact,
    #[default]
    Standard,
    Large,
}

impl WheelSize {
    pub fn scale_factor(self) -> f32 {
        match self {
            Self::Small => 0.70,
            Self::Compact => 0.86,
            Self::Standard => 1.0,
            Self::Large => 1.16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TriggerKey {
    #[default]
    Shift,
    Ctrl,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SleepApp {
    pub process: String,
    pub name: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub while_open: bool,
}

impl SleepApp {
    pub const MAX_APPS: usize = 40;

    pub fn process_name_of(raw: &str) -> String {
        let base = Path::new(raw)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(raw);
        let lower = base.trim().to_lowercase();
        lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
    }

    pub fn clean(apps: Vec<SleepApp>) -> Vec<SleepApp> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for mut app in apps {
            app.process = Self::process_name_of(&app.process);
            if app.process.is_empty() || !seen.insert(app.process.clone()) {
                continue;
            }
            if app.name.trim().is_empty() {
                app.name = app.process.clone();
            }
            out.push(app);
            if out.len() >= Self::MAX_APPS {
                break;
            }
        }
        out
    }
}

/// Complete AetherDrop user settings schema (compatible with `settings.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub schema_version: u32,

    // General
    pub show_completion_notifications: bool,
    pub notifications: bool,
    pub last_nudge: Option<DateTime<Utc>>,
    pub reveal_when_done: bool,
    pub onboarding_completed: bool,

    // Appearance
    pub theme: AppTheme,
    pub language: String,
    pub use_windows_accent: bool,
    pub wheel_size: WheelSize,
    pub reduce_motion: bool,
    pub glass_look: bool,
    pub christmas_look: bool,

    // Shortcuts
    pub trigger_key: TriggerKey,
    pub keyboard_shortcut: bool,
    pub wheel_shortcut: String,
    pub keep_open_on_centre: bool,
    pub point_at_file: bool,
    pub use_clipboard: bool,
    pub paste_as_file: bool,
    pub context_menu: bool,
    pub resort_after_rename: bool,

    // Wheel customization
    pub link_support: bool,
    pub link_download_folder: Option<String>,
    pub last_used_first: bool,
    pub show_size_estimates: bool,
    pub last_used: HashMap<String, String>,
    pub hidden_options: Vec<String>,
    pub option_order: Vec<String>,
    pub custom_actions: Vec<CustomWheelAction>,
    pub last_exact_size: String,

    // Results / Editor / Conversions
    pub offer_undo: bool,
    pub arrow_head_at_start: bool,
    pub output_location: OutputLocation,
    pub output_folder: Option<String>,
    pub jpeg_quality: u8,

    // Drag & Advanced
    pub work_only_in_explorer: bool,
    pub safe_drag: bool,
    pub drag_pixels_before: u32,
    pub extended_drag_detection: bool,
    pub detailed_logging: bool,

    // Updates
    pub check_for_updates: bool,
    pub last_update_check: Option<DateTime<Utc>>,
    pub auto_install_updates: bool,
    pub show_whats_new: bool,

    // Local UI state
    pub recent_folders: Vec<String>,
    pub successful_jobs: u64,
    pub rating_asked: bool,
    pub community_joined: bool,
    pub community_card_closed: bool,
    pub startup_offered: bool,
    pub seen_new: Vec<String>,
    pub sync_folder: Option<String>,
    pub last_run_version: String,
    pub recent_settings: Vec<String>,

    // Keys / Focus / Sleep
    pub screen_text_on: bool,
    pub screen_text_shortcut: String,
    pub sleep_apps: Vec<SleepApp>,
    pub input_lock_on: bool,
    pub input_lock_shortcut: String,
    pub input_lock_mouse: bool,
    pub focus_follows_mouse: bool,
    pub focus_raise: bool,
    pub focus_delay_ms: u32,
    pub mouse_to_new_windows: bool,
}

impl AppSettings {
    pub const CURRENT_SCHEMA_VERSION: u32 = 1;
    pub const MAX_RECENT_FOLDERS: usize = 4;
    pub const MAX_LAST_USED: usize = 200;
    pub const SAFE_DRAG_PIXELS: u32 = 14;
    pub const DEFAULT_WHEEL_SHORTCUT: &'static str = "Ctrl+Alt+Space";
    pub const DEFAULT_SCREEN_TEXT_SHORTCUT: &'static str = "Ctrl+Alt+O";
    pub const DEFAULT_INPUT_LOCK_SHORTCUT: &'static str = "Ctrl+Alt+L";

    pub fn normalize(&mut self) {
        self.schema_version = Self::CURRENT_SCHEMA_VERSION;
        self.jpeg_quality = self.jpeg_quality.clamp(50, 100);
        self.focus_delay_ms = self.focus_delay_ms.min(1000);
        if self.language.trim().is_empty() {
            self.language = "auto".to_string();
        }
        if self.wheel_shortcut.trim().is_empty() {
            self.wheel_shortcut = Self::DEFAULT_WHEEL_SHORTCUT.to_string();
        }
        if self.screen_text_shortcut.trim().is_empty() {
            self.screen_text_shortcut = Self::DEFAULT_SCREEN_TEXT_SHORTCUT.to_string();
        }
        if self.input_lock_shortcut.trim().is_empty() {
            self.input_lock_shortcut = Self::DEFAULT_INPUT_LOCK_SHORTCUT.to_string();
        }
        self.recent_folders.truncate(Self::MAX_RECENT_FOLDERS);
        if self.last_used.len() > Self::MAX_LAST_USED {
            let keys: Vec<String> = self
                .last_used
                .keys()
                .skip(Self::MAX_LAST_USED)
                .cloned()
                .collect();
            for k in keys {
                self.last_used.remove(&k);
            }
        }
        // Migrate retired groups
        const RETIRED: [&str; 2] = ["group:actions.copy", "group:image.search"];
        self.hidden_options.retain(|k| !RETIRED.contains(&k.as_str()));
        self.option_order.retain(|k| !RETIRED.contains(&k.as_str()));
        self.custom_actions = CustomWheelAction::sanitize_list(std::mem::take(&mut self.custom_actions));
        self.sleep_apps = SleepApp::clean(std::mem::take(&mut self.sleep_apps));
    }

    pub fn record_recent_folder(&mut self, folder: &str) {
        let lower = folder.to_lowercase();
        self.recent_folders.retain(|f| f.to_lowercase() != lower);
        self.recent_folders.insert(0, folder.to_string());
        self.recent_folders.truncate(Self::MAX_RECENT_FOLDERS);
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            schema_version: Self::CURRENT_SCHEMA_VERSION,
            show_completion_notifications: true,
            notifications: true,
            last_nudge: None,
            reveal_when_done: false,
            onboarding_completed: false,
            theme: AppTheme::System,
            language: "auto".to_string(),
            use_windows_accent: false,
            wheel_size: WheelSize::Standard,
            reduce_motion: false,
            glass_look: true,
            christmas_look: true,
            trigger_key: TriggerKey::Shift,
            keyboard_shortcut: true,
            wheel_shortcut: Self::DEFAULT_WHEEL_SHORTCUT.to_string(),
            keep_open_on_centre: false,
            point_at_file: false,
            use_clipboard: true,
            paste_as_file: true,
            context_menu: true,
            resort_after_rename: false,
            link_support: true,
            link_download_folder: None,
            last_used_first: false,
            show_size_estimates: false,
            last_used: HashMap::new(),
            hidden_options: Vec::new(),
            option_order: Vec::new(),
            custom_actions: Vec::new(),
            last_exact_size: String::new(),
            offer_undo: true,
            arrow_head_at_start: false,
            output_location: OutputLocation::BesideOriginal,
            output_folder: None,
            jpeg_quality: 92,
            work_only_in_explorer: false,
            safe_drag: false,
            drag_pixels_before: 0,
            extended_drag_detection: false,
            detailed_logging: false,
            check_for_updates: true,
            last_update_check: None,
            auto_install_updates: true,
            show_whats_new: true,
            recent_folders: Vec::new(),
            successful_jobs: 0,
            rating_asked: false,
            community_joined: false,
            community_card_closed: false,
            startup_offered: false,
            seen_new: Vec::new(),
            sync_folder: None,
            last_run_version: String::new(),
            recent_settings: Vec::new(),
            screen_text_on: false,
            screen_text_shortcut: Self::DEFAULT_SCREEN_TEXT_SHORTCUT.to_string(),
            sleep_apps: Vec::new(),
            input_lock_on: false,
            input_lock_shortcut: Self::DEFAULT_INPUT_LOCK_SHORTCUT.to_string(),
            input_lock_mouse: true,
            focus_follows_mouse: false,
            focus_raise: true,
            focus_delay_ms: 150,
            mouse_to_new_windows: true,
        }
    }
}

/// Atomic JSON settings store with corrupt-file preservation.
pub struct SettingsStore;

impl SettingsStore {
    pub fn load() -> AppSettings {
        Self::load_from(&AppPaths::settings_file())
    }

    pub fn load_from(path: &Path) -> AppSettings {
        if !path.exists() {
            return AppSettings::default();
        }
        let Ok(raw) = fs::read_to_string(path) else {
            return AppSettings::default();
        };
        match serde_json::from_str::<AppSettings>(&raw) {
            Ok(mut settings) => {
                settings.normalize();
                settings
            }
            Err(_) => {
                let stamp = Utc::now().format("%Y%m%d-%H%M%S");
                let corrupt = path.with_extension(format!("json.corrupt-{stamp}"));
                let _ = fs::rename(path, corrupt);
                AppSettings::default()
            }
        }
    }

    pub fn save(settings: &AppSettings) -> io::Result<()> {
        Self::save_to(&AppPaths::settings_file(), settings)
    }

    pub fn save_to(path: &Path, settings: &AppSettings) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut normalized = settings.clone();
        normalized.normalize();
        let json = serde_json::to_string_pretty(&normalized)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, json)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}
