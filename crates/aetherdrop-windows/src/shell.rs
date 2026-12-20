use std::collections::BTreeMap;
use std::mem::size_of;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aetherdrop_core::ShellIntegration;
use parking_lot::Mutex;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_MORE_DATA, HANDLE, HGLOBAL};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{CF_HDROP, CF_UNICODETEXT};
use windows::Win32::System::RestartManager::{
    RmEndSession, RmGetList, RmRegisterResources, RmStartSession, RM_PROCESS_INFO,
};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILCreateFromPathW, ILFindLastID, ILFree, SHFileOperationW, SHGetKnownFolderPath,
    SHOpenFolderAndSelectItems, ShellExecuteW, DROPFILES, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_SILENT, FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Pictures,
    FO_DELETE, KF_FLAG_DEFAULT, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    SystemParametersInfoW, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE, SPI_SETDESKWALLPAPER, SW_SHOWNORMAL,
};

#[derive(Debug, Clone)]
pub struct LockingProcess {
    pub pid: u32,
    pub app_name: String,
    pub service_short_name: String,
}

pub type FloatCallback = Arc<dyn Fn(&[PathBuf]) + Send + Sync>;

/// Native Windows implementation of `aetherdrop_core::ShellIntegration` plus
/// Restart Manager, Wallpaper, Known Folders, and Terminal launching.
pub struct WinShellIntegration {
    on_float: Mutex<Option<FloatCallback>>,
}

impl Default for WinShellIntegration {
    fn default() -> Self {
        Self::new()
    }
}

impl WinShellIntegration {
    pub fn new() -> Self {
        Self {
            on_float: Mutex::new(None),
        }
    }

    pub fn set_float_handler(&self, cb: FloatCallback) {
        *self.on_float.lock() = Some(cb);
    }

