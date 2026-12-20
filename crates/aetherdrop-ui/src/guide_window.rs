//! Modern, responsive Direct2D + DirectWrite "How to use AetherDrop" walkthrough window.
//! Respects Light/Dark/System theme, Windows accent, active language (`Loc::t`), taskbar
//! visibility (`WS_EX_APPWINDOW`), official AetherDrop icon, and runs non-blocking on its own thread.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use aetherdrop_core::Loc;
use aetherdrop_infrastructure::AppTheme;
use aetherdrop_windows::{load_app_icon, MonitorInfo, WindowsTheme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    IsWindow, LoadCursorW, RegisterClassW, SetForegroundWindow, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MINMAXINFO, MSG, SW_RESTORE, SW_SHOW, WM_CLOSE,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONUP, WM_MOUSEMOVE, WM_PAINT, WM_SIZE, WNDCLASSW,
    WS_CAPTION, WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME,
    WS_VISIBLE,
};

use crate::d2d_ui::{subtle_fill, tertiary_text, D2dRenderer, UiRect};
use crate::tokens::ThemePalette;

static OPEN_GUIDE_HWND: AtomicUsize = AtomicUsize::new(0);

const TOTAL_STEPS: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum GuideHit {
    None,
    Back,
    NextOrDone,
    StepDot(usize),
}

struct GuideState {
    renderer: D2dRenderer,
    palette: ThemePalette,
    scale: f32,
    width: f32,
    height: f32,
    step: usize,
    hovered: GuideHit,
    hits: Vec<(GuideHit, UiRect)>,
    done: bool,
}

thread_local! {
    static GUIDE_WIN: RefCell<Option<GuideState>> = const { RefCell::new(None) };
}

impl GuideState {
    fn step_content(step: usize) -> (&'static str, &'static str, &'static str) {
        match step {
            0 => (
                "1. Drag a file, then tap Shift",
                "Start dragging one or more files in File Explorer or on the desktop and keep holding. Tap Shift once to open the AetherDrop wheel around your pointer.",
                "Tip: Keep holding the mouse button after tapping Shift.",
            ),
            1 => (
                "2. Let go on what you want",
                "Move onto any slice (JPG, WebP, PDF, Compress, Zip…) and release. The result appears right next to the original — your original file is never changed.",
                "Let go on the centre or press Esc anytime to cancel.",
            ),
            2 => (
                "3. Tap Shift again for more modes",
                "Each tap switches between Convert, Tools, and Actions. Options with dots (• • •) expand into more choices when you rest on them briefly.",
                "Rest on the centre hub to return from a sub-group.",
            ),
            3 => (
                "4. No dragging? Use the keyboard or right-click",
                "Copy a file or link and press Ctrl + Alt + Space to open the wheel in click mode, or right-click any file in File Explorer and choose AetherDrop.",
                "Every finished conversion offers an Undo button on the notification.",
            ),
            _ => (
                "5. Ready to try it right now!",
                "This window stays out of the way — try dragging any photo, video, or PDF from File Explorer right now, tap Shift, and watch AetherDrop work.",
                "Open Settings anytime from the tray icon to customize theme, language, and wheel size.",
            ),
        }
    }

