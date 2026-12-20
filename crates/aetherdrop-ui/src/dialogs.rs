use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aetherdrop_core::{
    CustomActionKind, CustomWheelAction, ExactSize, Loc, MetadataEdit, OperationMode, TrimRange,
};
use aetherdrop_windows::{load_app_icon, WindowsTheme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontW, DeleteObject, GetDC, GetStockObject, GetTextExtentPoint32W, ReleaseDC,
    SelectObject, HFONT, WHITE_BRUSH,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    GetWindowTextLengthW, GetWindowTextW, LoadCursorW, MessageBoxW, RegisterClassW, SendMessageW,
    SetForegroundWindow, SetWindowTextW, ShowWindow, TranslateMessage, BM_GETCHECK, BM_SETCHECK,
    BS_AUTOCHECKBOX, BS_PUSHBUTTON, CBN_SELCHANGE, CB_ADDSTRING, CB_GETCURSEL, CB_SETCURSEL,
    CBS_DROPDOWNLIST, CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, ES_AUTOHSCROLL, ES_AUTOVSCROLL,
    ES_MULTILINE, ES_NUMBER, ES_READONLY, HMENU, IDC_ARROW, MB_ICONINFORMATION, MB_OK, MSG,
    SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_SETFONT, WNDCLASSW,
    WS_BORDER, WS_CAPTION, WS_CHILD, WS_EX_APPWINDOW, WS_HSCROLL, WS_MINIMIZEBOX, WS_SYSMENU,
    WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
};

/// Result action from `FileInfoDialog`.
#[derive(Debug, Clone)]
pub enum FileInfoAction {
    Close,
    CopyReport,
    Reveal,
    Metadata(MetadataEdit),
}

/// Parameters returned by `PhotoEditDialog`.
#[derive(Debug, Clone, Copy)]
pub struct PhotoEditParams {
    pub brightness: i32, // -100..=100
    pub contrast: i32,   // -100..=100
    pub rotate_deg: u16, // 0, 90, 180, 270
    pub flip_h: bool,
    pub flip_v: bool,
    pub grayscale: bool,
    pub crop_percent: u32, // 0..=40
}

// ============================================================================
// 1. Native Windows Folder Picker (IFileOpenDialog with FOS_PICKFOLDERS)
// ============================================================================

pub fn pick_folder_dialog(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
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
        let _guard = ComGuard(com.is_ok());

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM);
        let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = dialog.SetTitle(PCWSTR(wide_title.as_ptr()));
        if dialog.Show(owner).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        path_str.map(PathBuf::from)
    }
}

/// Native Windows file picker (`IFileOpenDialog`) for choosing `.bat`/`.cmd` scripts or `.exe`/`.lnk` apps.
pub fn pick_file_dialog(
    owner: HWND,
    title: &str,
    filters: &[(&str, &str)],
) -> Option<PathBuf> {
    unsafe {
        let com = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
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
        let _guard = ComGuard(com.is_ok());

        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = dialog.GetOptions().unwrap_or_default();
        let _ = dialog.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST);

        let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let _ = dialog.SetTitle(PCWSTR(wide_title.as_ptr()));

        let wide_filters: Vec<(Vec<u16>, Vec<u16>)> = filters
            .iter()
            .map(|(name, spec)| {
                (
                    name.encode_utf16().chain(std::iter::once(0)).collect(),
                    spec.encode_utf16().chain(std::iter::once(0)).collect(),
                )
            })
            .collect();
        if !wide_filters.is_empty() {
            let specs: Vec<COMDLG_FILTERSPEC> = wide_filters
                .iter()
                .map(|(n, s)| COMDLG_FILTERSPEC {
                    pszName: PCWSTR(n.as_ptr()),
                    pszSpec: PCWSTR(s.as_ptr()),
                })
                .collect();
            let _ = dialog.SetFileTypes(&specs);
        }

        if dialog.Show(owner).is_err() {
            return None;
        }
        let item = dialog.GetResult().ok()?;
        let pwstr = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let path_str = pwstr.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void));
        path_str.map(PathBuf::from)
    }
}

// ============================================================================
// 2. Native File Info & Metadata Dialog (`tool.meta.info`)
// ============================================================================

const ID_INFO_COPY: usize = 2001;
const ID_INFO_STRIP: usize = 2002;
const ID_INFO_NOGPS: usize = 2003;
const ID_INFO_REVEAL: usize = 2004;
const ID_INFO_CLOSE: usize = 2005;

struct InfoDlgState {
    action: FileInfoAction,
    done: bool,
}

thread_local! {
    static INFO_STATE: RefCell<Option<InfoDlgState>> = const { RefCell::new(None) };
}

