//! Shared Direct2D + DirectWrite Fluent UI drawing primitives matching AetherDrop's
//! Light and Dark design tokens (`Tokens.Light.xaml` / `Tokens.Dark.xaml`).

use std::f32::consts::PI;
use std::mem::size_of;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows::Win32::Graphics::Direct2D::Common::{
    D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_COLOR_F, D2D1_FIGURE_BEGIN_FILLED,
    D2D1_FIGURE_BEGIN_HOLLOW, D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D1_PIXEL_FORMAT,
    D2D_POINT_2F, D2D_RECT_F, D2D_SIZE_F,
};
use windows::Win32::Graphics::Direct2D::{
    D2D1CreateFactory, ID2D1DCRenderTarget, ID2D1Factory, D2D1_ARC_SEGMENT, D2D1_ARC_SIZE_LARGE,
    D2D1_ARC_SIZE_SMALL, D2D1_CAP_STYLE_ROUND, D2D1_DASH_STYLE_DASH, D2D1_DASH_STYLE_SOLID,
    D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_DRAW_TEXT_OPTIONS_NONE, D2D1_ELLIPSE,
    D2D1_FACTORY_TYPE_SINGLE_THREADED, D2D1_LINE_JOIN_ROUND, D2D1_RENDER_TARGET_PROPERTIES,
    D2D1_RENDER_TARGET_TYPE_DEFAULT, D2D1_ROUNDED_RECT, D2D1_STROKE_STYLE_PROPERTIES,
    D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
};
use windows::Win32::Graphics::DirectWrite::{
    DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat, DWRITE_FACTORY_TYPE_SHARED,
    DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT,
    DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_WEIGHT_SEMI_BOLD,
    DWRITE_MEASURING_MODE_NATURAL, DWRITE_PARAGRAPH_ALIGNMENT, DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
    DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_TEXT_ALIGNMENT, DWRITE_TEXT_ALIGNMENT_CENTER,
    DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_METRICS, DWRITE_WORD_WRAPPING_NO_WRAP,
    DWRITE_WORD_WRAPPING_WRAP,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, HBITMAP, HDC, SRCCOPY,
};
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

use crate::tokens::{ColorRgba, ThemePalette};

/// Simple axis-aligned logical rectangle for layout and hit-testing.
#[derive(Debug, Clone, Copy, Default)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    pub fn d2d(self, scale: f32) -> D2D_RECT_F {
        D2D_RECT_F {
            left: self.x * scale,
            top: self.y * scale,
            right: (self.x + self.w) * scale,
            bottom: (self.y + self.h) * scale,
        }
    }

    pub fn rounded(self, radius: f32, scale: f32) -> D2D1_ROUNDED_RECT {
        D2D1_ROUNDED_RECT {
            rect: self.d2d(scale),
            radiusX: radius * scale,
            radiusY: radius * scale,
        }
    }
}

/// Reusable Direct2D + DirectWrite context capable of rendering either to a normal
/// window `HDC` (via flicker-free offscreen DIB + `BitBlt`) or a per-pixel transparent
/// layered window (via `UpdateLayeredWindow`).
pub struct D2dRenderer {
    pub d2d: ID2D1Factory,
    pub dwrite: IDWriteFactory,
    pub rt: ID2D1DCRenderTarget,
}

impl D2dRenderer {
    pub fn new() -> Result<Self, String> {
        unsafe {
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
            Ok(Self { d2d, dwrite, rt })
        }
    }

