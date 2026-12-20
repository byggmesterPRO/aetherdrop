use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crossbeam_channel::Sender;
use aetherdrop_core::{FileSet, WebLink};
use parking_lot::Mutex;
use windows::core::{implement, w, Result as WinResult, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT, POINTL};
use windows::Win32::System::Com::{
    CoCreateInstance, IDataObject, CLSCTX_INPROC_SERVER, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::{
    IDropTarget, IDropTarget_Impl, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop,
    CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::{CLSID_DragDropHelper, DragQueryFileW, IDropTargetHelper, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, ShowWindow, SW_HIDE, SW_SHOWNOACTIVATE,
};

static LINK_SUPPORT_ENABLED: AtomicBool = AtomicBool::new(true);

/// Enables or disables web link detection when dragging URLs onto the Orbit wheel.
pub fn set_link_support_enabled(enabled: bool) {
    LINK_SUPPORT_ENABLED.store(enabled, Ordering::Relaxed);
}

/// Returns whether web link drag support is currently enabled.
pub fn is_link_support_enabled() -> bool {
    LINK_SUPPORT_ENABLED.load(Ordering::Relaxed)
}

/// Events forwarded from COM `IDropTarget` to the radial wheel controller.
#[derive(Debug, Clone)]
pub enum DropEvent {
    DragEnter {
        files: FileSet,
        x: i32,
        y: i32,
    },
    DragOver {
        x: i32,
        y: i32,
        ctrl_held: bool,
        alt_held: bool,
    },
    DragLeave,
    Drop {
        files: FileSet,
        x: i32,
        y: i32,
        ctrl_held: bool,
        alt_held: bool,
    },
}

#[implement(IDropTarget)]
struct ComDropTarget {
    hwnd: HWND,
    tx: Sender<DropEvent>,
    helper: Mutex<Option<IDropTargetHelper>>,
    current_files: Mutex<FileSet>,
}

impl ComDropTarget {
    fn new(hwnd: HWND, tx: Sender<DropEvent>) -> Self {
        let helper = unsafe {
            CoCreateInstance::<_, IDropTargetHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok()
        };
        Self {
            hwnd,
            tx,
            helper: Mutex::new(helper),
            current_files: Mutex::new(FileSet::empty()),
        }
    }
}

impl IDropTarget_Impl for ComDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Option<&IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let files = pdataobj.map(read_data_object).unwrap_or_else(FileSet::empty);
        let has_files = !files.is_empty();
        *self.current_files.lock() = files.clone();

        // COPY-only: never answer DROPEFFECT_MOVE so originals are protected.
        let effect = if has_files {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = effect;
            }
            if let Some(ref helper) = *self.helper.lock() {
                if let Some(obj) = pdataobj {
                    let p = POINT { x: pt.x, y: pt.y };
                    let _ = helper.DragEnter(self.hwnd, obj, &p, effect);
                    let _ = helper.Show(false);
                }
            }
            set_sys_drag_image_visible(false);
        }
        let _ = self.tx.send(DropEvent::DragEnter {
            files,
            x: pt.x,
            y: pt.y,
        });
        Ok(())
    }

    fn DragOver(
        &self,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let has_files = !self.current_files.lock().is_empty();
        let effect = if has_files {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = effect;
            }
            if let Some(ref helper) = *self.helper.lock() {
                let _ = helper.Show(false);
            }
            set_sys_drag_image_visible(false);
        }
        let ctrl_held = (grfkeystate.0 & 0x0008) != 0; // MK_CONTROL
        let alt_held = (grfkeystate.0 & 0x0020) != 0; // MK_ALT
        let _ = self.tx.send(DropEvent::DragOver {
            x: pt.x,
            y: pt.y,
            ctrl_held,
            alt_held,
        });
        Ok(())
    }

    fn DragLeave(&self) -> WinResult<()> {
        *self.current_files.lock() = FileSet::empty();
        unsafe {
            set_sys_drag_image_visible(true);
            if let Some(ref helper) = *self.helper.lock() {
                let _ = helper.Show(true);
                let _ = helper.DragLeave();
            }
        }
        let _ = self.tx.send(DropEvent::DragLeave);
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Option<&IDataObject>,
        grfkeystate: MODIFIERKEYS_FLAGS,
        pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> WinResult<()> {
        let prev = self.current_files.lock().clone();
        let files = if !prev.is_empty() {
            prev
        } else {
            pdataobj
                .map(read_data_object)
                .unwrap_or_else(FileSet::empty)
        };
        let effect = if !files.is_empty() {
            DROPEFFECT_COPY
        } else {
            DROPEFFECT_NONE
        };
        unsafe {
            if !pdweffect.is_null() {
                *pdweffect = effect;
            }
            set_sys_drag_image_visible(true);
            if let Some(ref helper) = *self.helper.lock() {
                let _ = helper.Show(true);
                if let Some(obj) = pdataobj {
                    let p = POINT { x: pt.x, y: pt.y };
                    let _ = helper.Drop(obj, &p, effect);
                }
            }
        }
        let ctrl_held = (grfkeystate.0 & 0x0008) != 0;
        let alt_held = (grfkeystate.0 & 0x0020) != 0;
        *self.current_files.lock() = FileSet::empty();
        let _ = self.tx.send(DropEvent::Drop {
            files,
            x: pt.x,
            y: pt.y,
            ctrl_held,
            alt_held,
        });
        Ok(())
    }
}