pub fn open_file_info_dialog(
    owner: HWND,
    file_name: &str,
    report_text: &str,
    can_strip: bool,
) -> FileInfoAction {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            return FileInfoAction::Close;
        };
        let cls = w!("AetherDrop.FileInfoDialogClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(info_wnd_proc),
            hInstance: hinst.into(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = format!("{} — {file_name}", Loc::t("File Info"));
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let Ok(hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            700,
            520,
            owner,
            None,
            hinst,
            None,
        ) else {
            return FileInfoAction::Close;
        };

        let sys = WindowsTheme::query();
        WindowsTheme::apply_window_backdrop(hwnd, sys.is_dark, false);

        let font = make_font("Segoe UI", -14, 400);
        let mono_font = make_font("Consolas", -13, 400);

        let w_report: Vec<u16> = report_text.encode_utf16().chain(std::iter::once(0)).collect();
        let ed = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("EDIT"),
            PCWSTR(w_report.as_ptr()),
            WS_CHILD
                | WS_VISIBLE
                | WS_BORDER
                | WS_VSCROLL
                | WS_HSCROLL
                | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL | ES_AUTOHSCROLL) as u32),
            16,
            16,
            652,
            408,
            hwnd,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        SendMessageW(ed, WM_SETFONT, WPARAM(mono_font.0 as usize), LPARAM(1));

        let lbl_copy = Loc::t("Copy info");
        let lbl_reveal = Loc::t("Show in folder");
        let lbl_strip = Loc::t("Remove metadata");
        let lbl_nogps = Loc::t("Remove location");
        let lbl_close = Loc::t("Close");

        let mut bx = 16;
        let w_copy = measure_btn_w(hwnd, font, &lbl_copy, 84, 150);
        add_btn(hwnd, bx, 438, w_copy, 32, &lbl_copy, ID_INFO_COPY, font);
        bx += w_copy + 8;
        let w_reveal = measure_btn_w(hwnd, font, &lbl_reveal, 96, 165);
        add_btn(hwnd, bx, 438, w_reveal, 32, &lbl_reveal, ID_INFO_REVEAL, font);
        bx += w_reveal + 8;
        if can_strip {
            let w_strip = measure_btn_w(hwnd, font, &lbl_strip, 108, 175);
            add_btn(hwnd, bx, 438, w_strip, 32, &lbl_strip, ID_INFO_STRIP, font);
            bx += w_strip + 8;
            let w_nogps = measure_btn_w(hwnd, font, &lbl_nogps, 104, 165);
            add_btn(hwnd, bx, 438, w_nogps, 32, &lbl_nogps, ID_INFO_NOGPS, font);
        }
        let w_close = measure_btn_w(hwnd, font, &lbl_close, 80, 140);
        add_btn(hwnd, 668 - w_close, 438, w_close, 32, &lbl_close, ID_INFO_CLOSE, font);

        INFO_STATE.with(|c| {
            *c.borrow_mut() = Some(InfoDlgState {
                action: FileInfoAction::Close,
                done: false,
            });
        });

        run_modal(owner, hwnd, || {
            INFO_STATE.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true))
        });

        let _ = DeleteObject(font);
        let _ = DeleteObject(mono_font);

        INFO_STATE.with(|c| {
            c.borrow_mut()
                .take()
                .map(|s| s.action)
                .unwrap_or(FileInfoAction::Close)
        })
    }
}

unsafe extern "system" fn info_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let action = match id {
                ID_INFO_COPY => Some(FileInfoAction::CopyReport),
                ID_INFO_REVEAL => Some(FileInfoAction::Reveal),
                ID_INFO_STRIP => Some(FileInfoAction::Metadata(MetadataEdit {
                    strip_all: true,
                    ..Default::default()
                })),
                ID_INFO_NOGPS => Some(FileInfoAction::Metadata(MetadataEdit {
                    remove_location: true,
                    ..Default::default()
                })),
                ID_INFO_CLOSE => Some(FileInfoAction::Close),
                _ => None,
            };
            if let Some(act) = action {
                INFO_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        st.action = act;
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_CLOSE => {
            INFO_STATE.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.done = true;
                }
            });
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ============================================================================
// 3. Exact Size Dialog (`tool.image.resize.exact`)
// ============================================================================

const ID_ES_OK: usize = 2101;
const ID_ES_CANCEL: usize = 2102;

struct ExactSizeDlgState {
    ed_w: HWND,
    ed_h: HWND,
    chk_crop: HWND,
    ed_min: HWND,
    ed_max: HWND,
    result: Option<ExactSize>,
    done: bool,
}

thread_local! {
    static ES_STATE: RefCell<Option<ExactSizeDlgState>> = const { RefCell::new(None) };
}

