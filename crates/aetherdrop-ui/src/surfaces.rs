use std::path::PathBuf;
use std::sync::Arc;

use aetherdrop_core::OperationRegistry;
use aetherdrop_infrastructure::{AppSettings, AppTheme};
use aetherdrop_windows::{MonitorInfo, WindowsTheme};
use parking_lot::RwLock;
use windows::core::w;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Running,
    Success,
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub struct ToastSpec {
    pub id: u64,
    pub kind: ToastKind,
    pub title: String,
    pub subtitle: String,
    pub progress: Option<f32>,
    pub undo_targets: Vec<PathBuf>,
    pub reveal_path: Option<PathBuf>,
}

/// Manages up to 4 active bottom-right toast notifications with Undo tracking.
pub struct ToastManager {
    active: RwLock<Vec<ToastSpec>>,
    next_id: std::sync::atomic::AtomicU64,
}

impl Default for ToastManager {
    fn default() -> Self {
        Self::new()
    }
}

impl ToastManager {
    pub const MAX_VISIBLE: usize = 4;

    pub fn new() -> Self {
        Self {
            active: RwLock::new(Vec::new()),
            next_id: std::sync::atomic::AtomicU64::new(1),
        }
    }

    pub fn push(&self, kind: ToastKind, title: impl Into<String>, subtitle: impl Into<String>) -> u64 {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let spec = ToastSpec {
            id,
            kind,
            title: title.into(),
            subtitle: subtitle.into(),
            progress: None,
            undo_targets: Vec::new(),
            reveal_path: None,
        };
        let mut list = self.active.write();
        list.push(spec);
        if list.len() > Self::MAX_VISIBLE {
            list.remove(0);
        }
        id
    }

    pub fn update(&self, id: u64, spec: ToastSpec) {
        let mut list = self.active.write();
        if let Some(slot) = list.iter_mut().find(|t| t.id == id) {
            *slot = spec;
        }
    }

    pub fn dismiss(&self, id: u64) {
        self.active.write().retain(|t| t.id != id);
    }

    pub fn active(&self) -> Vec<ToastSpec> {
        self.active.read().clone()
    }
}

/// Click-through transient pill near the cursor (e.g. "Select files first").
pub struct PointerHint;

impl PointerHint {
    pub fn show(message: &str) {
        let _ = MonitorInfo::cursor_position();
        aetherdrop_infrastructure::AppLog::info(&format!("Hint: {message}"));
    }
}

/// Bottom-center overlay state for Input Lock.
pub struct InputLockBadge {
    locked: RwLock<bool>,
}

impl Default for InputLockBadge {
    fn default() -> Self {
        Self::new()
    }
}

impl InputLockBadge {
    pub fn new() -> Self {
        Self {
            locked: RwLock::new(false),
        }
    }

    pub fn set_locked(&self, locked: bool, shortcut: &str) {
        *self.locked.write() = locked;
        let state = if locked {
            format!("Input locked (press {shortcut} to unlock)")
        } else {
            "Input unlocked".to_string()
        };
        aetherdrop_infrastructure::AppLog::info(&state);
    }

    pub fn is_locked(&self) -> bool {
        *self.locked.read()
    }
}

/// Commands returned by the system tray flyout menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    TogglePause,
    OpenSettings,
    OpenShelf,
    OpenGuide,
    OpenAbout,
    Quit,
}

/// Modern Direct2D dark/light popup menu matching AetherDrop's TrayFlyout.
pub struct TrayFlyout;

impl TrayFlyout {
    pub fn show(
        _owner: HWND,
        paused: bool,
        sleeping: bool,
        theme: AppTheme,
        use_windows_accent: bool,
    ) -> Option<TrayCommand> {
        crate::tray_flyout::show_modern_tray_flyout(paused, sleeping, theme, use_windows_accent)
    }
}

/// Floating file shelf ("Float") storing pinned files for quick drag-out.
pub struct ShelfWindow {
    items: Arc<RwLock<Vec<PathBuf>>>,
}

impl Default for ShelfWindow {
    fn default() -> Self {
        Self::new()
    }
}

impl ShelfWindow {
    pub fn new() -> Self {
        Self {
            items: Arc::new(RwLock::new(Vec::new())),
        }
    }

    pub fn add_files(&self, paths: &[PathBuf]) {
        let mut guard = self.items.write();
        for p in paths {
            if !guard.iter().any(|existing| existing == p) {
                guard.push(p.clone());
            }
        }
    }

    pub fn items(&self) -> Vec<PathBuf> {
        self.items.read().clone()
    }

    pub fn clear(&self) {
        self.items.write().clear();
    }
}

/// Settings & About surface dialog backed by `AppSettings`.
pub struct SettingsWindow;

impl SettingsWindow {
    /// Opens the interactive native Win32 Settings window.
    /// Returns `Some((updated_settings, launch_at_startup))` when the user clicks Save.
    pub fn show(
        owner: HWND,
        settings: &AppSettings,
        registry: Option<Arc<OperationRegistry>>,
    ) -> Option<(AppSettings, bool)> {
        crate::settings_window::open_settings_dialog(owner, settings, registry)
    }

    pub fn show_summary(owner: HWND, settings: &AppSettings) {
        let sys = WindowsTheme::query();
        let body = format!(
            "AetherDrop (Rust Native Edition v{}) — by Mitsu\n\n\
             Trigger key: {:?}\n\
             Keyboard shortcut: {}\n\
             Wheel size: {:?}\n\
             Theme: {:?} (System dark: {})\n\
             Language: {}\n\
             JPEG quality: {}%\n\
             Output: {:?}\n\n\
             Settings file: {}",
            env!("CARGO_PKG_VERSION"),
            settings.trigger_key,
            settings.wheel_shortcut,
            settings.wheel_size,
            settings.theme,
            sys.is_dark,
            settings.language,
            settings.jpeg_quality,
            settings.output_location,
            aetherdrop_infrastructure::AppPaths::settings_file().display(),
        );
        let wide_body: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            MessageBoxW(
                owner,
                windows::core::PCWSTR(wide_body.as_ptr()),
                w!("AetherDrop Settings"),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    /// Opens the modern Direct2D Settings window non-blocking on its own UI thread.
    pub fn show_async<F>(
        settings: AppSettings,
        registry: Option<Arc<OperationRegistry>>,
        on_event: F,
    ) where
        F: Fn(crate::settings_window::SettingsEvent) + Send + Sync + 'static,
    {
        crate::settings_window::open_settings_async(settings, registry, on_event);
    }

    pub fn show_guide(theme: AppTheme, use_windows_accent: bool) {
        crate::guide_window::open_guide_async(theme, use_windows_accent);
    }
}
