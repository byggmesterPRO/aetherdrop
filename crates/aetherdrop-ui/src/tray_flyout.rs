//! Modern Direct2D + DirectWrite TrayFlyout popup matching AetherDrop's dark/light theme:
//! 268px per-pixel transparent rounded card with soft shadow, live status header dot,
//! Fluent icons on every action row, hover pill highlight, Esc/focus-loss dismiss,
//! and natural `IDC_ARROW`/`IDC_HAND` cursors.

use std::cell::RefCell;

use aetherdrop_core::Loc;
use aetherdrop_infrastructure::AppTheme;
use aetherdrop_windows::{MonitorInfo, WindowsTheme};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, LoadCursorW,
    RegisterClassW, SetCursor, SetForegroundWindow, ShowWindow, TranslateMessage, CS_HREDRAW,
    CS_VREDRAW, HCURSOR, IDC_ARROW, IDC_HAND, MSG, SW_SHOW, WA_INACTIVE, WM_ACTIVATE, WM_KEYDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_SETCURSOR, WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

use crate::d2d_ui::{hover_fill, D2dRenderer, UiRect};
use crate::surfaces::TrayCommand;
use crate::tokens::{ColorRgba, ThemePalette};

const MIN_POPUP_W: f32 = 276.0;
const MAX_POPUP_W: f32 = 396.0;
const CARD_M: f32 = 14.0;
const HEADER_H: f32 = 54.0;
const ROW_H: f32 = 34.0;
const SEP_H: f32 = 11.0;

struct MenuRow {
    cmd: TrayCommand,
    glyph: &'static str,
    label: String,
    rect: UiRect,
    danger: bool,
}

struct FlyoutState {
    hwnd: HWND,
    renderer: D2dRenderer,
    palette: ThemePalette,
    scale: f32,
    win_x: i32,
    win_y: i32,
    win_w: i32,
    win_h: i32,
    logical_w: f32,
    logical_h: f32,
    status_label: String,
    status_color: ColorRgba,
    rows: Vec<MenuRow>,
    separators_y: Vec<f32>,
    hovered: Option<usize>,
    cursor_arrow: HCURSOR,
    cursor_hand: HCURSOR,
    chosen: Option<TrayCommand>,
    done: bool,
}

thread_local! {
    static FLYOUT: RefCell<Option<FlyoutState>> = const { RefCell::new(None) };
}

