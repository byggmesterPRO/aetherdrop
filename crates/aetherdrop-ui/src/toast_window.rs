//! High-performance, pre-warmed Direct2D Toast notification host matching `ToastWindow.xaml`.
//!
//! Performance & UX architecture:
//! - ONE persistent UI thread with pre-created `ID2D1Factory`, `IDWriteFactory`,
//!   `ID2D1DCRenderTarget`, cached `IDWriteTextFormat` objects, and a single reusable
//!   32-bit DIB section (zero per-toast cold start, zero per-frame GDI allocations).
//! - Live `Running` state: animated spinning ring + determinate/indeterminate progress bar +
//!   live percentage + Cancel button, morphing smoothly in-place to `Success`/`Warning`/`Error`
//!   with **Show** and **Undo** action pills.
//! - Natural OS cursors (`IDC_ARROW` / `IDC_HAND`) via `WNDCLASSW.hCursor` + `WM_SETCURSOR`
//!   (never displays the busy/loading cursor on hover).
//! - 0% CPU when idle (timer stops completely when no toast is visible).

use std::cell::RefCell;
use std::f32::consts::PI;
use std::mem::size_of;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Instant;

use crossbeam_channel::{unbounded, Receiver, Sender};
use once_cell::sync::OnceCell;
use aetherdrop_core::{Loc, ShellIntegration};
use aetherdrop_infrastructure::AppTheme;
use aetherdrop_windows::{MonitorInfo, WindowsTheme};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_OPEN,
    D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, ID2D1StrokeStyle, D2D1_ARC_SEGMENT,
    D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND, D2D1_DRAW_TEXT_OPTIONS_CLIP,
    D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_SWEEP_DIRECTION_CLOCKWISE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_NORMAL,
    DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_MEASURING_MODE_NATURAL,
    DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
    DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS,
    DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
    LoadCursorW, PostMessageW, RegisterClassW, SetCursor, SetTimer, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HCURSOR, IDC_ARROW, IDC_HAND, MSG, SW_HIDE,
    SW_SHOWNOACTIVATE, ULW_ALPHA, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_LBUTTONUP,
    WM_MOUSEMOVE, WM_SETCURSOR, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::d2d_ui::{hover_fill, subtle_fill, UiRect};
use crate::surfaces::ToastKind;
use crate::tokens::{ColorRgba, ThemePalette};

const WM_TOAST_WAKE: u32 = WM_APP + 0x42;
const TIMER_ANIMATE: usize = 1;
const MAX_TOASTS: usize = 4;

const TOAST_W: f32 = 416.0;
const TOAST_H: f32 = 124.0;
const TOAST_SPACING: f32 = 104.0; // vertical step between stacked cards
const CARD_M_X: f32 = 14.0;
const CARD_M_TOP: f32 = 8.0;
const CARD_M_BOT: f32 = 16.0;

pub type CancelCallback = Arc<dyn Fn() + Send + Sync>;

enum HostCmd {
    StartJob {
        id: u64,
        title: String,
        subtitle: String,
        on_cancel: CancelCallback,
        theme: AppTheme,
        use_windows_accent: bool,
    },
    UpdateProgress {
        id: u64,
        progress: f32,
        subtitle: String,
    },
    FinishJob {
        id: u64,
        kind: ToastKind,
        title: String,
        subtitle: String,
        reveal_path: Option<PathBuf>,
        undo_targets: Vec<PathBuf>,
        shell: Arc<dyn ShellIntegration>,
    },
    ShowInstant {
        id: u64,
        kind: ToastKind,
        title: String,
        subtitle: String,
        reveal_path: Option<PathBuf>,
        undo_targets: Vec<PathBuf>,
        shell: Arc<dyn ShellIntegration>,
        theme: AppTheme,
        use_windows_accent: bool,
    },
    RefreshTheme {
        theme: AppTheme,
        use_windows_accent: bool,
    },
}

struct ServiceHandle {
    tx: Sender<HostCmd>,
    host_hwnd: usize,
}

static SERVICE: OnceCell<ServiceHandle> = OnceCell::new();
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Pre-warmed, zero-allocation-per-frame notification service.
pub struct ToastService;

impl ToastService {
    /// Pre-warms the persistent Direct2D toast host thread at application startup.
    pub fn prewarm() {
        let _ = Self::ensure_started();
    }

    /// Shows a live `Running` toast immediately with a spinning progress ring & progress bar.
    /// Returns the toast `id` to feed into `update_progress` and `finish_job`.
    pub fn start_job(
        title: String,
        subtitle: String,
        on_cancel: CancelCallback,
        theme: AppTheme,
        use_windows_accent: bool,
    ) -> u64 {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        Self::send(HostCmd::StartJob {
            id,
            title,
            subtitle,
            on_cancel,
            theme,
            use_windows_accent,
        });
        id
    }

    /// Updates a `Running` toast's live progress (`0.0..=1.0`) and subtitle text.
    pub fn update_progress(id: u64, progress: f32, subtitle: String) {
        Self::send(HostCmd::UpdateProgress {
            id,
            progress: progress.clamp(0.0, 1.0),
            subtitle,
        });
    }

