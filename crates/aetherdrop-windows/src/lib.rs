//! Native Win32 / COM / OLE integration for AetherDrop:
//! drag detection, COPY-only OLE drop target, global keyboard/mouse shortcuts,
//! system tray icon, Explorer selection, clipboard, shell actions, Restart Manager,
//! Windows theme/DWM glass, AppSleep, FocusFollowsMouse, and InputLock.

pub mod drag_detector;
pub mod drop_target;
pub mod explorer;
pub mod features;
pub mod hotkey;
pub mod monitor;
pub mod shell;
pub mod single_instance;
pub mod theme;
pub mod tray;

pub use drag_detector::{DragEvent, DragSessionDetector};
pub use drop_target::{is_link_support_enabled, set_link_support_enabled, DropEvent, NativeDropTarget};
pub use explorer::{ClipboardPayload, ContextMenuRegistration, ExplorerSelection, StartupRegistration};
pub use features::{AppSleep, FocusFollowsMouse, InputLock, MessageWindow, WindowMessage};
pub use hotkey::GlobalHotkeyManager;
pub use monitor::{MonitorInfo, RectPx};
pub use shell::{LockingProcess, WinShellIntegration};
pub use single_instance::SingleInstance;
pub use theme::{SystemThemeInfo, WindowsTheme};
pub use tray::{load_app_icon, TrayAction, TrayIcon};