impl FlyoutState {
    fn render(&self) {
        let s = self.scale;
        let pal = &self.palette;
        let card = UiRect::new(
            CARD_M,
            CARD_M,
            self.logical_w - CARD_M * 2.0,
            self.logical_h - CARD_M * 2.0,
        );

        self.renderer.paint_layered(
            self.hwnd,
            self.win_x,
            self.win_y,
            self.win_w,
            self.win_h,
            1.0,
            |r| {
                // Soft layered drop shadow
                for (expand, dy, a) in [(6.0, 6.0, 0.08), (3.0, 3.0, 0.14)] {
                    let sh = UiRect::new(
                        card.x - expand * 0.5,
                        card.y + dy - expand * 0.25,
                        card.w + expand,
                        card.h + expand * 0.5,
                    );
                    r.fill_round(
                        sh,
                        12.0,
                        ColorRgba {
                            r: 0.0,
                            g: 0.0,
                            b: 0.0,
                            a: if pal.is_dark { a * 2.2 } else { a },
                        },
                        s,
                    );
                }

                // Main rounded Surface card + 1px Stroke
                r.fill_round(card, 10.0, pal.surface, s);
                r.stroke_round(card, 10.0, pal.stroke, 1.0, s);

                // Header: AetherDrop vortex emblem + title + live status dot & text
                r.draw_brand_emblem(card.x + 26.0, card.y + 27.0, 12.0, s);
                r.draw_text(
                    UiRect::new(card.x + 46.0, card.y + 10.0, card.w - 60.0, 18.0),
                    "AetherDrop",
                    13.5,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.fill_circle(card.x + 50.0, card.y + 36.0, 3.5, self.status_color, s);
                r.draw_text(
                    UiRect::new(card.x + 60.0, card.y + 27.0, card.w - 72.0, 18.0),
                    &self.status_label,
                    11.5,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );

                // Separators
                for &sy in &self.separators_y {
                    r.draw_line(
                        card.x + 12.0,
                        sy,
                        card.x + card.w - 12.0,
                        sy,
                        pal.stroke,
                        1.0,
                        s,
                    );
                }

                // Action rows
                for (idx, row) in self.rows.iter().enumerate() {
                    let is_hov = self.hovered == Some(idx);
                    if is_hov {
                        r.fill_round(row.rect, 6.0, hover_fill(pal), s);
                    }
                    let fg = if row.danger && is_hov {
                        pal.danger
                    } else {
                        pal.text_primary
                    };
                    let icon_fg = if row.danger && is_hov {
                        pal.danger
                    } else {
                        pal.text_secondary
                    };
                    r.draw_glyph(
                        UiRect::new(row.rect.x + 8.0, row.rect.y, 22.0, row.rect.h),
                        row.glyph,
                        14.0,
                        icon_fg,
                        s,
                    );
                    r.draw_text(
                        UiRect::new(
                            row.rect.x + 36.0,
                            row.rect.y,
                            row.rect.w - 44.0,
                            row.rect.h,
                        ),
                        &row.label,
                        13.0,
                        D2dRenderer::text_regular(),
                        fg,
                        D2dRenderer::align_left(),
                        D2dRenderer::valign_center(),
                        false,
                        s,
                    );
                }
            },
        );
    }

    fn hit_test(&self, px: f32, py: f32) -> Option<usize> {
        self.rows.iter().position(|r| r.rect.contains(px, py))
    }
}

/// Shows the modern Direct2D Dark/Light TrayFlyout anchored near the cursor.
pub fn show_modern_tray_flyout(
    paused: bool,
    sleeping: bool,
    theme: AppTheme,
    use_windows_accent: bool,
) -> Option<TrayCommand> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cursor_arrow = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let cursor_hand = LoadCursorW(None, IDC_HAND).unwrap_or_default();

