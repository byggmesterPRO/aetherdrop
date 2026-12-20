use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::Sender;
use aetherdrop_infrastructure::SleepApp;
use parking_lot::RwLock;
use windows::core::w;
use windows::Win32::Foundation::{BOOL, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow,
    GetMessageW, PostMessageW, RegisterClassW, RegisterWindowMessageW, SystemParametersInfoW,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, MSG, SPIF_SENDCHANGE, SPI_GETACTIVEWINDOWTRACKING,
    SPI_GETACTIVEWNDTRKTIMEOUT, SPI_GETACTIVEWNDTRKZORDER, SPI_SETACTIVEWINDOWTRACKING,
    SPI_SETACTIVEWNDTRKTIMEOUT, SPI_SETACTIVEWNDTRKZORDER, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    WINDOW_EX_STYLE, WINDOW_STYLE, WM_COPYDATA, WM_HOTKEY, WM_LBUTTONDBLCLK, WM_LBUTTONUP,
    WM_QUIT, WM_RBUTTONUP, WM_SETTINGCHANGE, WNDCLASSW,
};

use crate::drag_detector::process_name_of;
use crate::tray::{TrayAction, WM_TRAY_CALLBACK};

pub const COPYDATA_CONTEXT_MENU: usize = 0x0D0F;

/// Messages emitted by the hidden `MessageWindow`.
#[derive(Debug, Clone)]
pub enum WindowMessage {
    Hotkey(i32),
    Tray(TrayAction),
    TaskbarCreated,
    ContextMenuFiles(Vec<PathBuf>),
    SystemThemeChanged,
}

static MSG_TX: RwLock<Option<Sender<WindowMessage>>> = RwLock::new(None);
static TASKBAR_CREATED_MSG: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Hidden Win32 message window (`"AetherDrop.MessageWindow"`) that receives
/// `WM_HOTKEY`, `WM_COPYDATA` (from `AetherDropShell.dll`), tray callbacks, and
/// `WM_SETTINGCHANGE`.
pub struct MessageWindow {
    hwnd: HWND,
}

impl MessageWindow {
    pub fn create(tx: Sender<WindowMessage>) -> Result<Self, String> {
        *MSG_TX.write() = Some(tx);
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let tb_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
            TASKBAR_CREATED_MSG.store(tb_msg, Ordering::Relaxed);

            let class_name = w!("AetherDrop.MessageWindowClass");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class_name,
                w!("AetherDrop.MessageWindow"),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("Failed to create message window: {e}"))?;