    /// Smoothly morphs a `Running` toast in place into a finished `Success`/`Warning`/`Error` card.
    pub fn finish_job(
        id: u64,
        kind: ToastKind,
        title: String,
        subtitle: String,
        reveal_path: Option<PathBuf>,
        undo_targets: Vec<PathBuf>,
        shell: Arc<dyn ShellIntegration>,
    ) {
        Self::send(HostCmd::FinishJob {
            id,
            kind,
            title,
            subtitle,
            reveal_path,
            undo_targets,
            shell,
        });
    }

    /// Shows a standalone finished notification immediately (e.g., "Copied file info").
    #[allow(clippy::too_many_arguments)]
    pub fn show_instant(
        kind: ToastKind,
        title: String,
        subtitle: String,
        reveal_path: Option<PathBuf>,
        undo_targets: Vec<PathBuf>,
        shell: Arc<dyn ShellIntegration>,
        theme: AppTheme,
        use_windows_accent: bool,
    ) -> u64 {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        Self::send(HostCmd::ShowInstant {
            id,
            kind,
            title,
            subtitle,
            reveal_path,
            undo_targets,
            shell,
            theme,
            use_windows_accent,
        });
        id
    }

    pub fn refresh_theme(theme: AppTheme, use_windows_accent: bool) {
        if SERVICE.get().is_some() {
            Self::send(HostCmd::RefreshTheme {
                theme,
                use_windows_accent,
            });
        }
    }

    fn send(cmd: HostCmd) {
        if let Some(svc) = Self::ensure_started() {
            let _ = svc.tx.send(cmd);
            unsafe {
                let _ = PostMessageW(
                    HWND(svc.host_hwnd as *mut core::ffi::c_void),
                    WM_TOAST_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                );
            }
        }
    }

    fn ensure_started() -> Option<&'static ServiceHandle> {
        if let Some(svc) = SERVICE.get() {
            return Some(svc);
        }
        let (tx, rx) = unbounded::<HostCmd>();
        let (ready_tx, ready_rx) = unbounded::<usize>();
        thread::Builder::new()
            .name("aetherdrop-toast-host".into())
            .spawn(move || run_toast_host(rx, ready_tx))
            .ok()?;
        let hwnd_raw = ready_rx.recv().ok()?;
        if hwnd_raw == 0 {
            return None;
        }
        let _ = SERVICE.set(ServiceHandle {
            tx,
            host_hwnd: hwnd_raw,
        });
        SERVICE.get()
    }
}

/// Convenience wrapper kept compatible with existing call sites.
#[allow(clippy::too_many_arguments)]
pub fn show_toast_popup(
    kind: ToastKind,
    title: String,
    subtitle: String,
    reveal_path: Option<PathBuf>,
    undo_targets: Vec<PathBuf>,
    shell: Arc<dyn ShellIntegration>,
    theme: AppTheme,
    use_windows_accent: bool,
) {
    let _ = ToastService::show_instant(
        kind,
        title,
        subtitle,
        reveal_path,
        undo_targets,
        shell,
        theme,
        use_windows_accent,
    );
}

// ============================================================================
// Persistent Toast Host Implementation (runs on single UI thread)
// ============================================================================

#[derive(Clone, Copy, PartialEq, Eq)]
enum ToastHit {
    None,
    Show,
    Undo,
    CloseOrCancel,
}

struct ToastEntry {
    id: u64,
    hwnd: HWND,
    kind: ToastKind,
    title: String,
    subtitle: String,
    progress: f32,
    display_progress: f32,
    spin_deg: f32,
    on_cancel: Option<CancelCallback>,
    reveal_path: Option<PathBuf>,
    undo_targets: Vec<PathBuf>,
    shell: Option<Arc<dyn ShellIntegration>>,
    palette: ThemePalette,
    hovered: ToastHit,
    pointer_inside: bool,
    age_ms: f32,
    finished_ms: f32,
    duration_ms: f32,
    cur_y: f32,
    target_y: f32,
    dirty: bool,
}

impl ToastEntry {
    fn card_rect() -> UiRect {
        UiRect::new(
            CARD_M_X,
            CARD_M_TOP,
            TOAST_W - CARD_M_X * 2.0,
            TOAST_H - CARD_M_TOP - CARD_M_BOT,
        )
    }

    fn close_rect() -> UiRect {
        let c = Self::card_rect();
        UiRect::new(c.x + c.w - 34.0, c.y + 10.0, 26.0, 26.0)
    }

    fn show_rect(&self, res: &CachedResources) -> Option<UiRect> {
        if self.kind == ToastKind::Running {
            return None;
        }
        self.reveal_path.as_ref()?;
        let c = Self::card_rect();
        let w = res.measure_pill_width(&Loc::t("Show"));
        Some(UiRect::new(c.x + 54.0, c.y + c.h - 33.0, w, 23.0))
    }

    fn undo_rect(&self, res: &CachedResources) -> Option<UiRect> {
        if self.kind == ToastKind::Running || self.undo_targets.is_empty() {
            return None;
        }
        let c = Self::card_rect();
        let x = if let Some(sr) = self.show_rect(res) {
            sr.x + sr.w + 8.0
        } else {
            c.x + 54.0
        };
        let avail = (c.x + c.w - 14.0 - x).max(52.0);
        let w = res.measure_pill_width(&Loc::t("Undo")).min(avail);
        Some(UiRect::new(x, c.y + c.h - 33.0, w, 23.0))
    }