        let cls = w!("AetherDrop.ModernTrayFlyoutClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(flyout_wnd_proc),
            hInstance: hinst.into(),
            hCursor: cursor_arrow,
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let renderer = D2dRenderer::new().ok()?;
        let sys = WindowsTheme::query();
        let palette = ThemePalette::resolve(theme, sys, use_windows_accent);

        let (cx, cy) = MonitorInfo::cursor_position();
        let mon = MonitorInfo::at_point(cx, cy);
        let scale = mon.scale;

        let (status_key, status_color) = if paused {
            ("Paused", palette.warning)
        } else if sleeping {
            ("Sleeping", palette.text_secondary)
        } else {
            ("Ready", palette.success)
        };
        let status_label = Loc::t(status_key);

        // Measure all translated labels so the flyout dynamically expands for any language
        let pause_key = if paused {
            "Resume AetherDrop"
        } else {
            "Pause AetherDrop"
        };
        let row_specs: &[(Option<TrayCommand>, &'static str, &str, bool)] = &[
            (Some(TrayCommand::TogglePause), if paused { "\u{E768}" } else { "\u{E769}" }, pause_key, false),
            (Some(TrayCommand::OpenSettings), "\u{E713}", "Settings…", false),
            (Some(TrayCommand::OpenShelf), "\u{E8F1}", "Floating shelf", false),
            (Some(TrayCommand::OpenGuide), "\u{E897}", "How to use AetherDrop", false),
            (None, "", "", false),
            (Some(TrayCommand::OpenAbout), "\u{E946}", "About AetherDrop", false),
            (Some(TrayCommand::Quit), "\u{E7E8}", "Quit AetherDrop", true),
        ];
        let mut max_row_w = renderer.measure_text_width(&status_label, 11.5, D2dRenderer::text_regular()) + 16.0;
        for (cmd, _, key, _) in row_specs {
            if cmd.is_some() {
                let lbl = Loc::t(key);
                let tw = renderer.measure_text_width(&lbl, 13.0, D2dRenderer::text_regular());
                if tw > max_row_w {
                    max_row_w = tw;
                }
            }
        }
        let logical_w = (max_row_w + CARD_M * 2.0 + 78.0).clamp(MIN_POPUP_W, MAX_POPUP_W);

        // Build rows & separators layout
        let mut y = CARD_M + HEADER_H;
        let mut separators_y = vec![y + SEP_H * 0.5];
        y += SEP_H;

        let row_x = CARD_M + 8.0;
        let row_w = logical_w - CARD_M * 2.0 - 16.0;
        let mut rows = Vec::new();
        for &(cmd_opt, glyph, key, danger) in row_specs {
            if let Some(cmd) = cmd_opt {
                rows.push(MenuRow {
                    cmd,
                    glyph,
                    label: Loc::t(key),
                    rect: UiRect::new(row_x, y, row_w, ROW_H),
                    danger,
                });
                y += ROW_H + 2.0;
            } else {
                separators_y.push(y + SEP_H * 0.5);
                y += SEP_H;
            }
        }

        let logical_h = y + 8.0 + CARD_M;
        let win_w = (logical_w * scale).round() as i32;
        let win_h = (logical_h * scale).round() as i32;

        // Anchor cleanly above/left of tray click, clamped inside monitor work area
        let pad = (4.0 * scale).round() as i32;
        let min_x = mon.work_area.left + pad;
        let min_y = mon.work_area.top + pad;
        let max_x = (mon.work_area.right - win_w - pad).max(min_x);
        let max_y = (mon.work_area.bottom - win_h - pad).max(min_y);
        let win_x = (cx - win_w / 2).clamp(min_x, max_x);
        let win_y = (cy - win_h + (CARD_M * scale) as i32).clamp(min_y, max_y);

        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            cls,
            w!("AetherDrop Menu"),
            WS_POPUP,
            win_x,
            win_y,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;

        let state = FlyoutState {
            hwnd,
            renderer,
            palette,
            scale,
            win_x,
            win_y,
            win_w,
            win_h,
            logical_w,
            logical_h,
            status_label,
            status_color,
            rows,
            separators_y,
            hovered: None,
            cursor_arrow,
            cursor_hand,
            chosen: None,
            done: false,
        };
        state.render();

        FLYOUT.with(|c| *c.borrow_mut() = Some(state));

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        loop {
            let done = FLYOUT.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true));
            if done {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        FLYOUT.with(|c| c.borrow_mut().take().and_then(|s| s.chosen))
    }
}

unsafe extern "system" fn flyout_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_SETCURSOR => {
            FLYOUT.with(|c| {
                if let Some(ref st) = *c.borrow() {
                    SetCursor(if st.hovered.is_some() {
                        st.cursor_hand
                    } else {
                        st.cursor_arrow
                    });
                }
            });
            return LRESULT(1);
        }
        WM_ACTIVATE => {
            if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                FLYOUT.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            if wparam.0 as u16 == VK_ESCAPE.0 {
                FLYOUT.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        st.done = true;
                    }
                });
                let _ = DestroyWindow(hwnd);
                return LRESULT(0);
            }
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            FLYOUT.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let hit = st.hit_test(lx / st.scale, ly / st.scale);
                    if st.hovered != hit {
                        st.hovered = hit;
                        st.render();
                    }
                }
            });
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            FLYOUT.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    if let Some(idx) = st.hit_test(lx / st.scale, ly / st.scale) {
                        st.chosen = Some(st.rows[idx].cmd);
                    }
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