pub fn open_exact_size_dialog(owner: HWND, initial: &ExactSize) -> Option<ExactSize> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cls = w!("AetherDrop.ExactSizeDialogClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(es_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = format!("AetherDrop — {}", Loc::t("Exact Size"));
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            440,
            290,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;

        WindowsTheme::apply_window_backdrop(hwnd, WindowsTheme::query().is_dark, false);
        let font = make_font("Segoe UI", -14, 400);

        add_lbl(hwnd, 20, 20, 185, 22, &Loc::t("Width (px):"), font);
        let ed_w = add_edit(hwnd, 212, 16, 185, 24, true, font);
        if let Some(w) = initial.width {
            set_txt(ed_w, &w.to_string());
        }

        add_lbl(hwnd, 20, 56, 185, 22, &Loc::t("Height (px):"), font);
        let ed_h = add_edit(hwnd, 212, 52, 185, 24, true, font);
        if let Some(h) = initial.height {
            set_txt(ed_h, &h.to_string());
        }

        let chk_crop = add_chk(
            hwnd,
            20,
            92,
            385,
            22,
            &Loc::t("Crop to fill (unchecked = stretch)"),
            font,
        );
        SendMessageW(chk_crop, BM_SETCHECK, WPARAM(if initial.crop { 1 } else { 0 }), LPARAM(0));

        add_lbl(hwnd, 20, 128, 185, 22, &Loc::t("Min size (KB, optional):"), font);
        let ed_min = add_edit(hwnd, 212, 124, 185, 24, true, font);
        if let Some(m) = initial.min_kb {
            set_txt(ed_min, &m.to_string());
        }

        add_lbl(hwnd, 20, 164, 185, 22, &Loc::t("Max size (KB, optional):"), font);
        let ed_max = add_edit(hwnd, 212, 160, 185, 24, true, font);
        if let Some(m) = initial.max_kb {
            set_txt(ed_max, &m.to_string());
        }

        let lbl_cancel = Loc::t("Cancel");
        let lbl_ok = Loc::t("Resize");
        let w_ok = measure_btn_w(hwnd, font, &lbl_ok, 88, 160);
        let w_cancel = measure_btn_w(hwnd, font, &lbl_cancel, 88, 150);
        add_btn(hwnd, 397 - w_ok, 206, w_ok, 32, &lbl_ok, ID_ES_OK, font);
        add_btn(hwnd, 397 - w_ok - 10 - w_cancel, 206, w_cancel, 32, &lbl_cancel, ID_ES_CANCEL, font);

        ES_STATE.with(|c| {
            *c.borrow_mut() = Some(ExactSizeDlgState {
                ed_w,
                ed_h,
                chk_crop,
                ed_min,
                ed_max,
                result: None,
                done: false,
            });
        });

        run_modal(owner, hwnd, || {
            ES_STATE.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true))
        });

        let _ = DeleteObject(font);
        ES_STATE.with(|c| c.borrow_mut().take().and_then(|s| s.result))
    }
}

unsafe extern "system" fn es_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => match (wparam.0 & 0xFFFF) as usize {
            ID_ES_OK => {
                let mut valid = false;
                ES_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        let spec = ExactSize {
                            width: get_txt(st.ed_w).trim().parse().ok(),
                            height: get_txt(st.ed_h).trim().parse().ok(),
                            crop: SendMessageW(st.chk_crop, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                            min_kb: get_txt(st.ed_min).trim().parse().ok(),
                            max_kb: get_txt(st.ed_max).trim().parse().ok(),
                        };
                        if let Some(problem) = spec.problem() {
                            show_info_box(hwnd, &Loc::t("Invalid size"), problem);
                        } else {
                            st.result = Some(spec);
                            st.done = true;
                            valid = true;
                        }
                    }
                });
                if valid {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            ID_ES_CANCEL => {
                ES_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            _ => {}
        },
        WM_CLOSE => {
            ES_STATE.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.done = true;
                }
            });
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ============================================================================
// 4. Trim Media Dialog (`tool.media.trim`)
// ============================================================================

const ID_TRIM_OK: usize = 2201;
const ID_TRIM_CANCEL: usize = 2202;

struct TrimDlgState {
    ed_start: HWND,
    ed_end: HWND,
    result: Option<TrimRange>,
    done: bool,
}

thread_local! {
    static TRIM_STATE: RefCell<Option<TrimDlgState>> = const { RefCell::new(None) };
}

