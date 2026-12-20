use std::fs;
use std::path::PathBuf;

use aetherdrop_core::{FileSet, WebLink};
use aetherdrop_infrastructure::AppPaths;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HGLOBAL;
use windows::Win32::System::DataExchange::{
    CloseClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::Registry::{
    RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_SET_VALUE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

#[derive(Debug, Clone)]
pub enum ClipboardPayload {
    Files(FileSet),
    WebLink { url: String, shortcut: PathBuf },
    Text(String),
}

/// Reads File Explorer / Clipboard selections for keyboard-shortcut invocation (`Ctrl+Alt+Space`).
pub struct ExplorerSelection;

impl ExplorerSelection {
    /// Reads files, links, or text currently on the Windows clipboard.
    pub fn read_clipboard() -> Option<ClipboardPayload> {
        unsafe {
            if OpenClipboard(None).is_err() {
                return None;
            }
            struct ClipGuard;
            impl Drop for ClipGuard {
                fn drop(&mut self) {
                    unsafe {
                        let _ = CloseClipboard();
                    }
                }
            }
            let _guard = ClipGuard;

            if IsClipboardFormatAvailable(CF_HDROP.0 as u32).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_HDROP.0 as u32) {
                    let hglobal = HGLOBAL(handle.0);
                    let ptr = GlobalLock(hglobal);
                    if !ptr.is_null() {
                        let hdrop = HDROP(ptr);
                        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
                        let mut paths = Vec::with_capacity(count as usize);
                        for i in 0..count {
                            let len = DragQueryFileW(hdrop, i, None);
                            if len > 0 {
                                let mut buf = vec![0u16; len as usize + 1];
                                let written = DragQueryFileW(hdrop, i, Some(&mut buf));
                                if written > 0 {
                                    paths.push(PathBuf::from(String::from_utf16_lossy(
                                        &buf[..written as usize],
                                    )));
                                }
                            }
                        }
                        let _ = GlobalUnlock(hglobal);
                        if !paths.is_empty() {
                            return Some(ClipboardPayload::Files(FileSet::from_paths(paths)));
                        }
                    }
                }
            }

            if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
                if let Ok(handle) = GetClipboardData(CF_UNICODETEXT.0 as u32) {
                    let hglobal = HGLOBAL(handle.0);
                    let ptr = GlobalLock(hglobal) as *const u16;
                    if !ptr.is_null() {
                        let mut len = 0usize;
                        while len < 65536 && *ptr.add(len) != 0 {
                            len += 1;
                        }
                        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
                        let _ = GlobalUnlock(hglobal);

                        if let Some(url) = WebLink::parse(&text) {
                            if WebLink::is_ytdlp_supported(&url) {
                                if let Ok(shortcut) = WebLink::shortcut(&url, None) {
                                    return Some(ClipboardPayload::WebLink { url, shortcut });
                                }
                            }
                        }
                        if !text.trim().is_empty() {
                            return Some(ClipboardPayload::Text(text));
                        }
                    }
                }
            }
        }
        None
    }

    /// Saves pasted clipboard text into `folder` as `Pasted text <stamp>.txt`.
    pub fn paste_text_as_file(folder: &std::path::Path, text: &str) -> Result<PathBuf, String> {
        let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S");
        let path = aetherdrop_core::SafeOutput::free_path(folder, &format!("Pasted text {stamp}"), ".txt");
        fs::write(&path, text).map_err(|e| e.to_string())?;
        Ok(path)
    }

    pub fn ensure_clipboard_dir() -> PathBuf {
        let dir = AppPaths::clipboard_directory();
        let _ = fs::create_dir_all(&dir);
        aetherdrop_core::ClipboardCaptures::set_folder(Some(dir.clone()));
        dir
    }
}

/// Manages `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\AetherDrop`.
pub struct StartupRegistration;

impl StartupRegistration {
    const SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const VALUE: PCWSTR = w!("AetherDrop");

    pub fn is_enabled() -> bool {
        let mut size = 0u32;
        unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                Self::SUBKEY,
                Self::VALUE,
                RRF_RT_REG_SZ,
                None,
                None,
                Some(&mut size),
            )
            .is_ok()
                && size > 0
        }
    }

    pub fn set_enabled(enabled: bool) -> Result<(), String> {
        unsafe {
            let mut key = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                Self::SUBKEY,
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
            .ok()
            .map_err(|e| e.to_string())?;

            if enabled {
                let exe = std::env::current_exe().map_err(|e| e.to_string())?;
                let cmd = format!("\"{}\" --background", exe.display());
                let wide: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
                let bytes = std::slice::from_raw_parts(
                    wide.as_ptr() as *const u8,
                    wide.len() * std::mem::size_of::<u16>(),
                );
                RegSetValueExW(key, Self::VALUE, 0, REG_SZ, Some(bytes))
                    .ok()
                    .map_err(|e| e.to_string())?;
            } else {
                let _ = RegDeleteValueW(key, Self::VALUE);
            }
            let _ = windows::Win32::System::Registry::RegCloseKey(key);
        }
        Ok(())
    }
}

/// Manages `HKCU\Software\AetherDrop\ContextMenu` DWORD read by `aetherdrop-shellmenu` DLL.
pub struct ContextMenuRegistration;

impl ContextMenuRegistration {
    pub fn set_enabled(enabled: bool) -> Result<(), String> {
        unsafe {
            let mut key = HKEY::default();
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                w!(r"Software\AetherDrop"),
                0,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut key,
                None,
            )
            .ok()
            .map_err(|e| e.to_string())?;

            let val: u32 = if enabled { 1 } else { 0 };
            let bytes = val.to_le_bytes();
            RegSetValueExW(key, w!("ContextMenu"), 0, REG_DWORD, Some(&bytes))
                .ok()
                .map_err(|e| e.to_string())?;
            let _ = windows::Win32::System::Registry::RegCloseKey(key);
        }
        Ok(())
    }
}