    pub fn set_wallpaper(path: &Path) -> Result<(), String> {
        let wide: Vec<u16> = path
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            SystemParametersInfoW(
                SPI_SETDESKWALLPAPER,
                0,
                Some(wide.as_ptr() as *mut core::ffi::c_void),
                SPIF_UPDATEINIFILE | SPIF_SENDCHANGE,
            )
            .map_err(|e| format!("Failed to set wallpaper: {e}"))
        }
    }

    pub fn print_file(path: &Path) -> Result<(), String> {
        let clean = clean_win_path(path);
        let wide_path = to_wide_z(&clean);
        let wide_verb: Vec<u16> = "print".encode_utf16().chain(std::iter::once(0)).collect();
        let hinst = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(wide_verb.as_ptr()),
                PCWSTR(wide_path.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            )
        };
        if (hinst.0 as isize) > 32 {
            Ok(())
        } else {
            Err("Could not send file to printer.".to_string())
        }
    }

    /// Opens an executable, `.lnk` shortcut, script, or URI scheme via Windows `ShellExecuteW`.
    pub fn shell_open(
        target: &str,
        params: Option<&str>,
        working_dir: Option<&Path>,
    ) -> Result<(), String> {
        let wide_verb: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        let wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_params: Option<Vec<u16>> = params
            .filter(|s| !s.is_empty())
            .map(|s| s.encode_utf16().chain(std::iter::once(0)).collect());
        let wide_dir: Option<Vec<u16>> = working_dir.map(to_wide_z);

        let hinst = unsafe {
            ShellExecuteW(
                None,
                PCWSTR(wide_verb.as_ptr()),
                PCWSTR(wide_target.as_ptr()),
                wide_params
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                wide_dir
                    .as_ref()
                    .map(|v| PCWSTR(v.as_ptr()))
                    .unwrap_or(PCWSTR::null()),
                SW_SHOWNORMAL,
            )
        };
        if (hinst.0 as isize) > 32 {
            Ok(())
        } else {
            Err(format!("Could not launch '{target}' (ShellExecute code {}).", hinst.0 as isize))
        }
    }

    /// Opens an HTTP/HTTPS URL in the user's default browser on a detached STA thread
    /// so Win32 window procedures never block or re-enter `RefCell` state during `ShellExecuteW`.
    pub fn open_url(url: &str) {
        let target = url.to_string();
        std::thread::spawn(move || unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
            let _ = Self::shell_open(&target, None, None);
            if hr.is_ok() {
                CoUninitialize();
            }
        });
    }

    pub fn launch_terminal(dir: &Path) -> Result<(), String> {
        let folder = if dir.is_dir() {
            dir
        } else {
            dir.parent().unwrap_or(dir)
        };
        if Command::new("wt.exe")
            .arg("-d")
            .arg(folder)
            .spawn()
            .is_ok()
        {
            return Ok(());
        }
        Command::new("powershell.exe")
            .arg("-NoExit")
            .current_dir(folder)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("Could not open terminal: {e}"))
    }

    pub fn known_folders() -> Vec<(String, PathBuf)> {
        let specs = [
            ("Desktop", &FOLDERID_Desktop),
            ("Documents", &FOLDERID_Documents),
            ("Downloads", &FOLDERID_Downloads),
            ("Pictures", &FOLDERID_Pictures),
        ];
        let mut out = Vec::new();
        for (label, id) in specs {
            if let Ok(pwstr) = unsafe { SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None) } {
                if let Ok(s) = unsafe { pwstr.to_string() } {
                    let pb = PathBuf::from(s);
                    if pb.is_dir() {
                        out.push((label.to_string(), pb));
                    }
                }
                unsafe {
                    windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
                }
            }
        }
        out
    }

    /// Queries Windows Restart Manager for processes holding locks on `paths`.
    pub fn who_is_using(paths: &[PathBuf]) -> Result<Vec<LockingProcess>, String> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }
        unsafe {
            let mut session = 0u32;
            let mut key = [0u16; 64];
            let err = RmStartSession(&mut session, 0, PWSTR(key.as_mut_ptr()));
            if err.0 != 0 {
                return Err(format!("RmStartSession failed ({})", err.0));
            }
            struct SessionGuard(u32);
            impl Drop for SessionGuard {
                fn drop(&mut self) {
                    unsafe {
                        let _ = RmEndSession(self.0);
                    }
                }
            }
            let _guard = SessionGuard(session);

            let wide_paths: Vec<Vec<u16>> = paths
                .iter()
                .map(|p| p.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect())
                .collect();
            let ptrs: Vec<PCWSTR> = wide_paths.iter().map(|v| PCWSTR(v.as_ptr())).collect();
            let reg = RmRegisterResources(session, Some(&ptrs), None, None);
            if reg.0 != 0 {
                return Err(format!("RmRegisterResources failed ({})", reg.0));
            }

            let mut needed = 0u32;
            let mut count = 0u32;
            let mut reasons = 0u32;
            let first = RmGetList(session, &mut needed, &mut count, None, &mut reasons);
            if first != ERROR_MORE_DATA && first.0 != 0 {
                return Ok(Vec::new());
            }
            if needed == 0 {
                return Ok(Vec::new());
            }
            let mut infos = vec![RM_PROCESS_INFO::default(); needed as usize];
            count = needed;
            let second = RmGetList(
                session,
                &mut needed,
                &mut count,
                Some(infos.as_mut_ptr()),
                &mut reasons,
            );
            if second.0 != 0 {
                return Err(format!("RmGetList failed ({})", second.0));
            }
            let mut out = Vec::new();
            for info in infos.into_iter().take(count as usize) {
                let app_name = utf16_z(&info.strAppName);
                let service = utf16_z(&info.strServiceShortName);
                out.push(LockingProcess {
                    pid: info.Process.dwProcessId,
                    app_name,
                    service_short_name: service,
                });
            }
            Ok(out)
        }
    }
}