            Ok(Self { hwnd })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// Runs the standard Win32 message loop on the current thread until `WM_QUIT`.
    pub fn run_loop() {
        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    pub fn post_quit(&self) {
        unsafe {
            let _ = PostMessageW(self.hwnd, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for MessageWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let tb = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if tb != 0 && msg == tb {
        send_msg(WindowMessage::TaskbarCreated);
        return LRESULT(0);
    }

    match msg {
        WM_HOTKEY => {
            send_msg(WindowMessage::Hotkey(wparam.0 as i32));
            return LRESULT(0);
        }
        WM_TRAY_CALLBACK => {
            let event = (lparam.0 & 0xFFFF) as u32;
            match event {
                WM_LBUTTONUP => send_msg(WindowMessage::Tray(TrayAction::LeftClick)),
                WM_RBUTTONUP => send_msg(WindowMessage::Tray(TrayAction::RightClick)),
                WM_LBUTTONDBLCLK => send_msg(WindowMessage::Tray(TrayAction::DoubleClick)),
                _ => {}
            }
            return LRESULT(0);
        }
        WM_COPYDATA => {
            let cds = &*(lparam.0 as *const COPYDATASTRUCT);
            if cds.dwData == COPYDATA_CONTEXT_MENU && !cds.lpData.is_null() && cds.cbData >= 2 {
                let len = (cds.cbData as usize) / 2;
                let slice = std::slice::from_raw_parts(cds.lpData as *const u16, len);
                let mut paths = Vec::new();
                for part in slice.split(|&c| c == 0) {
                    if !part.is_empty() {
                        paths.push(PathBuf::from(String::from_utf16_lossy(part)));
                    }
                }
                if !paths.is_empty() {
                    send_msg(WindowMessage::ContextMenuFiles(paths));
                }
                return LRESULT(1);
            }
        }
        WM_SETTINGCHANGE => {
            send_msg(WindowMessage::SystemThemeChanged);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn send_msg(msg: WindowMessage) {
    if let Some(ref tx) = *MSG_TX.read() {
        let _ = tx.send(msg);
    }
}

/// Monitors foreground windows against the user's `SleepApps` list so AetherDrop
/// automatically stays out of games and apps that share the same keys.
pub struct AppSleep {
    apps: Arc<RwLock<Vec<SleepApp>>>,
    asleep: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

impl AppSleep {
    pub fn start(initial_apps: Vec<SleepApp>) -> Self {
        let apps = Arc::new(RwLock::new(initial_apps));
        let asleep = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let apps_bg = Arc::clone(&apps);
        let asleep_bg = Arc::clone(&asleep);
        let stop_bg = Arc::clone(&stop);

        thread::Builder::new()
            .name("aetherdrop-appsleep".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Relaxed) {
                    let list = apps_bg.read().clone();
                    let sleeping = if list.is_empty() {
                        false
                    } else {
                        let fg = unsafe { GetForegroundWindow() };
                        process_name_of(fg)
                            .map(|p| list.iter().any(|a| a.process.eq_ignore_ascii_case(&p)))
                            .unwrap_or(false)
                    };
                    asleep_bg.store(sleeping, Ordering::Relaxed);
                    thread::sleep(Duration::from_millis(500));
                }
            })
            .ok();

        Self { apps, asleep, stop }
    }

    pub fn set_apps(&self, apps: Vec<SleepApp>) {
        *self.apps.write() = apps;
    }

    pub fn is_asleep(&self) -> bool {
        self.asleep.load(Ordering::Relaxed)
    }
}

impl Drop for AppSleep {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Manages Windows "Focus follows mouse" (`SPI_SETACTIVEWINDOWTRACKING`) with
/// automatic restoration of the user's original settings on disable or exit.
pub struct FocusFollowsMouse {
    active: bool,
    orig_tracking: BOOL,
    orig_zorder: BOOL,
    orig_timeout: u32,
}

impl Default for FocusFollowsMouse {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusFollowsMouse {
    pub fn new() -> Self {
        let mut orig_tracking = BOOL(0);
        let mut orig_zorder = BOOL(0);
        let mut orig_timeout = 0u32;
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_GETACTIVEWINDOWTRACKING,
                0,
                Some(&mut orig_tracking as *mut BOOL as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let _ = SystemParametersInfoW(
                SPI_GETACTIVEWNDTRKZORDER,
                0,
                Some(&mut orig_zorder as *mut BOOL as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
            let _ = SystemParametersInfoW(
                SPI_GETACTIVEWNDTRKTIMEOUT,
                0,
                Some(&mut orig_timeout as *mut u32 as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        Self {
            active: false,
            orig_tracking,
            orig_zorder,
            orig_timeout,
        }
    }

    pub fn apply(&mut self, enabled: bool, raise: bool, delay_ms: u32) {
        if enabled {
            unsafe {
                let _ = SystemParametersInfoW(
                    SPI_SETACTIVEWINDOWTRACKING,
                    0,
                    Some(1usize as *mut core::ffi::c_void),
                    SPIF_SENDCHANGE,
                );
                let _ = SystemParametersInfoW(
                    SPI_SETACTIVEWNDTRKZORDER,
                    0,
                    Some((if raise { 1usize } else { 0usize }) as *mut core::ffi::c_void),
                    SPIF_SENDCHANGE,
                );
                let _ = SystemParametersInfoW(
                    SPI_SETACTIVEWNDTRKTIMEOUT,
                    0,
                    Some(delay_ms.min(1000) as usize as *mut core::ffi::c_void),
                    SPIF_SENDCHANGE,
                );
            }
            self.active = true;
        } else if self.active {
            self.restore();
        }
    }

    pub fn restore(&mut self) {
        if !self.active {
            return;
        }
        unsafe {
            let _ = SystemParametersInfoW(
                SPI_SETACTIVEWINDOWTRACKING,
                0,
                Some((if self.orig_tracking.as_bool() { 1usize } else { 0usize }) as *mut core::ffi::c_void),
                SPIF_SENDCHANGE,
            );
            let _ = SystemParametersInfoW(
                SPI_SETACTIVEWNDTRKZORDER,
                0,
                Some((if self.orig_zorder.as_bool() { 1usize } else { 0usize }) as *mut core::ffi::c_void),
                SPIF_SENDCHANGE,
            );
            let _ = SystemParametersInfoW(
                SPI_SETACTIVEWNDTRKTIMEOUT,
                0,
                Some(self.orig_timeout as usize as *mut core::ffi::c_void),
                SPIF_SENDCHANGE,
            );
        }
        self.active = false;
    }
}

impl Drop for FocusFollowsMouse {
    fn drop(&mut self) {
        self.restore();
    }
}

/// Tracks Input Lock state (keyboard and optional mouse lock toggled via shortcut).
pub struct InputLock {
    locked: Arc<AtomicBool>,
    lock_mouse: Arc<AtomicBool>,
}

impl Default for InputLock {
    fn default() -> Self {
        Self::new()
    }
}

impl InputLock {
    pub fn new() -> Self {
        Self {
            locked: Arc::new(AtomicBool::new(false)),
            lock_mouse: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn is_locked(&self) -> bool {
        self.locked.load(Ordering::Relaxed)
    }

    pub fn set_lock_mouse(&self, lock_mouse: bool) {
        self.lock_mouse.store(lock_mouse, Ordering::Relaxed);
    }

    pub fn toggle(&self) -> bool {
        let next = !self.locked.load(Ordering::Relaxed);
        self.locked.store(next, Ordering::Relaxed);
        next
    }

    pub fn unlock(&self) {
        self.locked.store(false, Ordering::Relaxed);
    }
}