    fn hit_test(&self, px: f32, py: f32, res: &CachedResources) -> ToastHit {
        if Self::close_rect().contains(px, py) {
            return ToastHit::CloseOrCancel;
        }
        if let Some(r) = self.show_rect(res) {
            if r.contains(px, py) {
                return ToastHit::Show;
            }
        }
        if let Some(r) = self.undo_rect(res) {
            if r.contains(px, py) {
                return ToastHit::Undo;
            }
        }
        ToastHit::None
    }
}

struct CachedResources {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    stroke_round: Option<ID2D1StrokeStyle>,
    fmt_title: IDWriteTextFormat,
    fmt_body: IDWriteTextFormat,
    fmt_pill: IDWriteTextFormat,
    fmt_pct: IDWriteTextFormat,
    fmt_glyph_badge: IDWriteTextFormat,
    fmt_glyph_close: IDWriteTextFormat,
    hdc_mem: HDC,
    hbmp: HBITMAP,
    old_obj: HGDIOBJ,
    buf_w: i32,
    buf_h: i32,
    scale: f32,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
}

impl CachedResources {
    fn measure_pill_width(&self, label: &str) -> f32 {
        unsafe {
            let wide: Vec<u16> = label.encode_utf16().collect();
            let scale = self.scale.max(1.0);
            if let Ok(layout) = self.dwrite.CreateTextLayout(
                &wide,
                &self.fmt_pill,
                320.0 * scale,
                32.0 * scale,
            ) {
                let mut metrics = DWRITE_TEXT_METRICS::default();
                if layout.GetMetrics(&mut metrics).is_ok() {
                    let logical_w = metrics.widthIncludingTrailingWhitespace.max(metrics.width) / scale;
                    return (logical_w + 22.0).clamp(56.0, 140.0);
                }
            }
            (label.chars().count() as f32 * 8.0 + 22.0).clamp(56.0, 140.0)
        }
    }
}

impl Drop for CachedResources {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc_mem, self.old_obj);
            let _ = DeleteObject(self.hbmp);
            let _ = DeleteDC(self.hdc_mem);
        }
    }
}

struct ToastHost {
    host_hwnd: HWND,
    rx: Receiver<HostCmd>,
    res: CachedResources,
    entries: Vec<ToastEntry>,
    timer_running: bool,
    last_tick: Instant,
    idle_redraw_accum_ms: f32,
}

thread_local! {
    static HOST: RefCell<Option<ToastHost>> = const { RefCell::new(None) };
}

fn run_toast_host(rx: Receiver<HostCmd>, ready_tx: Sender<usize>) {
    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else {
            let _ = ready_tx.send(0);
            return;
        };
        let cursor_arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let cursor_hand = LoadCursorW(None, IDC_HAND).unwrap_or_default();

        let host_cls = w!("AetherDrop.ToastHostClass");
        let wc_host = WNDCLASSW {
            lpfnWndProc: Some(host_wnd_proc),
            hInstance: hinst.into(),
            lpszClassName: host_cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_host);

        let card_cls = w!("AetherDrop.ToastCardClass");
        let wc_card = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(card_wnd_proc),
            hInstance: hinst.into(),
            hCursor: cursor_arrow,
            lpszClassName: card_cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc_card);

        let Ok(host_hwnd) = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            host_cls,
            w!("AetherDrop Toast Host"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        ) else {
            let _ = ready_tx.send(0);
            return;
        };

        let Ok(res) = create_cached_resources(cursor_arrow, cursor_hand) else {
            let _ = DestroyWindow(host_hwnd);
            let _ = ready_tx.send(0);
            return;
        };

        HOST.with(|c| {
            *c.borrow_mut() = Some(ToastHost {
                host_hwnd,
                rx,
                res,
                entries: Vec::with_capacity(MAX_TOASTS),
                timer_running: false,
                last_tick: Instant::now(),
                idle_redraw_accum_ms: 0.0,
            });
        });

        let _ = ready_tx.send(host_hwnd.0 as usize);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        HOST.with(|c| {
            let _ = c.borrow_mut().take();
        });
    }
}