impl ShellIntegration for WinShellIntegration {
    fn set_clipboard_text(&self, text: &str) -> Result<(), String> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = wide.len() * size_of::<u16>();
        unsafe {
            OpenClipboard(None).map_err(|e| e.to_string())?;
            let _ = EmptyClipboard();
            let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| {
                let _ = CloseClipboard();
                e.to_string()
            })?;
            let dst = GlobalLock(hmem) as *mut u16;
            if !dst.is_null() {
                std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(CF_UNICODETEXT.0 as u32, HANDLE(hmem.0));
            }
            let _ = CloseClipboard();
        }
        Ok(())
    }

    fn reveal(&self, paths: &[PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }

        // Normalize paths (absolute, backslashes, no \\?\ prefix) and group by containing folder.
        let mut groups: BTreeMap<String, (PathBuf, Vec<PathBuf>)> = BTreeMap::new();
        for raw in paths {
            let clean = clean_win_path(raw);
            if !clean.exists() {
                continue;
            }
            if let Some(parent) = clean.parent().filter(|p| !p.as_os_str().is_empty()) {
                let key = parent.to_string_lossy().to_lowercase();
                let entry = groups
                    .entry(key)
                    .or_insert_with(|| (parent.to_path_buf(), Vec::new()));
                entry.1.push(clean);
            } else {
                // Root drive path: open the folder itself
                let _ = Command::new("explorer.exe").arg(&clean).spawn();
            }
        }

        if groups.is_empty() {
            // If file was moved/deleted right before clicking Show, open its parent folder if it exists.
            if let Some(first) = paths.first() {
                let clean = clean_win_path(first);
                if let Some(parent) = clean.parent().filter(|p| p.exists()) {
                    return Command::new("explorer.exe")
                        .arg(parent)
                        .spawn()
                        .map(|_| ())
                        .map_err(|e| format!("Could not open File Explorer: {e}"));
                }
            }
            return Ok(());
        }

        unsafe {
            let com_init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            struct ComGuard(bool);
            impl Drop for ComGuard {
                fn drop(&mut self) {
                    if self.0 {
                        unsafe {
                            CoUninitialize();
                        }
                    }
                }
            }
            let _com = ComGuard(com_init.is_ok());

            for (_key, (folder, items)) in groups {
                let folder_w = to_wide_z(&folder);
                let folder_pidl = ILCreateFromPathW(PCWSTR(folder_w.as_ptr()));
                let mut item_pidls: Vec<*mut ITEMIDLIST> = Vec::with_capacity(items.len());
                for item in &items {
                    let iw = to_wide_z(item);
                    let pidl = ILCreateFromPathW(PCWSTR(iw.as_ptr()));
                    if !pidl.is_null() {
                        item_pidls.push(pidl);
                    }
                }

                let mut revealed = false;
                if !folder_pidl.is_null() && !item_pidls.is_empty() {
                    let children: Vec<*const ITEMIDLIST> = item_pidls
                        .iter()
                        .map(|&p| ILFindLastID(p as *const ITEMIDLIST) as *const ITEMIDLIST)
                        .collect();
                    if SHOpenFolderAndSelectItems(
                        folder_pidl as *const ITEMIDLIST,
                        Some(&children),
                        0,
                    )
                    .is_ok()
                    {
                        revealed = true;
                    }
                }

                if !folder_pidl.is_null() {
                    ILFree(Some(folder_pidl as *const ITEMIDLIST));
                }
                for p in item_pidls {
                    ILFree(Some(p as *const ITEMIDLIST));
                }

                if !revealed {
                    // Safe fallback: raw_arg keeps `/select,` unquoted so spaces in paths work.
                    if let Some(first_item) = items.first() {
                        let _ = Command::new("explorer.exe")
                            .raw_arg(format!("/select,\"{}\"", first_item.display()))
                            .spawn();
                    }
                }
            }
        }
        Ok(())
    }

    fn share(&self, paths: &[PathBuf]) -> Result<(), String> {
        // Reveal and copy files as safe cross-Windows share fallback.
        self.copy_files(paths)?;
        self.reveal(paths)
    }

    fn float_files(&self, paths: &[PathBuf]) -> Result<(), String> {
        if let Some(ref cb) = *self.on_float.lock() {
            cb(paths);
        }
        Ok(())
    }

    fn recycle(&self, paths: &[PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut double_null: Vec<u16> = Vec::new();
        for p in paths {
            double_null.extend(p.to_string_lossy().encode_utf16());
            double_null.push(0);
        }
        double_null.push(0);

        let mut op = SHFILEOPSTRUCTW {
            wFunc: FO_DELETE,
            pFrom: PCWSTR(double_null.as_ptr()),
            fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
            ..Default::default()
        };
        let code = unsafe { SHFileOperationW(&mut op) };
        if code == 0 {
            Ok(())
        } else {
            Err(format!("Recycle Bin operation failed (code {code})"))
        }
    }

    fn copy_image(&self, path: &Path) -> Result<(), String> {
        self.copy_files(&[path.to_path_buf()])
    }

    fn copy_files(&self, paths: &[PathBuf]) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut wide_list: Vec<u16> = Vec::new();
        for p in paths {
            wide_list.extend(p.to_string_lossy().encode_utf16());
            wide_list.push(0);
        }
        wide_list.push(0);

        let header_size = size_of::<DROPFILES>();
        let total_bytes = header_size + wide_list.len() * size_of::<u16>();

        unsafe {
            OpenClipboard(None).map_err(|e| e.to_string())?;
            let _ = EmptyClipboard();
            let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, total_bytes).map_err(|e| {
                let _ = CloseClipboard();
                e.to_string()
            })?;
            let ptr = GlobalLock(hmem) as *mut u8;
            if !ptr.is_null() {
                let df = DROPFILES {
                    pFiles: header_size as u32,
                    pt: Default::default(),
                    fNC: false.into(),
                    fWide: true.into(),
                };
                std::ptr::write(ptr as *mut DROPFILES, df);
                std::ptr::copy_nonoverlapping(
                    wide_list.as_ptr(),
                    ptr.add(header_size) as *mut u16,
                    wide_list.len(),
                );
                let _ = GlobalUnlock(hmem);
                let _ = SetClipboardData(CF_HDROP.0 as u32, HANDLE(hmem.0));
            }
            let _ = CloseClipboard();
        }
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<(), String> {
        let wide_url: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
        let wide_open: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            ShellExecuteW(
                None,
                PCWSTR(wide_open.as_ptr()),
                PCWSTR(wide_url.as_ptr()),
                None,
                None,
                SW_SHOWNORMAL,
            );
        }
        Ok(())
    }
}

fn to_wide_z(path: &Path) -> Vec<u16> {
    path.to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect()
}

/// Converts any path into a clean absolute Windows path without the `\\?\` verbatim prefix
/// and with native backslashes so Shell APIs (`ILCreateFromPathW` / `explorer.exe`) always succeed.
fn clean_win_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(canon) = std::fs::canonicalize(path) {
        canon
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let s = abs.to_string_lossy().replace('/', "\\");
    let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = s.strip_prefix(r"\\?\") {
        plain.to_string()
    } else {
        s
    };
    PathBuf::from(stripped)
}

fn utf16_z(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_win_path_strips_verbatim_prefix_and_normalizes_slashes() {
        assert_eq!(
            clean_win_path(Path::new(r"\\?\G:\Proyectos C++\03 snapshot.pdf")),
            PathBuf::from(r"G:\Proyectos C++\03 snapshot.pdf")
        );
        assert_eq!(
            clean_win_path(Path::new(r"\\?\UNC\server\share\file name.png")),
            PathBuf::from(r"\\server\share\file name.png")
        );
        assert_eq!(
            clean_win_path(Path::new("C:/Users/test/my file (2).mp3")),
            PathBuf::from(r"C:\Users\test\my file (2).mp3")
        );
    }
}
