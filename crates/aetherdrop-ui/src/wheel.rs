use std::f32::consts::PI;
use std::mem::size_of;

use crossbeam_channel::Sender;
use aetherdrop_core::{OperationDescriptor, OperationMode};
use aetherdrop_infrastructure::WheelSize;
use aetherdrop_windows::MonitorInfo;
use parking_lot::RwLock;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
    D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT, D2D_POINT_2F, D2D_RECT_F,
    D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE,
    D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND, D2D1_ELLIPSE, D2D1_FACTORY_TYPE_SINGLE_THREADED,
    D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES, D2D1_RENDER_TARGET_TYPE_DEFAULT,
    D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES, D2D1_SWEEP_DIRECTION_CLOCKWISE,
    D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT_BOLD,
    DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_CENTER,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
    AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, LoadCursorW, RegisterClassW,
    SetWindowPos, ShowWindow, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST,
    IDC_ARROW, SWP_NOACTIVATE, SWP_SHOWWINDOW, SW_HIDE, ULW_ALPHA, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_RBUTTONUP, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_POPUP,
};

/// Pointer events emitted by `RadialWheel` in click mode (`Ctrl+Alt+Space` / `KeepOpenOnCentre`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WheelInputEvent {
    MouseMove { x: i32, y: i32 },
    LeftClick { x: i32, y: i32 },
    RightClick,
}

static WHEEL_INPUT_TX: RwLock<Option<Sender<WheelInputEvent>>> = RwLock::new(None);

use crate::geometry::{HitResult, WheelGeometry, WheelPlacement};
use crate::tokens::ThemePalette;

/// Current visual state rendered by the Direct2D `RadialWheel`.
#[derive(Debug, Clone)]
pub struct WheelState {
    pub mode: OperationMode,
    pub mode_title: String,
    pub hub_value: String,
    pub hub_detail: String,
    pub items: Vec<OperationDescriptor>,
    pub hovered: HitResult,
    pub in_subgroup: bool,
    pub hub_busy: bool,
    pub hub_busy_phase: f32,
    pub hub_locked: bool,
    pub opacity: f32,
    pub palette: ThemePalette,
    pub placement: WheelPlacement,
}

impl WheelState {
    pub fn empty(palette: ThemePalette) -> Self {
        Self {
            mode: OperationMode::Convert,
            mode_title: "CONVERT".to_string(),
            hub_value: "AetherDrop".to_string(),
            hub_detail: String::new(),
            items: Vec::new(),
            hovered: HitResult::Hub,
            in_subgroup: false,
            hub_busy: false,
            hub_busy_phase: 0.0,
            hub_locked: false,
            opacity: 1.0,
            palette,
            placement: WheelPlacement {
                left: 0,
                top: 0,
                size_px: 356,
                total_scale: 1.0,
                density: 1.0,
            },
        }
    }
}

/// Native Win32 layered window rendered with Direct2D + DirectWrite (`UpdateLayeredWindow`)
/// for true per-pixel alpha transparency and zero-latency radial wheel presentation.
pub struct RadialWheel {
    hwnd: HWND,
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    rt: ID2D1DCRenderTarget,
    state: WheelState,
    visible: bool,
}