    fn render(&mut self, hdc: windows::Win32::Graphics::Gdi::HDC, px_w: i32, px_h: i32) {
        self.width = (px_w as f32 / self.scale).max(420.0);
        self.height = (px_h as f32 / self.scale).max(360.0);
        self.hits.clear();

        let s = self.scale;
        let w = self.width;
        let h = self.height;
        let pal = self.palette;
        let pad = if w < 520.0 { 18.0 } else { 32.0 };
        let footer_h = 64.0;
        let foot_y = h - footer_h;

        let card_w = (w - pad * 2.0).max(260.0);

        let (title_k, body_k, tip_k) = Self::step_content(self.step);
        let title = Loc::t(title_k);
        let body = Loc::t(body_k);
        let tip = Loc::t(tip_k);
        let t_back = Loc::t("Back");
        let next_label = if self.step + 1 >= TOTAL_STEPS {
            Loc::t("Done")
        } else {
            Loc::t("Next")
        };

        let body_h = self
            .renderer
            .measure_text_height(&body, 13.5, D2dRenderer::text_regular(), card_w)
            .clamp(42.0, 92.0);
        let tip_h = self
            .renderer
            .measure_text_height(&tip, 12.0, D2dRenderer::text_regular(), (card_w - 24.0).max(120.0))
            .max(18.0);
        let tip_pill_h = (tip_h + 12.0).max(30.0);
        let below_stage_h = 20.0 + 34.0 + body_h + 10.0 + tip_pill_h + 16.0;
        let stage_h = ((foot_y - 24.0 - below_stage_h).clamp(115.0, 240.0)).round();
        let stage_rect = UiRect::new(pad, 24.0, card_w, stage_h);

        let next_w = self.renderer.measure_button_width(&next_label, true, 88.0, 180.0);
        let back_w = self.renderer.measure_button_width(&t_back, false, 84.0, 170.0);
        let next_btn = UiRect::new(w - pad - next_w, foot_y + 16.0, next_w, 32.0);
        let back_btn = UiRect::new(next_btn.x - 10.0 - back_w, foot_y + 16.0, back_w, 32.0);

        // Step indicator dots on the left of the footer
        let mut dot_rects = Vec::with_capacity(TOTAL_STEPS);
        for i in 0..TOTAL_STEPS {
            let dr = UiRect::new(pad + i as f32 * 22.0, foot_y + 22.0, 16.0, 20.0);
            self.hits.push((GuideHit::StepDot(i), dr));
            dot_rects.push((i, dr));
        }
        if self.step > 0 {
            self.hits.push((GuideHit::Back, back_btn));
        }
        self.hits.push((GuideHit::NextOrDone, next_btn));

        let hovered = self.hovered;
        let step = self.step;

        self.renderer.paint_to_hdc(hdc, px_w, px_h, |r| {
            r.clear(pal.surface_base);

            // Visual illustration stage card
            r.draw_card(stage_rect, &pal, s);
            draw_step_illustration(r, stage_rect, step, &pal, s);

            // Title, body & tip below stage
            let ty = stage_rect.y + stage_rect.h + 20.0;
            r.draw_text(
                UiRect::new(pad, ty, card_w, 28.0),
                &title,
                19.0,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_text(
                UiRect::new(pad, ty + 34.0, card_w, body_h + 6.0),
                &body,
                13.5,
                D2dRenderer::text_regular(),
                pal.text_secondary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_top(),
                true,
                s,
            );

            let tip_y = (ty + 34.0 + body_h + 10.0).min(foot_y - tip_pill_h - 10.0);
            let tip_pill = UiRect::new(pad, tip_y, card_w, tip_pill_h);
            r.fill_round(tip_pill, 6.0, subtle_fill(&pal), s);
            r.draw_text(
                UiRect::new(tip_pill.x + 12.0, tip_pill.y + 4.0, tip_pill.w - 24.0, tip_pill.h - 8.0),
                &tip,
                12.0,
                D2dRenderer::text_regular(),
                tertiary_text(&pal),
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                true,
                s,
            );

            // Footer
            r.fill_rect(UiRect::new(0.0, foot_y, w, footer_h), pal.surface, s);
            r.draw_line(0.0, foot_y, w, foot_y, pal.stroke, 1.0, s);

            for (i, dr) in &dot_rects {
                let active = *i == step;
                let cx = dr.x + 8.0;
                let cy = dr.y + 10.0;
                let rad = if active { 5.0 } else { 3.5 };
                let col = if active { pal.accent } else { pal.stroke };
                r.fill_circle(cx, cy, rad, col, s);
            }

            if step > 0 {
                r.draw_button(
                    back_btn,
                    &t_back,
                    false,
                    hovered == GuideHit::Back,
                    true,
                    &pal,
                    s,
                );
            }
            r.draw_button(
                next_btn,
                &next_label,
                true,
                hovered == GuideHit::NextOrDone,
                true,
                &pal,
                s,
            );
        });
    }

    fn hit_test(&self, px: f32, py: f32) -> GuideHit {
        for &(hit, rect) in self.hits.iter().rev() {
            if rect.contains(px, py) {
                return hit;
            }
        }
        GuideHit::None
    }
}

fn draw_step_illustration(r: &D2dRenderer, stage: UiRect, step: usize, pal: &ThemePalette, s: f32) {
    let cx = stage.x + stage.w * 0.5;
    let cy = stage.y + stage.h * 0.5;

    match step {
        0 => {
            // File card -> + -> Shift keycap -> Wheel preview
            let file_card = UiRect::new(cx - 170.0, cy - 30.0, 96.0, 60.0);
            r.fill_round(file_card, 8.0, subtle_fill(pal), s);
            r.stroke_round(file_card, 8.0, pal.stroke, 1.0, s);
            r.draw_glyph(UiRect::new(file_card.x, file_card.y + 6.0, 96.0, 26.0), "\u{EB9F}", 20.0, pal.text_primary, s);
            r.draw_text(UiRect::new(file_card.x, file_card.y + 34.0, 96.0, 20.0), "photo.png", 11.5, D2dRenderer::text_semibold(), pal.text_secondary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);

            r.draw_text(UiRect::new(cx - 64.0, cy - 14.0, 28.0, 28.0), "+", 18.0, D2dRenderer::text_semibold(), pal.text_secondary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);

            let key = UiRect::new(cx - 26.0, cy - 22.0, 74.0, 44.0);
            r.fill_round(key, 8.0, pal.accent, s);
            r.draw_text(key, "Shift", 14.0, D2dRenderer::text_semibold(), pal.on_accent, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);

            r.draw_text(UiRect::new(cx + 58.0, cy - 14.0, 28.0, 28.0), "→", 18.0, D2dRenderer::text_semibold(), pal.text_secondary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);

            r.fill_circle(cx + 128.0, cy, 42.0, subtle_fill(pal), s);
            r.fill_circle(cx + 128.0, cy, 18.0, pal.surface, s);
        }
        1 => {
            // Wheel with active JPG pill + result file
            r.fill_circle(cx - 72.0, cy, 52.0, subtle_fill(pal), s);
            let pill = UiRect::new(cx - 96.0, cy - 46.0, 48.0, 22.0);
            r.fill_round(pill, 6.0, pal.accent, s);
            r.draw_text(pill, "JPG", 11.5, D2dRenderer::text_semibold(), pal.on_accent, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);
            r.fill_circle(cx - 72.0, cy, 20.0, pal.surface, s);

            r.draw_text(UiRect::new(cx - 8.0, cy - 14.0, 32.0, 28.0), "→", 20.0, D2dRenderer::text_semibold(), pal.text_secondary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);

            let safe_label = format!("✓ {}", Loc::t("Original safe"));
            let safe_w = r.measure_text_width(&safe_label, 11.0, D2dRenderer::text_regular());
            let out_w = (safe_w + 24.0).clamp(118.0, (stage.w * 0.44).max(118.0));
            let out_card = UiRect::new(cx + 32.0, cy - 30.0, out_w, 60.0);
            r.fill_round(out_card, 8.0, subtle_fill(pal), s);
            r.stroke_round(out_card, 8.0, pal.success, 1.5, s);
            r.draw_text(UiRect::new(out_card.x, out_card.y + 10.0, out_card.w, 20.0), "photo.jpg", 12.5, D2dRenderer::text_semibold(), pal.text_primary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);
            r.draw_text(UiRect::new(out_card.x, out_card.y + 32.0, out_card.w, 18.0), &safe_label, 11.0, D2dRenderer::text_regular(), pal.success, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);
        }
        2 => {
            // Three mode cards: Convert / Tools / Actions
            let modes = ["Convert", "Tools", "Actions"];
            let translated: Vec<String> = modes.iter().map(|m| Loc::t(m)).collect();
            let max_label_w = translated
                .iter()
                .map(|m| r.measure_text_width(m, 13.0, D2dRenderer::text_semibold()))
                .fold(0.0f32, f32::max);
            let gap = 14.0;
            let max_mw = ((stage.w - 32.0 - gap * 2.0) / 3.0).max(80.0);
            let mw = (max_label_w + 28.0).clamp(104.0, max_mw);
            let start_x = cx - (mw * 3.0 + gap * 2.0) * 0.5;
            for (i, tm) in translated.iter().enumerate() {
                let mr = UiRect::new(start_x + i as f32 * (mw + gap), cy - 30.0, mw, 60.0);
                let fill = if i == 1 { pal.accent } else { subtle_fill(pal) };
                let fg = if i == 1 { pal.on_accent } else { pal.text_primary };
                r.fill_round(mr, 8.0, fill, s);
                r.draw_text(mr, tm, 13.0, D2dRenderer::text_semibold(), fg, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);
            }
        }
        3 => {
            // Keycap badges Ctrl + Alt + Space
            let keys = ["Ctrl", "Alt", "Space"];
            let widths = [58.0, 52.0, 84.0];
            let total = 58.0 + 52.0 + 84.0 + 36.0;
            let mut kx = cx - total * 0.5;
            for (i, (&k, &kw)) in keys.iter().zip(widths.iter()).enumerate() {
                let kr = UiRect::new(kx, cy - 22.0, kw, 44.0);
                r.fill_round(kr, 8.0, subtle_fill(pal), s);
                r.stroke_round(kr, 8.0, pal.stroke, 1.2, s);
                r.draw_text(kr, k, 13.5, D2dRenderer::text_semibold(), pal.text_primary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);
                kx += kw;
                if i < 2 {
                    r.draw_text(UiRect::new(kx, cy - 12.0, 18.0, 24.0), "+", 14.0, D2dRenderer::text_semibold(), pal.text_secondary, D2dRenderer::align_center(), D2dRenderer::valign_center(), false, s);
                    kx += 18.0;
                }
            }
        }
        _ => {
            // Large stylized AetherDrop vortex emblem
            r.draw_brand_emblem(cx, cy, 46.0, s);
        }
    }
}

/// Opens the modern, responsive Guide window non-blocking on its own UI thread.
pub fn open_guide_async(theme: AppTheme, use_windows_accent: bool) {
    let existing = OPEN_GUIDE_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        unsafe {
            let hwnd = HWND(existing as *mut core::ffi::c_void);
            if IsWindow(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                return;
            }
        }
        OPEN_GUIDE_HWND.store(0, Ordering::SeqCst);
    }