pub fn open_trim_dialog(owner: HWND, file_name: &str, duration_secs: Option<f64>) -> Option<TrimRange> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cls = w!("AetherDrop.TrimDialogClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(trim_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = format!("AetherDrop — {} — {file_name}", Loc::t("Trim"));
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            430,
            230,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;

        WindowsTheme::apply_window_backdrop(hwnd, WindowsTheme::query().is_dark, false);
        let font = make_font("Segoe UI", -14, 400);

        let dur_label = match duration_secs {
            Some(d) => {
                let d_str = fmt_time(d);
                Loc::fmt(
                    "Detected duration: {0}  (format: mm:ss or seconds)",
                    &[&d_str],
                )
            }
            None => Loc::t("Enter start and end times (mm:ss or seconds):"),
        };
        add_lbl(hwnd, 20, 16, 385, 22, &dur_label, font);

        add_lbl(hwnd, 20, 54, 150, 22, &Loc::t("Start time:"), font);
        let ed_start = add_edit(hwnd, 175, 50, 212, 24, false, font);
        set_txt(ed_start, "00:00");

        add_lbl(hwnd, 20, 92, 150, 22, &Loc::t("End time:"), font);
        let ed_end = add_edit(hwnd, 175, 88, 212, 24, false, font);
        set_txt(ed_end, &fmt_time(duration_secs.unwrap_or(10.0)));

        let lbl_cancel = Loc::t("Cancel");
        let lbl_ok = Loc::t("Trim");
        let w_ok = measure_btn_w(hwnd, font, &lbl_ok, 88, 160);
        let w_cancel = measure_btn_w(hwnd, font, &lbl_cancel, 88, 150);
        add_btn(hwnd, 387 - w_ok, 142, w_ok, 32, &lbl_ok, ID_TRIM_OK, font);
        add_btn(hwnd, 387 - w_ok - 10 - w_cancel, 142, w_cancel, 32, &lbl_cancel, ID_TRIM_CANCEL, font);

        TRIM_STATE.with(|c| {
            *c.borrow_mut() = Some(TrimDlgState {
                ed_start,
                ed_end,
                result: None,
                done: false,
            });
        });

        run_modal(owner, hwnd, || {
            TRIM_STATE.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true))
        });

        let _ = DeleteObject(font);
        TRIM_STATE.with(|c| c.borrow_mut().take().and_then(|s| s.result))
    }
}

unsafe extern "system" fn trim_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => match (wparam.0 & 0xFFFF) as usize {
            ID_TRIM_OK => {
                let mut valid = false;
                TRIM_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        let s_opt = parse_time(&get_txt(st.ed_start));
                        let e_opt = parse_time(&get_txt(st.ed_end));
                        match (s_opt, e_opt) {
                            (Some(s), Some(e)) if e > s => {
                                st.result = Some(TrimRange::new(
                                    Duration::from_secs_f64(s),
                                    Duration::from_secs_f64(e),
                                ));
                                st.done = true;
                                valid = true;
                            }
                            _ => {
                                show_info_box(
                                    hwnd,
                                    &Loc::t("Invalid trim range"),
                                    &Loc::t("End time must be greater than start time (e.g. 00:05 to 00:20)."),
                                );
                            }
                        }
                    }
                });
                if valid {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            ID_TRIM_CANCEL => {
                TRIM_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            _ => {}
        },
        WM_CLOSE => {
            TRIM_STATE.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.done = true;
                }
            });
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ============================================================================
// 5. Photo Edit Dialog (`tool.image.edit`)
// ============================================================================

const ID_PE_OK: usize = 2301;
const ID_PE_CANCEL: usize = 2302;

struct PhotoEditDlgState {
    ed_bright: HWND,
    ed_contrast: HWND,
    cb_rot: HWND,
    ed_crop: HWND,
    chk_fliph: HWND,
    chk_flipv: HWND,
    chk_gray: HWND,
    result: Option<PhotoEditParams>,
    done: bool,
}

thread_local! {
    static PE_STATE: RefCell<Option<PhotoEditDlgState>> = const { RefCell::new(None) };
}