unsafe fn create_cached_resources(
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
) -> Result<CachedResources, String> {
    let mon = MonitorInfo::primary();
    let scale = mon.scale;
    let buf_w = (TOAST_W * scale).round() as i32;
    let buf_h = (TOAST_H * scale).round() as i32;

    let d2d: ID2D1Factory =
        D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).map_err(|e| e.to_string())?;
    let dwrite: IDWriteFactory =
        DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).map_err(|e| e.to_string())?;
    let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
        r#type: D2D1_RENDER_TARGET_TYPE_DEFAULT,
        pixelFormat: D2D1_PIXEL_FORMAT {
            format: DXGI_FORMAT_B8G8R8A8_UNORM,
            alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
        },
        dpiX: 96.0,
        dpiY: 96.0,
        ..Default::default()
    };
    let rt = d2d
        .CreateDCRenderTarget(&rt_props)
        .map_err(|e| e.to_string())?;
    let stroke_round = d2d
        .CreateStrokeStyle(
            &D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                ..Default::default()
            },
            None,
        )
        .ok();

    let fmt_title = make_fmt(
        &dwrite,
        w!("Segoe UI"),
        13.5 * scale,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        false,
    )?;
    let fmt_body = make_fmt(
        &dwrite,
        w!("Segoe UI"),
        12.0 * scale,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_TEXT_ALIGNMENT_LEADING,
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
        true,
    )?;
    let fmt_pill = make_fmt(
        &dwrite,
        w!("Segoe UI"),
        12.0 * scale,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        false,
    )?;
    let fmt_pct = make_fmt(
        &dwrite,
        w!("Segoe UI"),
        11.5 * scale,
        DWRITE_FONT_WEIGHT_SEMI_BOLD,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        false,
    )?;
    let fmt_glyph_badge = make_fmt(
        &dwrite,
        w!("Segoe MDL2 Assets"),
        13.0 * scale,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        false,
    )?;
    let fmt_glyph_close = make_fmt(
        &dwrite,
        w!("Segoe MDL2 Assets"),
        10.0 * scale,
        DWRITE_FONT_WEIGHT_NORMAL,
        DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
        false,
    )?;

    let hdc_mem = CreateCompatibleDC(None);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: buf_w,
            biHeight: -buf_h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbmp = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        .map_err(|e| e.to_string())?;
    let old_obj = SelectObject(hdc_mem, hbmp);

    Ok(CachedResources {
        d2d,
        dwrite,
        rt,
        stroke_round,
        fmt_title,
        fmt_body,
        fmt_pill,
        fmt_pct,
        fmt_glyph_badge,
        fmt_glyph_close,
        hdc_mem,
        hbmp,
        old_obj,
        buf_w,
        buf_h,
        scale,
        cursor_arrow,
        cursor_hand,
    })
}

unsafe fn make_fmt(
    dwrite: &IDWriteFactory,
    family: windows::core::PCWSTR,
    size: f32,
    weight: windows::Win32::Graphics::DirectWrite::DWRITE_FONT_WEIGHT,
    align: windows::Win32::Graphics::DirectWrite::DWRITE_TEXT_ALIGNMENT,
    valign: windows::Win32::Graphics::DirectWrite::DWRITE_PARAGRAPH_ALIGNMENT,
    wrap: bool,
) -> Result<IDWriteTextFormat, String> {
    let fmt = dwrite
        .CreateTextFormat(
            family,
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size.max(8.0),
            w!("en-US"),
        )
        .map_err(|e| e.to_string())?;
    let _ = fmt.SetTextAlignment(align);
    let _ = fmt.SetParagraphAlignment(valign);
    let _ = fmt.SetWordWrapping(if wrap {
        DWRITE_WORD_WRAPPING_WRAP
    } else {
        DWRITE_WORD_WRAPPING_NO_WRAP
    });
    Ok(fmt)
}