/// Hides or restores Windows' floating Shell drag ghost window (`SysDragImage`)
/// so the dragged file thumbnail does not obscure the AetherDrop radial wheel.
unsafe fn set_sys_drag_image_visible(visible: bool) {
    if let Ok(hwnd) = FindWindowW(w!("SysDragImage"), PCWSTR::null()) {
        if !hwnd.is_invalid() {
            let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}

/// Manages COM `RegisterDragDrop` / `RevokeDragDrop` for a window handle.
pub struct NativeDropTarget {
    hwnd: HWND,
    _target: Arc<IDropTarget>,
}

impl NativeDropTarget {
    pub fn register(hwnd: HWND, tx: Sender<DropEvent>) -> Result<Self, String> {
        let target: IDropTarget = ComDropTarget::new(hwnd, tx).into();
        unsafe {
            let _ = RevokeDragDrop(hwnd);
            RegisterDragDrop(hwnd, &target).map_err(|e| e.to_string())?;
        }
        Ok(Self {
            hwnd,
            _target: Arc::new(target),
        })
    }
}

impl Drop for NativeDropTarget {
    fn drop(&mut self) {
        unsafe {
            let _ = RevokeDragDrop(self.hwnd);
        }
    }
}

/// Reads files or web links from a COM `IDataObject` in AetherDrop's priority order:
/// 1. `CF_HDROP` (local files)
/// 2. `text/x-moz-url` (Chromium/Firefox UTF-16 `URL\nTitle`)
/// 3. `UniformResourceLocatorW` (Windows UTF-16 URL)
/// 4. `UniformResourceLocator` (Windows UTF-8/ANSI URL)
/// 5. `CF_UNICODETEXT` (valid existing paths or HTTP(S) web link)
fn read_data_object(obj: &IDataObject) -> FileSet {
    if let Some(paths) = read_hdrop(obj) {
        if !paths.is_empty() {
            return FileSet::from_paths(paths);
        }
    }
    let links_enabled = is_link_support_enabled();
    if links_enabled {
        if let Some((url, title)) = read_browser_url(obj) {
            if WebLink::is_ytdlp_supported(&url) {
                if let Ok(shortcut) = WebLink::shortcut(&url, title.as_deref()) {
                    return FileSet::from_paths([shortcut]);
                }
            }
        }
    }
    if let Some(text) = read_unicode_text(obj) {
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if !lines.is_empty() && lines.len() <= 1000 {
            let paths: Vec<PathBuf> = lines
                .iter()
                .map(|l| PathBuf::from(l.trim_matches('"')))
                .collect();
            if paths.iter().all(|p| p.is_absolute() && p.exists()) {
                return FileSet::from_paths(paths);
            }
            if links_enabled {
                if let Some(url) = WebLink::parse(lines[0]) {
                    if WebLink::is_ytdlp_supported(&url) {
                        let title = lines.get(1).copied();
                        if let Ok(shortcut) = WebLink::shortcut(&url, title) {
                            return FileSet::from_paths([shortcut]);
                        }
                    }
                }
            }
        }
    }
    FileSet::empty()
}

fn read_browser_url(obj: &IDataObject) -> Option<(String, Option<String>)> {
    // 1. text/x-moz-url: UTF-16LE "<url>\n<title>"
    let cf_moz = unsafe { RegisterClipboardFormatW(w!("text/x-moz-url")) };
    if cf_moz != 0 {
        if let Some(raw) = read_utf16_format(obj, cf_moz as u16) {
            let mut lines = raw.lines().map(str::trim).filter(|l| !l.is_empty());
            if let Some(first) = lines.next() {
                if let Some(url) = WebLink::parse(first) {
                    let title = lines.next().map(ToOwned::to_owned);
                    return Some((url, title));
                }
            }
        }
    }
    // 2. UniformResourceLocatorW: UTF-16LE "<url>"
    let cf_url_w = unsafe { RegisterClipboardFormatW(w!("UniformResourceLocatorW")) };
    if cf_url_w != 0 {
        if let Some(raw) = read_utf16_format(obj, cf_url_w as u16) {
            if let Some(url) = WebLink::parse(&raw) {
                return Some((url, None));
            }
        }
    }
    // 3. UniformResourceLocator: ANSI/UTF-8 "<url>"
    let cf_url_a = unsafe { RegisterClipboardFormatW(w!("UniformResourceLocator")) };
    if cf_url_a != 0 {
        if let Some(raw) = read_ansi_format(obj, cf_url_a as u16) {
            if let Some(url) = WebLink::parse(&raw) {
                return Some((url, None));
            }
        }
    }
    None
}

fn read_hdrop(obj: &IDataObject) -> Option<Vec<PathBuf>> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let mut medium = obj.GetData(&fmt).ok()?;
        let hglobal = medium.u.hGlobal;
        let ptr = GlobalLock(hglobal);
        if ptr.is_null() {
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let hdrop = HDROP(ptr);
        let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
        let mut out = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(hdrop, i, None);
            if len > 0 {
                let mut buf = vec![0u16; len as usize + 1];
                let written = DragQueryFileW(hdrop, i, Some(&mut buf));
                if written > 0 {
                    out.push(PathBuf::from(String::from_utf16_lossy(&buf[..written as usize])));
                }
            }
        }
        let _ = GlobalUnlock(hglobal);
        ReleaseStgMedium(&mut medium);
        Some(out)
    }
}

fn read_unicode_text(obj: &IDataObject) -> Option<String> {
    read_utf16_format(obj, CF_UNICODETEXT.0)
}

fn read_utf16_format(obj: &IDataObject, cf_format: u16) -> Option<String> {
    let fmt = FORMATETC {
        cfFormat: cf_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let mut medium = obj.GetData(&fmt).ok()?;
        let hglobal = medium.u.hGlobal;
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let mut len = 0usize;
        while len < 65536 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(hglobal);
        ReleaseStgMedium(&mut medium);
        Some(text)
    }
}

fn read_ansi_format(obj: &IDataObject, cf_format: u16) -> Option<String> {
    let fmt = FORMATETC {
        cfFormat: cf_format,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    unsafe {
        let mut medium = obj.GetData(&fmt).ok()?;
        let hglobal = medium.u.hGlobal;
        let ptr = GlobalLock(hglobal) as *const u8;
        if ptr.is_null() {
            ReleaseStgMedium(&mut medium);
            return None;
        }
        let mut len = 0usize;
        while len < 65536 && *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf8_lossy(slice).into_owned();
        let _ = GlobalUnlock(hglobal);
        ReleaseStgMedium(&mut medium);
        Some(text)
    }
}