pub fn open_photo_edit_dialog(owner: HWND, file_name: &str) -> Option<PhotoEditParams> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cls = w!("AetherDrop.PhotoEditDialogClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(pe_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = format!("AetherDrop — {} — {file_name}", Loc::t("Edit"));
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            450,
            340,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;

        WindowsTheme::apply_window_backdrop(hwnd, WindowsTheme::query().is_dark, false);
        let font = make_font("Segoe UI", -14, 400);

        add_lbl(hwnd, 20, 20, 195, 22, &Loc::t("Brightness (-100 to 100):"), font);
        let ed_bright = add_edit(hwnd, 222, 16, 185, 24, false, font);
        set_txt(ed_bright, "0");

        add_lbl(hwnd, 20, 56, 195, 22, &Loc::t("Contrast (-100 to 100):"), font);
        let ed_contrast = add_edit(hwnd, 222, 52, 185, 24, false, font);
        set_txt(ed_contrast, "0");

        add_lbl(hwnd, 20, 92, 195, 22, &Loc::t("Rotate:"), font);
        let cb_rot = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("COMBOBOX"),
            None,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            222,
            88,
            185,
            140,
            hwnd,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        SendMessageW(cb_rot, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        for key in ["0° (none)", "90° clockwise", "180°", "270° counter-clockwise"] {
            let label = Loc::t(key);
            let w_l: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
            SendMessageW(cb_rot, CB_ADDSTRING, WPARAM(0), LPARAM(w_l.as_ptr() as isize));
        }
        SendMessageW(cb_rot, CB_SETCURSEL, WPARAM(0), LPARAM(0));

        add_lbl(hwnd, 20, 128, 195, 22, &Loc::t("Trim border crop (% 0-40):"), font);
        let ed_crop = add_edit(hwnd, 222, 124, 185, 24, true, font);
        set_txt(ed_crop, "0");

        let chk_fliph = add_chk(hwnd, 20, 164, 385, 22, &Loc::t("Flip horizontal"), font);
        let chk_flipv = add_chk(hwnd, 20, 190, 385, 22, &Loc::t("Flip vertical"), font);
        let chk_gray = add_chk(hwnd, 20, 216, 385, 22, &Loc::t("Convert to grayscale"), font);

        let lbl_cancel = Loc::t("Cancel");
        let lbl_ok = Loc::t("Save copy");
        let w_ok = measure_btn_w(hwnd, font, &lbl_ok, 92, 175);
        let w_cancel = measure_btn_w(hwnd, font, &lbl_cancel, 88, 150);
        add_btn(hwnd, 407 - w_ok, 256, w_ok, 32, &lbl_ok, ID_PE_OK, font);
        add_btn(hwnd, 407 - w_ok - 10 - w_cancel, 256, w_cancel, 32, &lbl_cancel, ID_PE_CANCEL, font);

        PE_STATE.with(|c| {
            *c.borrow_mut() = Some(PhotoEditDlgState {
                ed_bright,
                ed_contrast,
                cb_rot,
                ed_crop,
                chk_fliph,
                chk_flipv,
                chk_gray,
                result: None,
                done: false,
            });
        });

        run_modal(owner, hwnd, || {
            PE_STATE.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true))
        });

        let _ = DeleteObject(font);
        PE_STATE.with(|c| c.borrow_mut().take().and_then(|s| s.result))
    }
}