    thread::Builder::new()
        .name("aetherdrop-guide".into())
        .spawn(move || unsafe {
            let Ok(hinst) = GetModuleHandleW(None) else {
                return;
            };
            let cls = w!("AetherDrop.ModernGuideClass");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(guide_wnd_proc),
                hInstance: hinst.into(),
                hIcon: load_app_icon(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: cls,
                ..Default::default()
            };
            let _ = RegisterClassW(&wc);

            let mon = MonitorInfo::primary();
            let scale = mon.scale;
            let win_w = (660.0 * scale).round() as i32;
            let win_h = (520.0 * scale).round() as i32;
            let x = mon.work_area.left + (mon.work_area.width() - win_w) / 2;
            let y = mon.work_area.top + (mon.work_area.height() - win_h) / 2;

            let title = Loc::t("How to use AetherDrop");
            let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
            let Ok(hwnd) = CreateWindowExW(
                WS_EX_APPWINDOW,
                cls,
                PCWSTR(w_title.as_ptr()),
                WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME | WS_VISIBLE,
                x,
                y,
                win_w,
                win_h,
                None,
                None,
                hinst,
                None,
            ) else {
                return;
            };
            OPEN_GUIDE_HWND.store(hwnd.0 as usize, Ordering::SeqCst);

            let sys = WindowsTheme::query();
            let palette = ThemePalette::resolve(theme, sys, use_windows_accent);
            WindowsTheme::apply_window_backdrop(hwnd, palette.is_dark, false);

            let Ok(renderer) = D2dRenderer::new() else {
                OPEN_GUIDE_HWND.store(0, Ordering::SeqCst);
                let _ = DestroyWindow(hwnd);
                return;
            };

            GUIDE_WIN.with(|c| {
                *c.borrow_mut() = Some(GuideState {
                    renderer,
                    palette,
                    scale,
                    width: 660.0,
                    height: 520.0,
                    step: 0,
                    hovered: GuideHit::None,
                    hits: Vec::new(),
                    done: false,
                });
            });

            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            let _ = InvalidateRect(hwnd, None, false);

            let mut msg = MSG::default();
            loop {
                let done = GUIDE_WIN.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true));
                if done {
                    break;
                }
                if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            OPEN_GUIDE_HWND.store(0, Ordering::SeqCst);
            GUIDE_WIN.with(|c| {
                let _ = c.borrow_mut().take();
            });
        })
        .ok();
}

