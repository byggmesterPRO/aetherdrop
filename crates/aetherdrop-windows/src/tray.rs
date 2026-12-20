use std::mem::size_of;

use windows::core::PCWSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NIM_SETVERSION, NOTIFYICONDATAW, NOTIFYICON_VERSION_4,
};
use windows::Win32::UI::WindowsAndMessaging::{LoadIconW, HICON, IDI_APPLICATION};

pub const WM_TRAY_CALLBACK: u32 = 0x8000 + b'M' as u32; // WM_APP + 'M'

/// Loads the embedded AetherDrop icon (resource ID `1` compiled into `aetherdrop.exe`),
/// falling back to `IDI_APPLICATION` when running in test executables.
pub fn load_app_icon() -> HICON {
    unsafe {
        if let Ok(hinst) = GetModuleHandleW(None) {
            if let Ok(icon) = LoadIconW(hinst, PCWSTR(1 as *const u16)) {
                if !icon.is_invalid() {
                    return icon;
                }
            }
        }
        LoadIconW(None, IDI_APPLICATION).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    LeftClick,
    RightClick,
    DoubleClick,
}

/// System notification area icon via `Shell_NotifyIconW` (v4).
pub struct TrayIcon {
    hwnd: HWND,
    uid: u32,
    added: bool,
}

impl TrayIcon {
    pub fn create(hwnd: HWND, tooltip: &str) -> Result<Self, String> {
        let mut icon = Self {
            hwnd,
            uid: 1,
            added: false,
        };
        icon.add(tooltip)?;
        Ok(icon)
    }

    pub fn add(&mut self, tooltip: &str) -> Result<(), String> {
        let mut nid = self.base_nid(tooltip);
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = load_app_icon();
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                return Err("Failed to add system tray icon".to_string());
            }
            nid.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &nid);
        }
        self.added = true;
        Ok(())
    }

    pub fn set_tooltip(&self, tooltip: &str) {
        if !self.added {
            return;
        }
        let mut nid = self.base_nid(tooltip);
        nid.uFlags = NIF_TIP;
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn base_nid(&self, tooltip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: self.uid,
            ..Default::default()
        };
        let utf16: Vec<u16> = tooltip.encode_utf16().take(127).collect();
        for (i, ch) in utf16.into_iter().enumerate() {
            nid.szTip[i] = ch;
        }
        nid
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        if self.added {
            let nid = self.base_nid("");
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            }
        }
    }
}