unsafe extern "system" fn pe_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => match (wparam.0 & 0xFFFF) as usize {
            ID_PE_OK => {
                PE_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        let rot = match SendMessageW(st.cb_rot, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 {
                            1 => 90,
                            2 => 180,
                            3 => 270,
                            _ => 0,
                        };
                        st.result = Some(PhotoEditParams {
                            brightness: get_txt(st.ed_bright).trim().parse::<i32>().unwrap_or(0).clamp(-100, 100),
                            contrast: get_txt(st.ed_contrast).trim().parse::<i32>().unwrap_or(0).clamp(-100, 100),
                            rotate_deg: rot,
                            flip_h: SendMessageW(st.chk_fliph, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                            flip_v: SendMessageW(st.chk_flipv, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                            grayscale: SendMessageW(st.chk_gray, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                            crop_percent: get_txt(st.ed_crop).trim().parse::<u32>().unwrap_or(0).min(40),
                        });
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            ID_PE_CANCEL => {
                PE_STATE.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
            _ => {}
        },
        WM_CLOSE => {
            PE_STATE.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.done = true;
                }
            });
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

// ============================================================================
// 6. Add / Edit Custom Orbit Element Dialog (Settings -> Wheel)
// ============================================================================

const ID_CA_OK: usize = 2401;
const ID_CA_CANCEL: usize = 2402;
const ID_CA_BROWSE: usize = 2403;
const ID_CA_KIND: usize = 2404;

struct CustomActionDlgState {
    original_id: String,
    enabled: bool,
    ed_name: HWND,
    cb_kind: HWND,
    ed_target: HWND,
    ed_args: HWND,
    cb_mode: HWND,
    ed_exts: HWND,
    chk_per_file: HWND,
    chk_console: HWND,
    result: Option<CustomWheelAction>,
    done: bool,
}

thread_local! {
    static CA_STATE: RefCell<Option<CustomActionDlgState>> = const { RefCell::new(None) };
}

/// Opens a native modal dialog to create or edit a custom Orbit wheel element
/// (`.bat` script, console command, or open/share with a specific app).
pub fn open_custom_action_dialog(
    owner: HWND,
    initial: Option<&CustomWheelAction>,
) -> Option<CustomWheelAction> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cls = w!("AetherDrop.CustomActionDialogClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(ca_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(GetStockObject(WHITE_BRUSH).0),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let title = if initial.is_some() {
            format!("AetherDrop — {}", Loc::t("Edit custom element"))
        } else {
            format!("AetherDrop — {}", Loc::t("New custom element"))
        };
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            cls,
            PCWSTR(w_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            520,
            456,
            owner,
            None,
            hinst,
            None,
        )
        .ok()?;

        WindowsTheme::apply_window_backdrop(hwnd, WindowsTheme::query().is_dark, false);
        let font = make_font("Segoe UI", -14, 400);
        let small_font = make_font("Segoe UI", -12, 400);

        let seed = initial.cloned().unwrap_or_default();

        // 1. Name on wheel
        add_lbl(hwnd, 20, 18, 465, 20, &Loc::t("Name on wheel:"), font);
        let ed_name = add_edit(hwnd, 20, 40, 465, 26, false, font);
        set_txt(ed_name, &seed.name);

        // 2. Kind
        add_lbl(hwnd, 20, 76, 225, 20, &Loc::t("Element type:"), font);
        let cb_kind = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("COMBOBOX"),
            None,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            20,
            98,
            245,
            140,
            hwnd,
            HMENU(ID_CA_KIND as *mut core::ffi::c_void),
            None,
            None,
        )
        .unwrap_or_default();
        SendMessageW(cb_kind, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        for kind in [
            CustomActionKind::BatScript,
            CustomActionKind::ConsoleCommand,
            CustomActionKind::OpenWithApp,
        ] {
            let label = Loc::t(kind.display_label());
            let w_l: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
            SendMessageW(cb_kind, CB_ADDSTRING, WPARAM(0), LPARAM(w_l.as_ptr() as isize));
        }
        let kind_idx = match seed.kind {
            CustomActionKind::BatScript => 0,
            CustomActionKind::ConsoleCommand => 1,
            CustomActionKind::OpenWithApp => 2,
        };
        SendMessageW(cb_kind, CB_SETCURSEL, WPARAM(kind_idx), LPARAM(0));

        // 3. Wheel mode (side-by-side with Kind)
        add_lbl(hwnd, 280, 76, 205, 20, &Loc::t("Wheel mode:"), font);
        let cb_mode = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("COMBOBOX"),
            None,
            WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_VSCROLL | WINDOW_STYLE(CBS_DROPDOWNLIST as u32),
            280,
            98,
            205,
            140,
            hwnd,
            None,
            None,
            None,
        )
        .unwrap_or_default();
        SendMessageW(cb_mode, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
        for mode in [OperationMode::Actions, OperationMode::Tools, OperationMode::Convert] {
            let label = Loc::t(mode.title());
            let w_l: Vec<u16> = label.encode_utf16().chain(std::iter::once(0)).collect();
            SendMessageW(cb_mode, CB_ADDSTRING, WPARAM(0), LPARAM(w_l.as_ptr() as isize));
        }
        let mode_idx = match seed.mode {
            OperationMode::Actions => 0,
            OperationMode::Tools => 1,
            OperationMode::Convert => 2,
        };
        SendMessageW(cb_mode, CB_SETCURSEL, WPARAM(mode_idx), LPARAM(0));

        // 4. Target path / command + Browse button
        add_lbl(hwnd, 20, 134, 465, 20, &Loc::t("Script, command, or app:"), font);
        let ed_target = add_edit(hwnd, 20, 156, 365, 26, false, font);
        set_txt(ed_target, &seed.target);
        add_btn(hwnd, 393, 155, 92, 28, &Loc::t("Browse…"), ID_CA_BROWSE, font);

        // 5. Optional arguments + placeholder hint
        add_lbl(hwnd, 20, 192, 465, 20, &Loc::t("Arguments (optional):"), font);
        let ed_args = add_edit(hwnd, 20, 214, 465, 26, false, font);
        set_txt(ed_args, &seed.arguments);
        add_lbl(
            hwnd,
            20,
            243,
            465,
            18,
            &Loc::t("Placeholders: {file}  {files}  {dir}  {name}  {stem}  {ext}"),
            small_font,
        );

        // 6. Optional file extensions filter
        add_lbl(hwnd, 20, 268, 465, 20, &Loc::t("File extensions (optional):"), font);
        let ed_exts = add_edit(hwnd, 20, 290, 465, 26, false, font);
        set_txt(ed_exts, &seed.extensions);
        add_lbl(
            hwnd,
            20,
            319,
            465,
            18,
            &Loc::t("Leave empty for any file (e.g. .png, .jpg, .pdf)"),
            small_font,
        );

        // 7. Options checkboxes
        let chk_per_file = add_chk(
            hwnd,
            20,
            344,
            255,
            22,
            &Loc::t("Run separately for each file"),
            font,
        );
        SendMessageW(
            chk_per_file,
            BM_SETCHECK,
            WPARAM(if seed.run_per_file { 1 } else { 0 }),
            LPARAM(0),
        );

        let chk_console = add_chk(
            hwnd,
            280,
            344,
            210,
            22,
            &Loc::t("Show console window"),
            font,
        );
        SendMessageW(
            chk_console,
            BM_SETCHECK,
            WPARAM(if seed.show_console { 1 } else { 0 }),
            LPARAM(0),
        );

        // 8. Cancel / Save buttons
        add_btn(hwnd, 290, 378, 92, 32, &Loc::t("Cancel"), ID_CA_CANCEL, font);
        add_btn(hwnd, 393, 378, 92, 32, &Loc::t("Save"), ID_CA_OK, font);

        CA_STATE.with(|c| {
            *c.borrow_mut() = Some(CustomActionDlgState {
                original_id: seed.id,
                enabled: seed.enabled,
                ed_name,
                cb_kind,
                ed_target,
                ed_args,
                cb_mode,
                ed_exts,
                chk_per_file,
                chk_console,
                result: None,
                done: false,
            });
        });

        run_modal(owner, hwnd, || {
            CA_STATE.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true))
        });

        let _ = DeleteObject(font);
        let _ = DeleteObject(small_font);
        CA_STATE.with(|c| c.borrow_mut().take().and_then(|s| s.result))
    }
}