impl RadialWheel {
    pub fn create(palette: ThemePalette, input_tx: Sender<WheelInputEvent>) -> Result<Self, String> {
        *WHEEL_INPUT_TX.write() = Some(input_tx);
        unsafe {
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let class_name = w!("AetherDrop.RadialWheelClass");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wheel_wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class_name,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class_name,
                w!("AetherDrop Wheel"),
                WS_POPUP,
                -32000,
                -32000,
                356,
                356,
                None,
                None,
                hinst,
                None,
            )
            .map_err(|e| format!("Failed to create RadialWheel window: {e}"))?;

            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                .map_err(|e| format!("D2D1CreateFactory failed: {e}"))?;

            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                .map_err(|e| format!("DWriteCreateFactory failed: {e}"))?;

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
                .map_err(|e| format!("CreateDCRenderTarget failed: {e}"))?;

            Ok(Self {
                hwnd,
                d2d,
                dwrite,
                rt,
                state: WheelState::empty(palette),
                visible: false,
            })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    pub fn state(&self) -> &WheelState {
        &self.state
    }

    /// Opens the wheel centered on `(cursor_x, cursor_y)` with the supplied state.
    pub fn show_at(
        &mut self,
        cursor_x: i32,
        cursor_y: i32,
        size: WheelSize,
        busiest_count: usize,
        mut state: WheelState,
    ) {
        let monitor = MonitorInfo::at_point(cursor_x, cursor_y);
        state.placement = WheelGeometry::place(cursor_x, cursor_y, monitor, size, busiest_count);
        self.state = state;
        self.visible = true;
        self.redraw();
        unsafe {
            let p = self.state.placement;
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                p.left,
                p.top,
                p.size_px,
                p.size_px,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    pub fn update_state(&mut self, state: WheelState) {
        self.state = state;
        if self.visible {
            self.redraw();
        }
    }

    pub fn set_hovered(&mut self, hit: HitResult) {
        if self.state.hovered != hit {
            self.state.hovered = hit;
            if self.visible {
                self.redraw();
            }
        }
    }

    /// Updates the outer orbital progress ring around the central hub (e.g. while probing video qualities).
    pub fn set_hub_busy(&mut self, busy: bool, phase: f32) {
        if self.state.hub_busy != busy
            || (busy && (self.state.hub_busy_phase - phase).abs() >= 0.001)
        {
            self.state.hub_busy = busy;
            self.state.hub_busy_phase = phase;
            if self.visible {
                self.redraw();
            }
        }
    }

    /// Updates the padlock locked state (toggled by Caps Lock while analyzing video qualities).
    pub fn set_hub_locked(&mut self, locked: bool) {
        if self.state.hub_locked != locked {
            self.state.hub_locked = locked;
            if self.visible {
                self.redraw();
            }
        }
    }

    /// Converts a screen-space coordinate `(screen_x, screen_y)` to a `HitResult`.
    pub fn hit_test_screen(&self, screen_x: i32, screen_y: i32) -> HitResult {
        let p = self.state.placement;
        let cx = p.left as f32 + (p.size_px as f32) / 2.0;
        let cy = p.top as f32 + (p.size_px as f32) / 2.0;
        let dx = (screen_x as f32 - cx) / p.total_scale;
        let dy = (screen_y as f32 - cy) / p.total_scale;
        WheelGeometry::hit_test(dx, dy, self.state.items.len())
    }

    pub fn hide(&mut self) {
        self.visible = false;
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    /// Renders the entire radial wheel via Direct2D/DirectWrite into a 32-bit premultiplied
    /// BGRA DIB section and commits it atomically with `UpdateLayeredWindow`.
    pub fn redraw(&self) {
        let p = self.state.placement;
        let w = p.size_px.max(64);
        let h = p.size_px.max(64);

        unsafe {
            let hdc_mem: HDC = CreateCompatibleDC(None);
            if hdc_mem.is_invalid() {
                return;
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let Ok(hbmp): Result<HBITMAP, _> =
                CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            else {
                let _ = DeleteDC(hdc_mem);
                return;
            };
            let old = SelectObject(hdc_mem, hbmp);

            let rc = RECT {
                left: 0,
                top: 0,
                right: w,
                bottom: h,
            };
            if self.rt.BindDC(hdc_mem, &rc).is_ok() {
                self.draw_d2d(w as f32, h as f32);
            }

            let pt_dst = POINT { x: p.left, y: p.top };
            let size = SIZE { cx: w, cy: h };
            let pt_src = POINT { x: 0, y: 0 };
            let alpha_byte = (self.state.opacity.clamp(0.02, 1.0) * 255.0).round() as u8;
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha_byte,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                Some(&pt_dst),
                Some(&size),
                hdc_mem,
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );

            SelectObject(hdc_mem, old);
            let _ = DeleteObject(hbmp);
            let _ = DeleteDC(hdc_mem);
        }
    }

    unsafe fn draw_d2d(&self, width: f32, height: f32) {
        let rt = &self.rt;
        let pal = &self.state.palette;
        let scale = self.state.placement.total_scale;
        let cx = width / 2.0;
        let cy = height / 2.0;

        rt.BeginDraw();
        rt.Clear(Some(&windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.0,
        }));

        let loading_only = self.state.hub_busy && self.state.items.is_empty();

        // 1. Soft drop shadow beneath disc (always full Orbit size so there is no size jump)
        if let Ok(shadow_brush) = rt.CreateSolidColorBrush(
            &windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: pal.wheel_shadow_alpha * 0.45,
            },
            None,
        ) {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F {
                        x: cx,
                        y: cy + 5.0 * scale,
                    },
                    radiusX: (WheelGeometry::DISC_R + 3.0) * scale,
                    radiusY: (WheelGeometry::DISC_R + 3.0) * scale,
                },
                &shadow_brush,
            );
        }

        // 2. Main translucent frosted disc + subtle rim highlight
        if let Ok(disc_brush) = rt.CreateSolidColorBrush(&pal.wheel_base.d2d(), None) {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: WheelGeometry::DISC_R * scale,
                    radiusY: WheelGeometry::DISC_R * scale,
                },
                &disc_brush,
            );
        }
        if let Ok(rim_brush) = rt.CreateSolidColorBrush(&pal.wheel_rim.d2d(), None) {
            rt.DrawEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: (WheelGeometry::DISC_R - 0.6) * scale,
                    radiusY: (WheelGeometry::DISC_R - 0.6) * scale,
                },
                &rim_brush,
                1.2 * scale,
                None,
            );
        }

        // 3. Annular sector slices
        let count = self.state.items.len();
        let stroke_style = self
            .d2d
            .CreateStrokeStyle(
                &D2D1_STROKE_STYLE_PROPERTIES {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    ..Default::default()
                },
                None,
            )
            .ok();

        let label_fmt = self.make_text_format(12.5 * scale / self.state.placement.density, true);
        let dots_fmt = self.make_text_format(9.0 * scale / self.state.placement.density, false);

        for (i, item) in self.state.items.iter().enumerate() {
            let is_hovered = self.state.hovered == HitResult::Segment(i);
            let lift = if is_hovered {
                WheelGeometry::HOVER_LIFT * scale
            } else {
                0.0
            };

            let (start_a, end_a, mid_a) = WheelGeometry::slice_angles(i, count);
            let ox = cx + mid_a.cos() * lift;
            let oy = cy + mid_a.sin() * lift;

            let ro = (WheelGeometry::OUTER_R - WheelGeometry::CORNER / 2.0) * scale;
            let ri = (WheelGeometry::INNER_R + WheelGeometry::CORNER / 2.0) * scale;
            let gap_pad = (WheelGeometry::GAP / 2.0 + WheelGeometry::CORNER / 2.0) * scale;

            let fill_color = if is_hovered {
                pal.accent
            } else {
                pal.wheel_segment.with_alpha(pal.wheel_segment_opacity)
            };
            let text_color = if is_hovered {
                pal.on_accent
            } else {
                pal.wheel_segment_text
            };

            if let Ok(seg_brush) = rt.CreateSolidColorBrush(&fill_color.d2d(), None) {
                if count == 1 {
                    let mid_r = (ro + ri) / 2.0;
                    rt.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: ox, y: oy },
                            radiusX: mid_r,
                            radiusY: mid_r,
                        },
                        &seg_brush,
                        ro - ri,
                        None,
                    );
                } else if let Ok(geo) = self.build_sector_geometry(ox, oy, ri, ro, start_a, end_a, gap_pad) {
                    rt.FillGeometry(&geo, &seg_brush, None);
                    rt.DrawGeometry(
                        &geo,
                        &seg_brush,
                        WheelGeometry::CORNER * scale,
                        stroke_style.as_ref(),
                    );
                }
            }

            // Segment label (+ "• • •" indicator for collapsible groups)
            if let (Ok(txt_brush), Ok(fmt)) = (
                rt.CreateSolidColorBrush(&text_color.d2d(), None),
                label_fmt.as_ref(),
            ) {
                let lr = WheelGeometry::LABEL_R * scale;
                let lx = ox + mid_a.cos() * lr;
                let ly = oy + mid_a.sin() * lr;
                let box_w = 72.0 * scale;
                let box_h = 28.0 * scale;
                let rect = D2D_RECT_F {
                    left: lx - box_w / 2.0,
                    top: ly - box_h / 2.0 - if item.is_group_header() { 4.0 * scale } else { 0.0 },
                    right: lx + box_w / 2.0,
                    bottom: ly + box_h / 2.0,
                };
                let wide: Vec<u16> = item.label.encode_utf16().collect();
                rt.DrawText(
                    &wide,
                    fmt,
                    &rect,
                    &txt_brush,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );

                if item.is_group_header() {
                    if let Ok(dfmt) = dots_fmt.as_ref() {
                        let drect = D2D_RECT_F {
                            left: lx - box_w / 2.0,
                            top: ly + 6.0 * scale,
                            right: lx + box_w / 2.0,
                            bottom: ly + 20.0 * scale,
                        };
                        let dots: Vec<u16> = "• • •".encode_utf16().collect();
                        rt.DrawText(
                            &dots,
                            dfmt,
                            &drect,
                            &txt_brush,
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
            }
        }

        // 4. Center Hub (fills the full Orbit while loading qualities with no slices yet)
        let hub_r = if loading_only {
            WheelGeometry::OUTER_R - 2.0
        } else {
            WheelGeometry::HUB_R
        };
        if let Ok(hub_brush) = rt.CreateSolidColorBrush(&pal.wheel_hub.d2d(), None) {
            rt.FillEllipse(
                &D2D1_ELLIPSE {
                    point: D2D_POINT_2F { x: cx, y: cy },
                    radiusX: hub_r * scale,
                    radiusY: hub_r * scale,
                },
                &hub_brush,
            );
        }

        // 4b. Outer orbital progress ring around the circle while probing link qualities
        if self.state.hub_busy {
            let ring_r = (hub_r + if loading_only { 6.0 } else { 4.2 }) * scale;
            let ring_w = (if loading_only { 4.6 } else { 3.2 }) * scale;
            let phase = self.state.hub_busy_phase;

            // Subtle full-circle progress track outside the circle
            if let Ok(track_brush) = rt.CreateSolidColorBrush(
                &pal.wheel_segment_text.with_alpha(0.16).d2d(),
                None,
            ) {
                rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F { x: cx, y: cy },
                        radiusX: ring_r,
                        radiusY: ring_r,
                    },
                    &track_brush,
                    ring_w,
                    None,
                );
            }

            // Smooth orbital sweeping arc with soft glow + round caps
            let start_rad = -PI / 2.0 + phase * 3.8;
            let sweep_rad = (95.0 + 35.0 * (phase * 2.4).sin()).to_radians();
            let end_rad = start_rad + sweep_rad;

            if let Ok(geo) = self.d2d.CreatePathGeometry() {
                if let Ok(sink) = geo.Open() {
                    let p0 = D2D_POINT_2F {
                        x: cx + ring_r * start_rad.cos(),
                        y: cy + ring_r * start_rad.sin(),
                    };
                    let p1 = D2D_POINT_2F {
                        x: cx + ring_r * end_rad.cos(),
                        y: cy + ring_r * end_rad.sin(),
                    };
                    sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_HOLLOW);
                    sink.AddArc(&D2D1_ARC_SEGMENT {
                        point: p1,
                        size: D2D_SIZE_F {
                            width: ring_r,
                            height: ring_r,
                        },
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
                        if let Ok(glow_brush) =
                            rt.CreateSolidColorBrush(&pal.accent.with_alpha(0.24).d2d(), None)
                        {
                            rt.DrawGeometry(&geo, &glow_brush, ring_w * 1.9, stroke_style.as_ref());
                        }
                        if let Ok(arc_brush) = rt.CreateSolidColorBrush(&pal.accent.d2d(), None) {
                            rt.DrawGeometry(&geo, &arc_brush, ring_w, stroke_style.as_ref());
                        }
                    }
                }
            }
        }

        // Hub mode title, value, detail, and 3 mode dots
        if let Ok(txt_primary) = rt.CreateSolidColorBrush(&pal.wheel_segment_text.d2d(), None) {
            if let Ok(txt_muted) = rt.CreateSolidColorBrush(
                &pal.wheel_segment_text.with_alpha(0.62).d2d(),
                None,
            ) {
                let (title_size, title_r) = if loading_only {
                    (
                        10.0,
                        D2D_RECT_F {
                            left: cx - 108.0 * scale,
                            top: cy - 48.0 * scale,
                            right: cx + 108.0 * scale,
                            bottom: cy - 30.0 * scale,
                        },
                    )
                } else {
                    (
                        9.5,
                        D2D_RECT_F {
                            left: cx - 48.0 * scale,
                            top: cy - 34.0 * scale,
                            right: cx + 48.0 * scale,
                            bottom: cy - 18.0 * scale,
                        },
                    )
                };
                if let Ok(title_fmt) = self.make_text_format(title_size * scale, true) {
                    let w_title: Vec<u16> = self.state.mode_title.to_uppercase().encode_utf16().collect();
                    rt.DrawText(
                        &w_title,
                        &title_fmt,
                        &title_r,
                        &txt_muted,
                        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                }

                let (val_size, val_r) = if loading_only {
                    (
                        if self.state.hub_value.len() > 11 { 15.5 } else { 18.0 },
                        D2D_RECT_F {
                            left: cx - 116.0 * scale,
                            top: cy - 28.0 * scale,
                            right: cx + 116.0 * scale,
                            bottom: cy,
                        },
                    )
                } else {
                    (
                        if self.state.hub_value.len() > 11 { 12.0 } else { 14.5 },
                        D2D_RECT_F {
                            left: cx - 50.0 * scale,
                            top: cy - 16.0 * scale,
                            right: cx + 50.0 * scale,
                            bottom: cy + 8.0 * scale,
                        },
                    )
                };
                if let Ok(val_fmt) = self.make_text_format(val_size * scale, true) {
                    let w_val: Vec<u16> = self.state.hub_value.encode_utf16().collect();
                    rt.DrawText(
                        &w_val,
                        &val_fmt,
                        &val_r,
                        &txt_primary,
                        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                }

                if !self.state.hub_detail.is_empty() {
                    let (det_size, det_r) = if loading_only {
                        (
                            if self.state.hub_detail.chars().count() > 22 {
                                10.5
                            } else {
                                11.5
                            },
                            D2D_RECT_F {
                                left: cx - 116.0 * scale,
                                top: cy + 2.0 * scale,
                                right: cx + 116.0 * scale,
                                bottom: cy + 24.0 * scale,
                            },
                        )
                    } else {
                        (
                            if self.state.hub_detail.chars().count() > 15 {
                                8.6
                            } else {
                                9.8
                            },
                            D2D_RECT_F {
                                left: cx - 50.0 * scale,
                                top: cy + 6.0 * scale,
                                right: cx + 50.0 * scale,
                                bottom: cy + 29.0 * scale,
                            },
                        )
                    };
                    if let Ok(det_fmt) = self.make_text_format(det_size * scale, true) {
                        let w_det: Vec<u16> = self.state.hub_detail.encode_utf16().collect();
                        let busy_accent = self.state.hub_busy
                            && !matches!(self.state.hovered, HitResult::Segment(_));
                        let det_brush_owned = if busy_accent {
                            rt.CreateSolidColorBrush(&pal.accent.with_alpha(0.92).d2d(), None).ok()
                        } else {
                            None
                        };
                        let det_brush = det_brush_owned.as_ref().unwrap_or(&txt_muted);
                        rt.DrawText(
                            &w_det,
                            &det_fmt,
                            &det_r,
                            det_brush,
                            windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                            windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                        );
                    }
                }
            }
        }

        // Padlock indicator (Caps Lock) during loading_only and subtle locked icon after qualities load
        if loading_only {
            let pill_w = 98.0 * scale;
            let pill_h = 26.0 * scale;
            let pill_y = cy + 34.0 * scale;
            let pill_rect = D2D_RECT_F {
                left: cx - pill_w / 2.0,
                top: pill_y,
                right: cx + pill_w / 2.0,
                bottom: pill_y + pill_h,
            };
            let rounded = D2D1_ROUNDED_RECT {
                rect: pill_rect,
                radiusX: pill_h / 2.0,
                radiusY: pill_h / 2.0,
            };
            let (bg_col, border_col, fg_col, glyph) = if self.state.hub_locked {
                (pal.accent, pal.accent, pal.on_accent, "\u{E72E}")
            } else {
                (
                    pal.wheel_segment_text.with_alpha(0.08),
                    pal.wheel_segment_text.with_alpha(0.22),
                    pal.wheel_segment_text.with_alpha(0.76),
                    "\u{E785}",
                )
            };
            if let Ok(bg_b) = rt.CreateSolidColorBrush(&bg_col.d2d(), None) {
                rt.FillRoundedRectangle(&rounded, &bg_b);
            }
            if !self.state.hub_locked {
                if let Ok(bd_b) = rt.CreateSolidColorBrush(&border_col.d2d(), None) {
                    rt.DrawRoundedRectangle(&rounded, &bd_b, 1.0 * scale, None);
                }
            }
            if let Ok(fg_b) = rt.CreateSolidColorBrush(&fg_col.d2d(), None) {
                if let Ok(icon_fmt) = self.make_icon_format(11.5 * scale) {
                    let icon_r = D2D_RECT_F {
                        left: pill_rect.left + 8.0 * scale,
                        top: pill_rect.top,
                        right: pill_rect.left + 27.0 * scale,
                        bottom: pill_rect.bottom,
                    };
                    let w_glyph: Vec<u16> = glyph.encode_utf16().collect();
                    rt.DrawText(
                        &w_glyph,
                        &icon_fmt,
                        &icon_r,
                        &fg_b,
                        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
                if let Ok(lbl_fmt) = self.make_text_format(9.8 * scale, true) {
                    let lbl_r = D2D_RECT_F {
                        left: pill_rect.left + 25.0 * scale,
                        top: pill_rect.top,
                        right: pill_rect.right - 8.0 * scale,
                        bottom: pill_rect.bottom,
                    };
                    let w_lbl: Vec<u16> = "Caps Lock".encode_utf16().collect();
                    rt.DrawText(
                        &w_lbl,
                        &lbl_fmt,
                        &lbl_r,
                        &fg_b,
                        windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                        windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                    );
                }
            }
        } else if self.state.hub_locked {
            // Subtle locked padlock icon at top of the normal hub while kept open via Caps Lock
            if let (Ok(acc_b), Ok(icon_fmt)) = (
                rt.CreateSolidColorBrush(&pal.accent.d2d(), None),
                self.make_icon_format(11.0 * scale),
            ) {
                let lock_r = D2D_RECT_F {
                    left: cx - 12.0 * scale,
                    top: cy - 49.0 * scale,
                    right: cx + 12.0 * scale,
                    bottom: cy - 34.0 * scale,
                };
                let w_glyph: Vec<u16> = "\u{E72E}".encode_utf16().collect();
                rt.DrawText(
                    &w_glyph,
                    &icon_fmt,
                    &lock_r,
                    &acc_b,
                    windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE,
                    windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }

        // 3 Mode indicator dots (Convert / Tools / Actions) — hidden during loading-only central circle
        if !loading_only {
            let active_idx = self.state.mode.index();
            if let (Ok(active_b), Ok(inactive_b)) = (
                rt.CreateSolidColorBrush(&pal.accent.d2d(), None),
                rt.CreateSolidColorBrush(&pal.wheel_segment_text.with_alpha(0.33).d2d(), None),
            ) {
                let dot_y = cy + 34.0 * scale;
                let dot_r = 2.5 * scale;
                let spacing = 9.0 * scale;
                for idx in 0..3 {
                    let dx = (idx as f32 - 1.0) * spacing;
                    let brush = if idx == active_idx { &active_b } else { &inactive_b };
                    rt.FillEllipse(
                        &D2D1_ELLIPSE {
                            point: D2D_POINT_2F { x: cx + dx, y: dot_y },
                            radiusX: dot_r,
                            radiusY: dot_r,
                        },
                        brush,
                    );
                }
            }
        }

        let _ = rt.EndDraw(None, None);
    }

    unsafe fn build_sector_geometry(
        &self,
        cx: f32,
        cy: f32,
        ri: f32,
        ro: f32,
        start_a: f32,
        end_a: f32,
        gap_pad: f32,
    ) -> windows::core::Result<windows::Win32::Graphics::Direct2D::ID2D1PathGeometry> {
        let ao = gap_pad / ro.max(1.0);
        let ai = gap_pad / ri.max(1.0);
        let a0_o = start_a + ao;
        let a1_o = end_a - ao;
        let a0_i = start_a + ai;
        let a1_i = end_a - ai;
        let large = if (a1_o - a0_o) > PI {
            D2D1_ARC_SIZE_LARGE
        } else {
            D2D1_ARC_SIZE_SMALL
        };

        let geo = self.d2d.CreatePathGeometry()?;
        let sink = geo.Open()?;

        let p0 = D2D_POINT_2F {
            x: cx + ro * a0_o.cos(),
            y: cy + ro * a0_o.sin(),
        };
        let p1 = D2D_POINT_2F {
            x: cx + ro * a1_o.cos(),
            y: cy + ro * a1_o.sin(),
        };
        let p2 = D2D_POINT_2F {
            x: cx + ri * a1_i.cos(),
            y: cy + ri * a1_i.sin(),
        };
        let p3 = D2D_POINT_2F {
            x: cx + ri * a0_i.cos(),
            y: cy + ri * a0_i.sin(),
        };

        sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_FILLED);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p1,
            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                width: ro,
                height: ro,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
            arcSize: large,
        });
        sink.AddLine(p2);
        sink.AddArc(&D2D1_ARC_SEGMENT {
            point: p3,
            size: windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_F {
                width: ri,
                height: ri,
            },
            rotationAngle: 0.0,
            sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
            arcSize: large,
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(geo)
    }

    unsafe fn make_text_format(&self, size: f32, bold: bool) -> windows::core::Result<IDWriteTextFormat> {
        let weight = if bold {
            DWRITE_FONT_WEIGHT_SEMI_BOLD
        } else {
            DWRITE_FONT_WEIGHT_BOLD
        };
        let fmt = self.dwrite.CreateTextFormat(
            w!("Segoe UI"),
            None,
            weight,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size.max(8.0),
            w!("en-US"),
        )?;
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        Ok(fmt)
    }

    unsafe fn make_icon_format(&self, size: f32) -> windows::core::Result<IDWriteTextFormat> {
        let fmt = self.dwrite.CreateTextFormat(
            w!("Segoe MDL2 Assets"),
            None,
            DWRITE_FONT_WEIGHT_NORMAL,
            DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_STRETCH_NORMAL,
            size.max(8.0),
            w!("en-US"),
        )?;
        let _ = fmt.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER);
        let _ = fmt.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
        Ok(fmt)
    }
}

impl Drop for RadialWheel {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn wheel_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEMOVE => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            if let Some(ref tx) = *WHEEL_INPUT_TX.read() {
                let _ = tx.send(WheelInputEvent::MouseMove { x: pt.x, y: pt.y });
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            if let Some(ref tx) = *WHEEL_INPUT_TX.read() {
                let _ = tx.send(WheelInputEvent::LeftClick { x: pt.x, y: pt.y });
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            if let Some(ref tx) = *WHEEL_INPUT_TX.read() {
                let _ = tx.send(WheelInputEvent::RightClick);
            }
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}