impl ToastHost {
    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.rx.try_recv() {
            match cmd {
                HostCmd::StartJob {
                    id,
                    title,
                    subtitle,
                    on_cancel,
                    theme,
                    use_windows_accent,
                } => {
                    let pal = ThemePalette::resolve(theme, WindowsTheme::query(), use_windows_accent);
                    self.spawn_entry(
                        id,
                        ToastKind::Running,
                        title,
                        subtitle,
                        Some(on_cancel),
                        None,
                        Vec::new(),
                        None,
                        pal,
                    );
                }
                HostCmd::UpdateProgress {
                    id,
                    progress,
                    subtitle,
                } => {
                    if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                        if e.kind == ToastKind::Running {
                            e.progress = progress;
                            e.subtitle = subtitle;
                            e.dirty = true;
                        }
                    }
                }
                HostCmd::FinishJob {
                    id,
                    kind,
                    title,
                    subtitle,
                    reveal_path,
                    undo_targets,
                    shell,
                } => {
                    if let Some(e) = self.entries.iter_mut().find(|e| e.id == id) {
                        e.kind = kind;
                        e.title = title;
                        e.subtitle = subtitle;
                        e.progress = 1.0;
                        e.display_progress = 1.0;
                        e.on_cancel = None;
                        e.reveal_path = reveal_path;
                        e.undo_targets = undo_targets;
                        e.shell = Some(shell);
                        e.finished_ms = 0.0;
                        e.duration_ms = if kind == ToastKind::Error {
                            8500.0
                        } else if !e.undo_targets.is_empty() {
                            7500.0
                        } else {
                            4500.0
                        };
                        e.dirty = true;
                    } else {
                        let pal = ThemePalette::resolve(AppTheme::System, WindowsTheme::query(), false);
                        self.spawn_entry(
                            id,
                            kind,
                            title,
                            subtitle,
                            None,
                            reveal_path,
                            undo_targets,
                            Some(shell),
                            pal,
                        );
                    }
                }
                HostCmd::ShowInstant {
                    id,
                    kind,
                    title,
                    subtitle,
                    reveal_path,
                    undo_targets,
                    shell,
                    theme,
                    use_windows_accent,
                } => {
                    let pal = ThemePalette::resolve(theme, WindowsTheme::query(), use_windows_accent);
                    self.spawn_entry(
                        id,
                        kind,
                        title,
                        subtitle,
                        None,
                        reveal_path,
                        undo_targets,
                        Some(shell),
                        pal,
                    );
                }
                HostCmd::RefreshTheme {
                    theme,
                    use_windows_accent,
                } => {
                    let pal = ThemePalette::resolve(theme, WindowsTheme::query(), use_windows_accent);
                    for e in &mut self.entries {
                        e.palette = pal;
                        e.dirty = true;
                    }
                }
            }
        }
        self.reflow_targets();
        self.render_dirty();
        self.sync_timer();
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_entry(
        &mut self,
        id: u64,
        kind: ToastKind,
        title: String,
        subtitle: String,
        on_cancel: Option<CancelCallback>,
        reveal_path: Option<PathBuf>,
        undo_targets: Vec<PathBuf>,
        shell: Option<Arc<dyn ShellIntegration>>,
        palette: ThemePalette,
    ) {
        // Evict oldest finished toast if we hit MAX_TOASTS
        if self.entries.len() >= MAX_TOASTS {
            if let Some(pos) = self
                .entries
                .iter()
                .position(|e| e.kind != ToastKind::Running)
                .or(Some(0))
            {
                let old = self.entries.remove(pos);
                unsafe {
                    let _ = DestroyWindow(old.hwnd);
                }
            }
        }

        let mon = MonitorInfo::primary();
        let x = mon.work_area.right - self.res.buf_w;
        let base_y = (mon.work_area.bottom - self.res.buf_h) as f32;

        let hwnd = unsafe {
            let Ok(hinst) = GetModuleHandleW(None) else {
                return;
            };
            let Ok(h) = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                w!("AetherDrop.ToastCardClass"),
                w!("AetherDrop"),
                WS_POPUP,
                x,
                base_y.round() as i32,
                self.res.buf_w,
                self.res.buf_h,
                None,
                None,
                hinst,
                None,
            ) else {
                return;
            };
            h
        };

        let duration_ms = if kind == ToastKind::Error {
            8500.0
        } else if !undo_targets.is_empty() {
            7500.0
        } else {
            4500.0
        };

        self.entries.push(ToastEntry {
            id,
            hwnd,
            kind,
            title,
            subtitle,
            progress: if kind == ToastKind::Running { 0.0 } else { 1.0 },
            display_progress: if kind == ToastKind::Running { 0.0 } else { 1.0 },
            spin_deg: 0.0,
            on_cancel,
            reveal_path,
            undo_targets,
            shell,
            palette,
            hovered: ToastHit::None,
            pointer_inside: false,
            age_ms: 0.0,
            finished_ms: 0.0,
            duration_ms,
            cur_y: base_y + 12.0 * self.res.scale,
            target_y: base_y,
            dirty: true,
        });

        self.reflow_targets();
        if let Some(last) = self.entries.last() {
            render_entry(&self.res, last);
            unsafe {
                let _ = ShowWindow(last.hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }

    fn reflow_targets(&mut self) {
        let mon = MonitorInfo::primary();
        let base_y = (mon.work_area.bottom - self.res.buf_h) as f32;
        let step = TOAST_SPACING * self.res.scale;
        let len = self.entries.len();
        for (i, e) in self.entries.iter_mut().enumerate() {
            let slot_from_bottom = (len - 1 - i) as f32;
            e.target_y = base_y - slot_from_bottom * step;
        }
    }

    fn tick(&mut self) {
        let now = Instant::now();
        let dt = (now.duration_since(self.last_tick).as_secs_f32() * 1000.0).min(80.0);
        self.last_tick = now;
        self.idle_redraw_accum_ms += dt;
        let tick_bar = self.idle_redraw_accum_ms >= 48.0;
        if tick_bar {
            self.idle_redraw_accum_ms = 0.0;
        }

        let mut remove_ids = Vec::new();
        for e in &mut self.entries {
            e.age_ms += dt;

            // Smooth vertical glide when stacking/reflowing
            let dy = e.target_y - e.cur_y;
            if dy.abs() > 0.4 {
                e.cur_y += dy * 0.28;
                e.dirty = true;
            } else if e.cur_y != e.target_y {
                e.cur_y = e.target_y;
                e.dirty = true;
            }

            if e.age_ms < 140.0 {
                e.dirty = true;
            }

            if e.kind == ToastKind::Running {
                e.spin_deg = (e.spin_deg + dt * 0.32) % 360.0;
                let dp = e.progress - e.display_progress;
                if dp.abs() > 0.003 {
                    e.display_progress += dp * 0.22;
                } else {
                    e.display_progress = e.progress;
                }
                e.dirty = true;
            } else {
                if !e.pointer_inside {
                    e.finished_ms += dt;
                    if tick_bar || e.finished_ms > e.duration_ms - 220.0 {
                        e.dirty = true;
                    }
                }
                if e.finished_ms >= e.duration_ms {
                    remove_ids.push(e.id);
                }
            }
        }

        if !remove_ids.is_empty() {
            for id in remove_ids {
                self.remove_by_id(id);
            }
            self.reflow_targets();
        }

        self.render_dirty();
        self.sync_timer();
    }

    fn remove_by_id(&mut self, id: u64) {
        if let Some(pos) = self.entries.iter().position(|e| e.id == id) {
            let old = self.entries.remove(pos);
            unsafe {
                let _ = ShowWindow(old.hwnd, SW_HIDE);
                let _ = DestroyWindow(old.hwnd);
            }
        }
    }

    fn render_dirty(&mut self) {
        for e in &mut self.entries {
            if e.dirty {
                render_entry(&self.res, e);
                e.dirty = false;
            }
        }
    }

    fn sync_timer(&mut self) {
        let need_timer = !self.entries.is_empty();
        if need_timer && !self.timer_running {
            self.last_tick = Instant::now();
            unsafe {
                SetTimer(self.host_hwnd, TIMER_ANIMATE, 16, None);
            }
            self.timer_running = true;
        } else if !need_timer && self.timer_running {
            unsafe {
                let _ = KillTimer(self.host_hwnd, TIMER_ANIMATE);
            }
            self.timer_running = false;
        }
    }
}

fn render_entry(res: &CachedResources, e: &ToastEntry) {
    let s = res.scale;
    let pal = &e.palette;
    let card = ToastEntry::card_rect();
    let mon = MonitorInfo::primary();
    let x = mon.work_area.right - res.buf_w;
    let y = e.cur_y.round() as i32;

    let alpha = if e.age_ms < 120.0 {
        (e.age_ms / 120.0).clamp(0.08, 1.0)
    } else if e.kind != ToastKind::Running && e.finished_ms > e.duration_ms - 200.0 {
        ((e.duration_ms - e.finished_ms) / 200.0).clamp(0.0, 1.0)
    } else {
        1.0
    };

    unsafe {
        let rc = RECT {
            left: 0,
            top: 0,
            right: res.buf_w,
            bottom: res.buf_h,
        };
        if res.rt.BindDC(res.hdc_mem, &rc).is_err() {
            return;
        }
        let rt = &res.rt;
        rt.BeginDraw();
        rt.Clear(Some(&D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        // 1. Soft drop shadow
        for (expand, dy, a) in [(5.0, 7.0, 0.06), (2.0, 4.0, 0.11)] {
            let sh = UiRect::new(
                card.x - expand * 0.5,
                card.y + dy - expand * 0.25,
                card.w + expand,
                card.h + expand * 0.5,
            );
            if let Ok(b) = rt.CreateSolidColorBrush(
                &D2D1_COLOR_F {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: if pal.is_dark { a * 2.1 } else { a },
                },
                None,
            ) {
                rt.FillRoundedRectangle(&sh.rounded(11.0, s), &b);
            }
        }

        // 2. Main Surface Card + 1px Stroke
        if let Ok(bg) = rt.CreateSolidColorBrush(&pal.surface.d2d(), None) {
            rt.FillRoundedRectangle(&card.rounded(10.0, s), &bg);
        }
        if let Ok(st) = rt.CreateSolidColorBrush(&pal.stroke.d2d(), None) {
            rt.DrawRoundedRectangle(&card.rounded(10.0, s), &st, 1.0 * s, None);
        }

        // 3. Left Status Indicator: live spinning ring while Running, semantic badge when finished
        let cx = card.x + 27.0;
        let cy = card.y + 29.0;
        let accent_bar_color = if e.kind == ToastKind::Running {
            // Track circle
            if let Ok(tr) = rt.CreateSolidColorBrush(&pal.stroke.d2d(), None) {
                rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx * s, y: cy * s },
                        radiusX: 12.0 * s,
                        radiusY: 12.0 * s,
                    },
                    &tr,
                    2.8 * s,
                    None,
                );
            }
            // Animated arc (110° sweep rotating smoothly, or determinate arc if > 5%)
            let start_rad = (e.spin_deg - 90.0) * PI / 180.0;
            let sweep_rad = if e.display_progress > 0.04 {
                (e.display_progress.clamp(0.05, 0.99)) * 2.0 * PI
            } else {
                115.0 * PI / 180.0
            };
            let arc_start = if e.display_progress > 0.04 {
                -PI / 2.0
            } else {
                start_rad
            };
            let arc_end = arc_start + sweep_rad;
            if let (Ok(geo), Ok(acc)) = (
                res.d2d.CreatePathGeometry(),
                rt.CreateSolidColorBrush(&pal.accent.d2d(), None),
            ) {
                if let Ok(sink) = geo.Open() {
                    let r = 12.0 * s;
                    let p0 = D2D_POINT_2F {
                        x: cx * s + r * arc_start.cos(),
                        y: cy * s + r * arc_start.sin(),
                    };
                    let p1 = D2D_POINT_2F {
                        x: cx * s + r * arc_end.cos(),
                        y: cy * s + r * arc_end.sin(),
                    };
                    sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: p1,
                        size: D2D_SIZE_F { width: r, height: r },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: if sweep_rad > PI {
                            D2D1_ARC_SIZE_LARGE
                        } else {
                            D2D1_ARC_SIZE_SMALL
                        },
                    });
                    sink.EndFigure(D2D1_FIGURE_END_OPEN);
                    if sink.Close().is_ok() {
                        rt.DrawGeometry(&geo, &acc, 2.8 * s, res.stroke_round.as_ref());
                    }
                }
            }
            pal.accent
        } else {
            let (bg_c, glyph) = match e.kind {
                ToastKind::Success => (pal.success, "\u{E73E}"),
                ToastKind::Error => (pal.danger, "\u{E783}"),
                ToastKind::Warning => (pal.warning, "\u{E7BA}"),
                _ => (pal.accent, "\u{E946}"),
            };
            if let Ok(b) = rt.CreateSolidColorBrush(&bg_c.d2d(), None) {
                rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx * s, y: cy * s },
                        radiusX: 13.5 * s,
                        radiusY: 13.5 * s,
                    },
                    &b,
                );
            }
            let glyph_c = if e.kind == ToastKind::Info {
                pal.on_accent
            } else {
                ColorRgba::from_hex(0xFFFFFFFF)
            };
            draw_cached_text(
                rt,
                &res.fmt_glyph_badge,
                UiRect::new(cx - 14.0, cy - 14.0, 28.0, 28.0),
                glyph,
                glyph_c,
                s,
            );
            bg_c
        };

        // 4. Title & Subtitle (+ live % pill on right while Running)
        let text_x = card.x + 52.0;
        let right_pad = if e.kind == ToastKind::Running { 82.0 } else { 44.0 };
        let text_w = (card.w - 52.0 - right_pad).max(100.0);
        draw_cached_text(
            rt,
            &res.fmt_title,
            UiRect::new(text_x, card.y + 11.0, text_w, 21.0),
            &e.title,
            pal.text_primary,
            s,
        );
        draw_cached_text(
            rt,
            &res.fmt_body,
            UiRect::new(text_x, card.y + 33.0, text_w + 30.0, 32.0),
            &e.subtitle,
            pal.text_secondary,
            s,
        );

        if e.kind == ToastKind::Running && e.display_progress > 0.01 {
            let pct_text = format!("{}%", (e.display_progress * 100.0).round() as u32);
            draw_cached_text(
                rt,
                &res.fmt_pct,
                UiRect::new(card.x + card.w - 78.0, card.y + 12.0, 42.0, 20.0),
                &pct_text,
                pal.text_secondary,
                s,
            );
        }

        // 5. Action pills (Show / Undo)
        if let Some(sr) = e.show_rect(res) {
            let bg = if e.hovered == ToastHit::Show {
                hover_fill(pal)
            } else {
                subtle_fill(pal)
            };
            if let Ok(b) = rt.CreateSolidColorBrush(&bg.d2d(), None) {
                rt.FillRoundedRectangle(&sr.rounded(5.0, s), &b);
            }
            let t_show = Loc::t("Show");
            draw_cached_text(rt, &res.fmt_pill, sr, &t_show, pal.text_primary, s);
        }
        if let Some(ur) = e.undo_rect(res) {
            let bg = if e.hovered == ToastHit::Undo {
                hover_fill(pal)
            } else {
                subtle_fill(pal)
            };
            if let Ok(b) = rt.CreateSolidColorBrush(&bg.d2d(), None) {
                rt.FillRoundedRectangle(&ur.rounded(5.0, s), &b);
            }
            let t_undo = Loc::t("Undo");
            draw_cached_text(rt, &res.fmt_pill, ur, &t_undo, pal.text_primary, s);
        }

        // 6. Close / Cancel button (top right)
        let cr = ToastEntry::close_rect();
        if e.hovered == ToastHit::CloseOrCancel {
            if let Ok(b) = rt.CreateSolidColorBrush(&hover_fill(pal).d2d(), None) {
                rt.FillRoundedRectangle(&cr.rounded(6.0, s), &b);
            }
        }
        draw_cached_text(rt, &res.fmt_glyph_close, cr, "\u{E711}", pal.text_secondary, s);

        // 7. Bottom 3.5px progress bar (live job progress while Running, countdown when finished)
        let bar_y = card.y + card.h - 4.5;
        let bar_w = card.w - 16.0;
        let track = UiRect::new(card.x + 8.0, bar_y, bar_w, 3.5);
        if let Ok(tb) = rt.CreateSolidColorBrush(&subtle_fill(pal).d2d(), None) {
            rt.FillRoundedRectangle(&track.rounded(1.75, s), &tb);
        }
        if let Ok(fb) = rt.CreateSolidColorBrush(&accent_bar_color.d2d(), None) {
            if e.kind == ToastKind::Running {
                if e.display_progress > 0.02 {
                    let fill = UiRect::new(
                        card.x + 8.0,
                        bar_y,
                        (bar_w * e.display_progress.clamp(0.03, 1.0)).max(6.0),
                        3.5,
                    );
                    rt.FillRoundedRectangle(&fill.rounded(1.75, s), &fb);
                } else {
                    // Smooth indeterminate sliding bar when total duration is unknown
                    let seg_w = bar_w * 0.28;
                    let phase = (e.spin_deg / 360.0) * (bar_w + seg_w) - seg_w;
                    let x0 = (card.x + 8.0 + phase).max(card.x + 8.0);
                    let x1 = (card.x + 8.0 + phase + seg_w).min(card.x + 8.0 + bar_w);
                    if x1 > x0 {
                        let fill = UiRect::new(x0, bar_y, x1 - x0, 3.5);
                        rt.FillRoundedRectangle(&fill.rounded(1.75, s), &fb);
                    }
                }
            } else {
                let frac = (1.0 - e.finished_ms / e.duration_ms).clamp(0.0, 1.0);
                if frac > 0.01 {
                    let fill = UiRect::new(card.x + 8.0, bar_y, bar_w * frac, 3.5);
                    rt.FillRoundedRectangle(&fill.rounded(1.75, s), &fb);
                }
            }
        }

        let _ = rt.EndDraw(None, None);

        let pt_dst = POINT { x, y };
        let sz = SIZE {
            cx: res.buf_w,
            cy: res.buf_h,
        };
        let pt_src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: (alpha * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let _ = UpdateLayeredWindow(
            e.hwnd,
            None,
            Some(&pt_dst),
            Some(&sz),
            res.hdc_mem,
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        );
    }
}