    /// Renders into an offscreen 32-bit DIB and `BitBlt`s cleanly to `dst_hdc`.
    pub fn paint_to_hdc<F>(&self, dst_hdc: HDC, width: i32, height: i32, draw: F)
    where
        F: FnOnce(&Self),
    {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let hdc_mem = CreateCompatibleDC(dst_hdc);
            if hdc_mem.is_invalid() {
                return;
            }
            if let Some((hbmp, old)) = create_dib(hdc_mem, w, h) {
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                if self.rt.BindDC(hdc_mem, &rc).is_ok() {
                    self.rt.BeginDraw();
                    draw(self);
                    let _ = self.rt.EndDraw(None, None);
                }
                let _ = BitBlt(dst_hdc, 0, 0, w, h, hdc_mem, 0, 0, SRCCOPY);
                SelectObject(hdc_mem, old);
                let _ = DeleteObject(hbmp);
            }
            let _ = DeleteDC(hdc_mem);
        }
    }

    /// Renders into a 32-bit premultiplied BGRA DIB and commits via `UpdateLayeredWindow`.
    pub fn paint_layered<F>(
        &self,
        hwnd: HWND,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        alpha: f32,
        draw: F,
    ) where
        F: FnOnce(&Self),
    {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let hdc_mem = CreateCompatibleDC(None);
            if hdc_mem.is_invalid() {
                return;
            }
            if let Some((hbmp, old)) = create_dib(hdc_mem, w, h) {
                let rc = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                if self.rt.BindDC(hdc_mem, &rc).is_ok() {
                    self.rt.BeginDraw();
                    self.rt.Clear(Some(&D2D1_COLOR_F {
                        r: 0.0,
                        g: 0.0,
                        b: 0.0,
                        a: 0.0,
                    }));
                    draw(self);
                    let _ = self.rt.EndDraw(None, None);
                }
                let pt_dst = POINT { x, y };
                let sz = SIZE { cx: w, cy: h };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                let _ = UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&pt_dst),
                    Some(&sz),
                    hdc_mem,
                    Some(&pt_src),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                SelectObject(hdc_mem, old);
                let _ = DeleteObject(hbmp);
            }
            let _ = DeleteDC(hdc_mem);
        }
    }

    pub fn clear(&self, color: ColorRgba) {
        unsafe {
            self.rt.Clear(Some(&color.d2d()));
        }
    }

    pub fn fill_rect(&self, rect: UiRect, color: ColorRgba, scale: f32) {
        unsafe {
            if let Ok(b) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                self.rt.FillRectangle(&rect.d2d(scale), &b);
            }
        }
    }

    pub fn fill_round(&self, rect: UiRect, radius: f32, color: ColorRgba, scale: f32) {
        unsafe {
            if let Ok(b) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                self.rt.FillRoundedRectangle(&rect.rounded(radius, scale), &b);
            }
        }
    }

    pub fn stroke_round(
        &self,
        rect: UiRect,
        radius: f32,
        color: ColorRgba,
        thickness: f32,
        scale: f32,
    ) {
        unsafe {
            if let Ok(b) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                self.rt.DrawRoundedRectangle(
                    &rect.rounded(radius, scale),
                    &b,
                    thickness * scale,
                    None,
                );
            }
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: ColorRgba, scale: f32) {
        unsafe {
            if let Ok(b) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                self.rt.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: cx * scale,
                            y: cy * scale,
                        },
                        radiusX: r * scale,
                        radiusY: r * scale,
                    },
                    &b,
                );
            }
        }
    }

    pub fn stroke_circle(
        &self,
        cx: f32,
        cy: f32,
        r: f32,
        color: ColorRgba,
        thickness: f32,
        scale: f32,
    ) {
        unsafe {
            if let Ok(b) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                self.rt.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: D2D_POINT_2F {
                            x: cx * scale,
                            y: cy * scale,
                        },
                        radiusX: r * scale,
                        radiusY: r * scale,
                    },
                    &b,
                    thickness * scale,
                    None,
                );
            }
        }
    }

    /// Draws the AetherDrop minimalist geometric cyan-to-indigo spiral vortex emblem
    /// inside a deep-indigo rounded squircle tile, matching `aetherdrop.ico`.
    pub fn draw_brand_emblem(&self, cx: f32, cy: f32, radius: f32, scale: f32) {
        let tile = UiRect::new(cx - radius, cy - radius, radius * 2.0, radius * 2.0);
        let corner = radius * 0.48;
        self.fill_round(tile, corner, ColorRgba::from_hex(0xFF101938), scale);
        self.stroke_round(tile, corner, ColorRgba::from_hex(0x6638BDF8), 1.0, scale);

        // 3 sweeping spiral vortex arms rendered in 3 layered cyan -> blue -> indigo passes
        let stroke_style = unsafe {
            self.d2d
                .CreateStrokeStyle(
                    &D2D1_STROKE_STYLE_PROPERTIES {
                        startCap: D2D1_CAP_STYLE_ROUND,
                        endCap: D2D1_CAP_STYLE_ROUND,
                        lineJoin: D2D1_LINE_JOIN_ROUND,
                        ..Default::default()
                    },
                    None,
                )
                .ok()
        };

        let r_min = radius * 0.27;
        let r_max = radius * 0.74;
        let twist: f32 = 2.45;
        let segments: [(f32, f32, u32, f32); 3] = [
            (0.00, 0.42, 0xFF22D3EE, radius * 0.19), // vivid cyan inner sweep
            (0.35, 0.76, 0xFF3B82F6, radius * 0.16), // electric azure mid sweep
            (0.68, 1.00, 0xFF818CF8, radius * 0.11), // soft indigo outer tip
        ];

        for arm in 0..3 {
            let base_a = arm as f32 * (2.0 * PI / 3.0) - PI / 2.0;
            for &(t_start, t_end, hex, width) in &segments {
                unsafe {
                    if let (Ok(geo), Ok(brush)) = (
                        self.d2d.CreatePathGeometry(),
                        self.rt
                            .CreateSolidColorBrush(&ColorRgba::from_hex(hex).d2d(), None),
                    ) {
                        if let Ok(sink) = geo.Open() {
                            let steps = 8;
                            for k in 0..=steps {
                                let t = t_start + (t_end - t_start) * (k as f32 / steps as f32);
                                let rr = r_min + (r_max - r_min) * t;
                                let a = base_a + twist * t.powf(0.92);
                                let pt = D2D_POINT_2F {
                                    x: (cx + a.cos() * rr) * scale,
                                    y: (cy + a.sin() * rr) * scale,
                                };
                                if k == 0 {
                                    sink.BeginFigure(pt, D2D1_FIGURE_BEGIN_HOLLOW);
                                } else {
                                    sink.AddLine(pt);
                                }
                            }
                            sink.EndFigure(D2D1_FIGURE_END_OPEN);
                            if sink.Close().is_ok() {
                                self.rt.DrawGeometry(
                                    &geo,
                                    &brush,
                                    (width * scale).max(1.2),
                                    stroke_style.as_ref(),
                                );
                            }
                        }
                    }
                }
            }
        }

        // Luminous focal center core
        self.fill_circle(cx, cy, radius * 0.19, ColorRgba::from_hex(0xFF22D3EE), scale);
        self.fill_circle(cx, cy, radius * 0.10, ColorRgba::from_hex(0xFFE0F7FF), scale);
    }

    /// Draws an annular wheel sector (or full ring when `single_slice` is true) with optional
    /// solid fill and solid/dashed rounded outline — used by the Settings -> Wheel editor.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_wheel_sector(
        &self,
        cx: f32,
        cy: f32,
        ri: f32,
        ro: f32,
        start_a: f32,
        end_a: f32,
        gap_pad: f32,
        single_slice: bool,
        fill: Option<ColorRgba>,
        stroke: Option<(ColorRgba, f32, bool)>,
        scale: f32,
    ) {
        unsafe {
            let cx_px = cx * scale;
            let cy_px = cy * scale;
            let ri_px = ri * scale;
            let ro_px = ro * scale;

            if single_slice {
                let mid_r = (ri_px + ro_px) / 2.0;
                if let Some(f) = fill {
                    if let Ok(b) = self.rt.CreateSolidColorBrush(&f.d2d(), None) {
                        self.rt.DrawEllipse(
                            &D2D1_ELLIPSE {
                                point: D2D_POINT_2F { x: cx_px, y: cy_px },
                                radiusX: mid_r,
                                radiusY: mid_r,
                            },
                            &b,
                            (ro_px - ri_px).max(1.0),
                            None,
                        );
                    }
                }
                if let Some((sc, sw, dashed)) = stroke {
                    if let Ok(b) = self.rt.CreateSolidColorBrush(&sc.d2d(), None) {
                        let style = self
                            .d2d
                            .CreateStrokeStyle(
                                &D2D1_STROKE_STYLE_PROPERTIES {
                                    startCap: D2D1_CAP_STYLE_ROUND,
                                    endCap: D2D1_CAP_STYLE_ROUND,
                                    lineJoin: D2D1_LINE_JOIN_ROUND,
                                    dashStyle: if dashed {
                                        D2D1_DASH_STYLE_DASH
                                    } else {
                                        D2D1_DASH_STYLE_SOLID
                                    },
                                    ..Default::default()
                                },
                                None,
                            )
                            .ok();
                        self.rt.DrawEllipse(
                            &D2D1_ELLIPSE {
                                point: D2D_POINT_2F { x: cx_px, y: cy_px },
                                radiusX: ro_px,
                                radiusY: ro_px,
                            },
                            &b,
                            sw * scale,
                            style.as_ref(),
                        );
                        self.rt.DrawEllipse(
                            &D2D1_ELLIPSE {
                                point: D2D_POINT_2F { x: cx_px, y: cy_px },
                                radiusX: ri_px,
                                radiusY: ri_px,
                            },
                            &b,
                            sw * scale,
                            style.as_ref(),
                        );
                    }
                }
                return;
            }

            let pad_px = gap_pad * scale;
            let ao = (pad_px / ro_px.max(1.0)).min((end_a - start_a) * 0.42);
            let ai = (pad_px / ri_px.max(1.0)).min((end_a - start_a) * 0.42);
            let a0_o = start_a + ao;
            let a1_o = end_a - ao;
            let a0_i = start_a + ai;
            let a1_i = end_a - ai;
            if a1_o <= a0_o || a1_i <= a0_i {
                return;
            }
            let large = if (a1_o - a0_o) > PI {
                D2D1_ARC_SIZE_LARGE
            } else {
                D2D1_ARC_SIZE_SMALL
            };

            let Ok(geo) = self.d2d.CreatePathGeometry() else {
                return;
            };
            let Ok(sink) = geo.Open() else {
                return;
            };

            let p0 = D2D_POINT_2F {
                x: cx_px + ro_px * a0_o.cos(),
                y: cy_px + ro_px * a0_o.sin(),
            };
            let p1 = D2D_POINT_2F {
                x: cx_px + ro_px * a1_o.cos(),
                y: cy_px + ro_px * a1_o.sin(),
            };
            let p2 = D2D_POINT_2F {
                x: cx_px + ri_px * a1_i.cos(),
                y: cy_px + ri_px * a1_i.sin(),
            };
            let p3 = D2D_POINT_2F {
                x: cx_px + ri_px * a0_i.cos(),
                y: cy_px + ri_px * a0_i.sin(),
            };

            sink.BeginFigure(p0, D2D1_FIGURE_BEGIN_FILLED);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p1,
                size: D2D_SIZE_F {
                    width: ro_px,
                    height: ro_px,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: large,
            });
            sink.AddLine(p2);
            sink.AddArc(&D2D1_ARC_SEGMENT {
                point: p3,
                size: D2D_SIZE_F {
                    width: ri_px,
                    height: ri_px,
                },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                arcSize: large,
            });
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_err() {
                return;
            }

            if let Some(f) = fill {
                if let Ok(b) = self.rt.CreateSolidColorBrush(&f.d2d(), None) {
                    self.rt.FillGeometry(&geo, &b, None);
                }
            }
            if let Some((sc, sw, dashed)) = stroke {
                if let Ok(b) = self.rt.CreateSolidColorBrush(&sc.d2d(), None) {
                    let style = self
                        .d2d
                        .CreateStrokeStyle(
                            &D2D1_STROKE_STYLE_PROPERTIES {
                                startCap: D2D1_CAP_STYLE_ROUND,
                                endCap: D2D1_CAP_STYLE_ROUND,
                                lineJoin: D2D1_LINE_JOIN_ROUND,
                                dashStyle: if dashed {
                                    D2D1_DASH_STYLE_DASH
                                } else {
                                    D2D1_DASH_STYLE_SOLID
                                },
                                ..Default::default()
                            },
                            None,
                        )
                        .ok();
                    self.rt.DrawGeometry(&geo, &b, sw * scale, style.as_ref());
                }
            }
        }
    }

    pub fn draw_line(
        &self,
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        color: ColorRgba,
        thickness: f32,
        scale: f32,
    ) {
        unsafe {
            if let Ok(b) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                self.rt.DrawLine(
                    D2D_POINT_2F {
                        x: x1 * scale,
                        y: y1 * scale,
                    },
                    D2D_POINT_2F {
                        x: x2 * scale,
                        y: y2 * scale,
                    },
                    &b,
                    thickness * scale,
                    None,
                );
            }
        }
    }

    /// Draws an AetherDrop rounded card (`Orbit.Card`: `Surface` fill + `1px Stroke`).
    pub fn draw_card(&self, rect: UiRect, palette: &ThemePalette, scale: f32) {
        self.fill_round(rect, 8.0, palette.surface, scale);
        self.stroke_round(rect, 8.0, palette.stroke, 1.0, scale);
    }

    /// Draws an AetherDrop pill toggle switch (`40×20` logical px).
    pub fn draw_toggle(&self, rect: UiRect, on: bool, hovered: bool, palette: &ThemePalette, scale: f32) {
        let track_color = if on {
            if hovered {
                palette.accent.with_alpha(0.88)
            } else {
                palette.accent
            }
        } else if hovered {
            palette.stroke
        } else {
            subtle_fill(palette)
        };
        let r = rect.h / 2.0;
        self.fill_round(rect, r, track_color, scale);
        if !on {
            self.stroke_round(rect, r, palette.stroke, 1.2, scale);
        }
        let knob_r = (rect.h - 6.0) / 2.0;
        let knob_cx = if on {
            rect.x + rect.w - r
        } else {
            rect.x + r
        };
        let knob_cy = rect.y + r;
        let knob_color = if on {
            palette.on_accent
        } else {
            palette.text_secondary
        };
        self.fill_circle(knob_cx, knob_cy, knob_r, knob_color, scale);
    }

    /// Draws a modern Accent, Standard, or Subtle button.
    pub fn draw_button(
        &self,
        rect: UiRect,
        label: &str,
        accent: bool,
        hovered: bool,
        enabled: bool,
        palette: &ThemePalette,
        scale: f32,
    ) {
        let alpha = if enabled { 1.0 } else { 0.42 };
        let (bg, border, fg) = if accent {
            let bg = if hovered && enabled {
                palette.accent.with_alpha(0.86)
            } else {
                palette.accent.with_alpha(alpha)
            };
            (bg, None, palette.on_accent.with_alpha(alpha))
        } else {
            let bg = if hovered && enabled {
                hover_fill(palette)
            } else {
                palette.surface
            };
            (
                bg,
                Some(palette.stroke),
                palette.text_primary.with_alpha(alpha),
            )
        };
        self.fill_round(rect, 6.0, bg, scale);
        if let Some(b) = border {
            self.stroke_round(rect, 6.0, b, 1.0, scale);
        }
        self.draw_text(
            rect,
            label,
            13.0,
            if accent {
                DWRITE_FONT_WEIGHT_SEMI_BOLD
            } else {
                DWRITE_FONT_WEIGHT_NORMAL
            },
            fg,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
            scale,
        );
    }

    /// Computes proportional segment rectangles inside `rect` based on each label's exact
    /// DirectWrite width so short labels don't waste space and long translated labels never clip.
    pub fn layout_segmented_rects(
        &self,
        rect: UiRect,
        labels: &[&str],
    ) -> Vec<UiRect> {
        if labels.is_empty() {
            return Vec::new();
        }
        let pad = 3.0;
        let inner_w = (rect.w - pad * 2.0).max(1.0);
        let desired: Vec<f32> = labels
            .iter()
            .map(|l| (self.measure_text_width(l, 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD) + 18.0).max(32.0))
            .collect();
        let sum_desired: f32 = desired.iter().sum::<f32>().max(1.0);
        let mut x = rect.x + pad;
        let mut out = Vec::with_capacity(labels.len());
        for (i, w_i) in desired.iter().enumerate() {
            let sw = if i + 1 == labels.len() {
                (rect.x + rect.w - pad - x).max(1.0)
            } else {
                inner_w * (*w_i / sum_desired)
            };
            out.push(UiRect::new(x, rect.y + pad, sw, (rect.h - pad * 2.0).max(1.0)));
            x += sw;
        }
        out
    }

    /// Computes the natural total width for a segmented control so every label fits comfortably.
    pub fn measure_segmented_width(&self, labels: &[&str]) -> f32 {
        if labels.is_empty() {
            return 80.0;
        }
        let sum: f32 = labels
            .iter()
            .map(|l| (self.measure_text_width(l, 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD) + 22.0).max(36.0))
            .sum();
        sum + 8.0
    }

    /// Draws a modern segmented pill control (e.g., Small | Compact | Standard | Large)
    /// using proportional DirectWrite text widths so translated labels fit cleanly.
    pub fn draw_segmented(
        &self,
        rect: UiRect,
        labels: &[&str],
        selected: usize,
        hovered_idx: Option<usize>,
        palette: &ThemePalette,
        scale: f32,
    ) {
        if labels.is_empty() {
            return;
        }
        self.fill_round(rect, 7.0, subtle_fill(palette), scale);
        self.stroke_round(rect, 7.0, palette.stroke, 1.0, scale);

        let segs = self.layout_segmented_rects(rect, labels);
        for (i, (&label, seg)) in labels.iter().zip(segs.into_iter()).enumerate() {
            let is_sel = i == selected;
            let is_hov = hovered_idx == Some(i);
            if is_sel {
                self.fill_round(seg, 5.0, palette.accent, scale);
            } else if is_hov {
                self.fill_round(seg, 5.0, hover_fill(palette), scale);
            }
            let fg = if is_sel {
                palette.on_accent
            } else {
                palette.text_primary
            };
            self.draw_text(
                seg,
                label,
                12.0,
                if is_sel {
                    DWRITE_FONT_WEIGHT_SEMI_BOLD
                } else {
                    DWRITE_FONT_WEIGHT_NORMAL
                },
                fg,
                DWRITE_TEXT_ALIGNMENT_CENTER,
                DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                false,
                scale,
            );
        }
    }

    /// Measures the exact single-line width (in logical px) of `text` using DirectWrite.
    pub fn measure_text_width(&self, text: &str, size: f32, weight: DWRITE_FONT_WEIGHT) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        unsafe {
            let Ok(fmt) = self.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size.max(7.0),
                w!("en-US"),
            ) else {
                return text.chars().count() as f32 * size * 0.56;
            };
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, &fmt, 4096.0, 256.0) else {
                return text.chars().count() as f32 * size * 0.56;
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                m.widthIncludingTrailingWhitespace.ceil()
            } else {
                text.chars().count() as f32 * size * 0.56
            }
        }
    }

    /// Measures the exact wrapped height (in logical px) of `text` constrained to `max_w`.
    pub fn measure_text_height(
        &self,
        text: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        max_w: f32,
    ) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let w = max_w.max(40.0);
        unsafe {
            let Ok(fmt) = self.dwrite.CreateTextFormat(
                w!("Segoe UI"),
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                size.max(7.0),
                w!("en-US"),
            ) else {
                return size * 1.4;
            };
            let _ = fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            let wide: Vec<u16> = text.encode_utf16().collect();
            let Ok(layout) = self.dwrite.CreateTextLayout(&wide, &fmt, w, 2048.0) else {
                return size * 1.4;
            };
            let mut m = DWRITE_TEXT_METRICS::default();
            if layout.GetMetrics(&mut m).is_ok() {
                m.height.ceil()
            } else {
                size * 1.4
            }
        }
    }

    /// Computes a clean button width adapted to `label`'s exact DirectWrite width.
    pub fn measure_button_width(&self, label: &str, accent: bool, min_w: f32, max_w: f32) -> f32 {
        let w = self.measure_text_width(
            label,
            13.0,
            if accent {
                DWRITE_FONT_WEIGHT_SEMI_BOLD
            } else {
                DWRITE_FONT_WEIGHT_NORMAL
            },
        );
        (w + 28.0).clamp(min_w, max_w)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &self,
        rect: UiRect,
        text: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        color: ColorRgba,
        align: DWRITE_TEXT_ALIGNMENT,
        valign: DWRITE_PARAGRAPH_ALIGNMENT,
        wrap: bool,
        scale: f32,
    ) {
        self.draw_text_family(
            w!("Segoe UI"),
            rect,
            text,
            size,
            weight,
            color,
            align,
            valign,
            wrap,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_mono(
        &self,
        rect: UiRect,
        text: &str,
        size: f32,
        color: ColorRgba,
        scale: f32,
    ) {
        self.draw_text_family(
            w!("Consolas"),
            rect,
            text,
            size,
            DWRITE_FONT_WEIGHT_NORMAL,
            color,
            DWRITE_TEXT_ALIGNMENT_LEADING,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
            scale,
        );
    }

    /// Draws a Fluent icon glyph from `Segoe MDL2 Assets`.
    pub fn draw_glyph(
        &self,
        rect: UiRect,
        glyph: &str,
        size: f32,
        color: ColorRgba,
        scale: f32,
    ) {
        self.draw_text_family(
            w!("Segoe MDL2 Assets"),
            rect,
            glyph,
            size,
            DWRITE_FONT_WEIGHT_NORMAL,
            color,
            DWRITE_TEXT_ALIGNMENT_CENTER,
            DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
            false,
            scale,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_text_family(
        &self,
        family: windows::core::PCWSTR,
        rect: UiRect,
        text: &str,
        size: f32,
        weight: DWRITE_FONT_WEIGHT,
        color: ColorRgba,
        align: DWRITE_TEXT_ALIGNMENT,
        valign: DWRITE_PARAGRAPH_ALIGNMENT,
        wrap: bool,
        scale: f32,
    ) {
        if text.is_empty() {
            return;
        }
        unsafe {
            let Ok(fmt): Result<IDWriteTextFormat, _> = self.dwrite.CreateTextFormat(
                family,
                None,
                weight,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                (size * scale).max(7.0),
                w!("en-US"),
            ) else {
                return;
            };
            let _ = fmt.SetTextAlignment(align);
            let _ = fmt.SetParagraphAlignment(valign);
            let _ = fmt.SetWordWrapping(if wrap {
                DWRITE_WORD_WRAPPING_WRAP
            } else {
                DWRITE_WORD_WRAPPING_NO_WRAP
            });
            if let Ok(brush) = self.rt.CreateSolidColorBrush(&color.d2d(), None) {
                let wide: Vec<u16> = text.encode_utf16().collect();
                let opts = if wrap {
                    D2D1_DRAW_TEXT_OPTIONS_CLIP
                } else {
                    D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_NONE
                };
                self.rt.DrawText(
                    &wide,
                    &fmt,
                    &rect.d2d(scale),
                    &brush,
                    opts,
                    DWRITE_MEASURING_MODE_NATURAL,
                );
            }
        }
    }

    pub fn text_bold() -> DWRITE_FONT_WEIGHT {
        DWRITE_FONT_WEIGHT_BOLD
    }
    pub fn text_semibold() -> DWRITE_FONT_WEIGHT {
        DWRITE_FONT_WEIGHT_SEMI_BOLD
    }
    pub fn text_regular() -> DWRITE_FONT_WEIGHT {
        DWRITE_FONT_WEIGHT_NORMAL
    }
    pub fn align_left() -> DWRITE_TEXT_ALIGNMENT {
        DWRITE_TEXT_ALIGNMENT_LEADING
    }
    pub fn align_center() -> DWRITE_TEXT_ALIGNMENT {
        DWRITE_TEXT_ALIGNMENT_CENTER
    }
    pub fn valign_top() -> DWRITE_PARAGRAPH_ALIGNMENT {
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR
    }
    pub fn valign_center() -> DWRITE_PARAGRAPH_ALIGNMENT {
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER
    }
}

pub fn blend_color(a: ColorRgba, b: ColorRgba, k: f32) -> ColorRgba {
    let t = k.clamp(0.0, 1.0);
    ColorRgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

pub fn subtle_fill(palette: &ThemePalette) -> ColorRgba {
    if palette.is_dark {
        ColorRgba::from_hex(0xFF2D2D35)
    } else {
        ColorRgba::from_hex(0xFFECECF1)
    }
}

pub fn hover_fill(palette: &ThemePalette) -> ColorRgba {
    if palette.is_dark {
        ColorRgba::from_hex(0xFF34343E)
    } else {
        ColorRgba::from_hex(0xFFEAEAEF)
    }
}

pub fn tertiary_text(palette: &ThemePalette) -> ColorRgba {
    if palette.is_dark {
        ColorRgba::from_hex(0xFF868694)
    } else {
        ColorRgba::from_hex(0xFF8A8A97)
    }
}

unsafe fn create_dib(
    hdc_mem: HDC,
    w: i32,
    h: i32,
) -> Option<(HBITMAP, windows::Win32::Graphics::Gdi::HGDIOBJ)> {
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbmp = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    let old = SelectObject(hdc_mem, hbmp);
    Some((hbmp, old))
}