unsafe extern "system" fn guide_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let scale = GUIDE_WIN
                .with(|c| c.borrow().as_ref().map(|s| s.scale).unwrap_or(1.0));
            mmi.ptMinTrackSize = POINT {
                x: (460.0 * scale).round() as i32,
                y: (390.0 * scale).round() as i32,
            };
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            GUIDE_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.render(hdc, rc.right - rc.left, rc.bottom - rc.top);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_SIZE => {
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut changed = false;
            GUIDE_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let hit = st.hit_test(lx / st.scale, ly / st.scale);
                    if st.hovered != hit {
                        st.hovered = hit;
                        changed = true;
                    }
                }
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut close = false;
            GUIDE_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    match st.hit_test(lx / st.scale, ly / st.scale) {
                        GuideHit::Back => {
                            st.step = st.step.saturating_sub(1);
                        }
                        GuideHit::NextOrDone => {
                            if st.step + 1 >= TOTAL_STEPS {
                                st.done = true;
                                close = true;
                            } else {
                                st.step += 1;
                            }
                        }
                        GuideHit::StepDot(i) => {
                            st.step = i.min(TOTAL_STEPS - 1);
                        }
                        GuideHit::None => {}
                    }
                }
            });
            if close {
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            GUIDE_WIN.with(|c| {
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