unsafe fn draw_cached_text(
    rt: &ID2D1DCRenderTarget,
    fmt: &IDWriteTextFormat,
    rect: UiRect,
    text: &str,
    color: ColorRgba,
    scale: f32,
) {
    if text.is_empty() {
        return;
    }
    if let Ok(b) = rt.CreateSolidColorBrush(&color.d2d(), None) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let d2d_rect: D2D_RECT_F = rect.d2d(scale);
        rt.DrawText(
            &wide,
            fmt,
            &d2d_rect,
            &b,
            D2D1_DRAW_TEXT_OPTIONS_CLIP,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }
}

unsafe extern "system" fn host_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TOAST_WAKE => {
            HOST.with(|c| {
                if let Some(ref mut h) = *c.borrow_mut() {
                    h.drain_commands();
                }
            });
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ANIMATE {
                HOST.with(|c| {
                    if let Some(ref mut h) = *c.borrow_mut() {
                        h.tick();
                    }
                });
                return LRESULT(0);
            }
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

unsafe extern "system" fn card_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            HOST.with(|c| {
                if let Some(ref h) = *c.borrow() {
                    let is_hand = h
                        .entries
                        .iter()
                        .find(|e| e.hwnd == hwnd)
                        .map(|e| e.hovered != ToastHit::None)
                        .unwrap_or(false);
                    SetCursor(if is_hand {
                        h.res.cursor_hand
                    } else {
                        h.res.cursor_arrow
                    });
                }
            });
            return LRESULT(1);
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            HOST.with(|c| {
                if let Some(ref mut h) = *c.borrow_mut() {
                    let scale = h.res.scale;
                    let res_ref = &h.res;
                    if let Some(e) = h.entries.iter_mut().find(|e| e.hwnd == hwnd) {
                        let px = lx / scale;
                        let py = ly / scale;
                        if !e.pointer_inside {
                            let mut tme =
                                windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                                    cbSize: size_of::<
                                        windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT,
                                    >() as u32,
                                    dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                                    hwndTrack: hwnd,
                                    dwHoverTime: 0,
                                };
                            let _ =
                                windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
                        }
                        e.pointer_inside = ToastEntry::card_rect().contains(px, py);
                        let hit = e.hit_test(px, py, res_ref);
                        if e.hovered != hit {
                            e.hovered = hit;
                            e.dirty = true;
                        }
                    }
                    h.render_dirty();
                }
            });
            return LRESULT(0);
        }
        WM_MOUSELEAVE => {
            HOST.with(|c| {
                if let Some(ref mut h) = *c.borrow_mut() {
                    if let Some(e) = h.entries.iter_mut().find(|e| e.hwnd == hwnd) {
                        e.pointer_inside = false;
                        if e.hovered != ToastHit::None {
                            e.hovered = ToastHit::None;
                            e.dirty = true;
                        }
                    }
                    h.render_dirty();
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut deferred_reveal: Option<(Arc<dyn ShellIntegration>, PathBuf)> = None;
            let mut deferred_undo: Option<(Arc<dyn ShellIntegration>, Vec<PathBuf>)> = None;
            HOST.with(|c| {
                if let Some(ref mut h) = *c.borrow_mut() {
                    let scale = h.res.scale;
                    let mut remove_id: Option<u64> = None;
                    if let Some(e) = h.entries.iter().find(|e| e.hwnd == hwnd) {
                        match e.hit_test(lx / scale, ly / scale, &h.res) {
                            ToastHit::Show => {
                                if let (Some(ref sh), Some(ref p)) = (&e.shell, &e.reveal_path) {
                                    deferred_reveal = Some((Arc::clone(sh), p.clone()));
                                }
                                remove_id = Some(e.id);
                            }
                            ToastHit::Undo => {
                                if let Some(ref sh) = &e.shell {
                                    if !e.undo_targets.is_empty() {
                                        deferred_undo =
                                            Some((Arc::clone(sh), e.undo_targets.clone()));
                                    }
                                }
                                remove_id = Some(e.id);
                            }
                            ToastHit::CloseOrCancel => {
                                if let Some(ref cancel) = e.on_cancel {
                                    cancel();
                                }
                                remove_id = Some(e.id);
                            }
                            ToastHit::None => {}
                        }
                    }
                    if let Some(id) = remove_id {
                        h.remove_by_id(id);
                        h.reflow_targets();
                        h.render_dirty();
                        h.sync_timer();
                    }
                }
            });
            if let Some((sh, p)) = deferred_reveal {
                std::thread::Builder::new()
                    .name("aetherdrop-reveal".into())
                    .spawn(move || {
                        let _ = sh.reveal(std::slice::from_ref(&p));
                    })
                    .ok();
            }
            if let Some((sh, targets)) = deferred_undo {
                std::thread::Builder::new()
                    .name("aetherdrop-undo".into())
                    .spawn(move || {
                        let _ = sh.recycle(&targets);
                    })
                    .ok();
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