unsafe extern "system" fn ca_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            match id {
                ID_CA_KIND if code == CBN_SELCHANGE => {
                    CA_STATE.with(|c| {
                        if let Some(ref st) = *c.borrow() {
                            let idx = SendMessageW(st.cb_kind, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0;
                            let show_console = idx != 2;
                            SendMessageW(
                                st.chk_console,
                                BM_SETCHECK,
                                WPARAM(if show_console { 1 } else { 0 }),
                                LPARAM(0),
                            );
                        }
                    });
                    return LRESULT(0);
                }
                ID_CA_BROWSE => {
                    let kind_idx = CA_STATE.with(|c| {
                        c.borrow()
                            .as_ref()
                            .map(|st| SendMessageW(st.cb_kind, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0)
                            .unwrap_or(0)
                    });
                    let picked = match kind_idx {
                        0 => pick_file_dialog(
                            hwnd,
                            &Loc::t("Batch script (.bat / .cmd)"),
                            &[
                                ("Batch scripts (*.bat;*.cmd)", "*.bat;*.cmd"),
                                ("All files (*.*)", "*.*"),
                            ],
                        ),
                        2 => pick_file_dialog(
                            hwnd,
                            &Loc::t("Open / share with app"),
                            &[
                                ("Applications (*.exe;*.lnk;*.bat;*.cmd)", "*.exe;*.lnk;*.bat;*.cmd"),
                                ("All files (*.*)", "*.*"),
                            ],
                        ),
                        _ => pick_file_dialog(
                            hwnd,
                            &Loc::t("Script, command, or app:"),
                            &[
                                ("Scripts & Apps (*.bat;*.cmd;*.exe;*.ps1)", "*.bat;*.cmd;*.exe;*.ps1"),
                                ("All files (*.*)", "*.*"),
                            ],
                        ),
                    };
                    if let Some(path) = picked {
                        CA_STATE.with(|c| {
                            if let Some(ref st) = *c.borrow() {
                                set_txt(st.ed_target, &path.to_string_lossy());
                                if get_txt(st.ed_name).trim().is_empty() {
                                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                                        set_txt(st.ed_name, stem);
                                    }
                                }
                            }
                        });
                    }
                    return LRESULT(0);
                }
                ID_CA_OK => {
                    let mut valid = false;
                    CA_STATE.with(|c| {
                        if let Some(ref mut st) = *c.borrow_mut() {
                            let name = get_txt(st.ed_name).trim().to_string();
                            let target = get_txt(st.ed_target).trim().to_string();
                            if name.is_empty() || target.is_empty() {
                                show_info_box(
                                    hwnd,
                                    &Loc::t("Missing fields"),
                                    &Loc::t("Please enter both a name and a script, command, or app."),
                                );
                                return;
                            }
                            let kind = match SendMessageW(st.cb_kind, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 {
                                1 => CustomActionKind::ConsoleCommand,
                                2 => CustomActionKind::OpenWithApp,
                                _ => CustomActionKind::BatScript,
                            };
                            let mode = match SendMessageW(st.cb_mode, CB_GETCURSEL, WPARAM(0), LPARAM(0)).0 {
                                1 => OperationMode::Tools,
                                2 => OperationMode::Convert,
                                _ => OperationMode::Actions,
                            };
                            st.result = Some(CustomWheelAction {
                                id: st.original_id.clone(),
                                name,
                                kind,
                                target,
                                arguments: get_txt(st.ed_args).trim().to_string(),
                                mode,
                                extensions: get_txt(st.ed_exts).trim().to_string(),
                                run_per_file: SendMessageW(st.chk_per_file, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                                show_console: SendMessageW(st.chk_console, BM_GETCHECK, WPARAM(0), LPARAM(0)).0 == 1,
                                enabled: st.enabled,
                            });
                            st.done = true;
                            valid = true;
                        }
                    });
                    if valid {
                        let _ = DestroyWindow(hwnd);
                    }
                    return LRESULT(0);
                }
                ID_CA_CANCEL => {
                    CA_STATE.with(|c| {
                        if let Some(ref mut st) = *c.borrow_mut() {
                            st.done = true;
                        }
                    });
                    let _ = DestroyWindow(hwnd);
                    return LRESULT(0);
                }
                _ => {}
            }
        }
        WM_CLOSE => {
            CA_STATE.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.done = true;
                }
            });
            let _ = DestroyWindow(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

pub fn show_info_box(owner: HWND, title: &str, body: &str) {
    let w_t: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let w_b: Vec<u16> = body.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(w_b.as_ptr()),
            PCWSTR(w_t.as_ptr()),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn file_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_string()
}

// ============================================================================
// Shared Win32 helpers
// ============================================================================

unsafe fn run_modal<F: Fn() -> bool>(owner: HWND, hwnd: HWND, is_done: F) {
    let _ = owner;
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    let mut msg = MSG::default();
    while !is_done() {
        if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
            break;
        }
        let _ = TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

unsafe fn make_font(face: &str, height: i32, weight: i32) -> HFONT {
    let w_face: Vec<u16> = face.encode_utf16().chain(std::iter::once(0)).collect();
    CreateFontW(
        height,
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        PCWSTR(w_face.as_ptr()),
    )
}

unsafe fn add_lbl(parent: HWND, x: i32, y: i32, w: i32, h: i32, text: &str, font: HFONT) -> HWND {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let c = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("STATIC"),
        PCWSTR(wide.as_ptr()),
        WS_CHILD | WS_VISIBLE,
        x,
        y,
        w,
        h,
        parent,
        None,
        None,
        None,
    )
    .unwrap_or_default();
    SendMessageW(c, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    c
}

unsafe fn add_edit(parent: HWND, x: i32, y: i32, w: i32, h: i32, numeric: bool, font: HFONT) -> HWND {
    let mut style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_BORDER | WINDOW_STYLE(ES_AUTOHSCROLL as u32);
    if numeric {
        style |= WINDOW_STYLE(ES_NUMBER as u32);
    }
    let c = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        None,
        style,
        x,
        y,
        w,
        h,
        parent,
        None,
        None,
        None,
    )
    .unwrap_or_default();
    SendMessageW(c, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    c
}

unsafe fn add_chk(parent: HWND, x: i32, y: i32, w: i32, h: i32, text: &str, font: HFONT) -> HWND {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let c = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        PCWSTR(wide.as_ptr()),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
        x,
        y,
        w,
        h,
        parent,
        None,
        None,
        None,
    )
    .unwrap_or_default();
    SendMessageW(c, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    c
}

unsafe fn measure_btn_w(hwnd: HWND, font: HFONT, text: &str, min_w: i32, max_w: i32) -> i32 {
    let hdc = GetDC(hwnd);
    if hdc.is_invalid() {
        return ((text.chars().count() as i32) * 9 + 28).clamp(min_w, max_w);
    }
    let old = SelectObject(hdc, font);
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut sz = SIZE::default();
    let ok = GetTextExtentPoint32W(hdc, &wide, &mut sz).as_bool();
    SelectObject(hdc, old);
    ReleaseDC(hwnd, hdc);
    if ok {
        (sz.cx + 28).clamp(min_w, max_w)
    } else {
        ((text.chars().count() as i32) * 9 + 28).clamp(min_w, max_w)
    }
}

unsafe fn add_btn(
    parent: HWND,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    text: &str,
    id: usize,
    font: HFONT,
) -> HWND {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let c = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("BUTTON"),
        PCWSTR(wide.as_ptr()),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32),
        x,
        y,
        w,
        h,
        parent,
        HMENU(id as *mut core::ffi::c_void),
        None,
        None,
    )
    .unwrap_or_default();
    SendMessageW(c, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    c
}

unsafe fn set_txt(hwnd: HWND, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
}

unsafe fn get_txt(hwnd: HWND) -> String {
    let cap = GetWindowTextLengthW(hwnd).max(0) as usize + 1;
    let mut buf = vec![0u16; cap.max(256)];
    let len = GetWindowTextW(hwnd, &mut buf);
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}

fn fmt_time(secs: f64) -> String {
    let total = secs.max(0.0);
    let m = (total / 60.0).floor() as u64;
    let s = total - (m as f64 * 60.0);
    format!("{m:02}:{s:04.1}")
}

fn parse_time(raw: &str) -> Option<f64> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    let parts: Vec<&str> = t.split(':').collect();
    match parts.len() {
        1 => parts[0].parse::<f64>().ok().filter(|&v| v >= 0.0),
        2 => {
            let m = parts[0].parse::<f64>().ok()?;
            let s = parts[1].parse::<f64>().ok()?;
            Some(m * 60.0 + s)
        }
        3 => {
            let h = parts[0].parse::<f64>().ok()?;
            let m = parts[1].parse::<f64>().ok()?;
            let s = parts[2].parse::<f64>().ok()?;
            Some(h * 3600.0 + m * 60.0 + s)
        }
        _ => None,
    }
}
