//! Modern Direct2D + DirectWrite File Info & Metadata window faithfully matching
//! AetherDrop's `MetadataWindow.xaml`: pinned header with file-kind tile, rounded Facts card,
//! Remove Location & Remove Metadata pill toggle cards, collapsible ExifTool tags viewer,
//! and pinned footer with "Your original stays as it is" hint.

use std::cell::RefCell;

use crossbeam_channel::Receiver;
use aetherdrop_core::{Loc, MetadataEdit};
use aetherdrop_infrastructure::AppTheme;
use aetherdrop_windows::{load_app_icon, MonitorInfo, WindowsTheme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    KillTimer, LoadCursorW, RegisterClassW, SetForegroundWindow, SetTimer, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MINMAXINFO, MSG, SW_SHOW, WM_CLOSE,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_SIZE,
    WM_TIMER, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU,
    WS_THICKFRAME, WS_VISIBLE,
};

use crate::d2d_ui::{subtle_fill, tertiary_text, D2dRenderer, UiRect};
use crate::dialogs::FileInfoAction;
use crate::tokens::ThemePalette;

const TIMER_POLL_PROGRESS: usize = 41;

/// Incremental updates streamed from the background analysis thread into `FileInfoWindow`.
#[derive(Debug, Clone)]
pub enum InfoProgressEvent {
    Status {
        progress: f32,
        label: String,
    },
    MediaOrMediaFacts {
        summary: String,
        kind_glyph: &'static str,
        facts: Vec<(String, String)>,
    },
    AddFact(String, String),
    ExifTags(Vec<(String, String, String)>),
    Finished {
        raw_report: String,
    },
}

/// Structured metadata & file facts displayed in `FileInfoWindow`.
#[derive(Debug, Clone)]
pub struct FileInfoModel {
    pub file_name: String,
    pub summary: String,
    pub kind_glyph: &'static str,
    pub facts: Vec<(String, String)>,
    pub can_strip: bool,
    pub can_strip_location: bool,
    pub is_video: bool,
    pub exif_tags: Vec<(String, String, String)>,
    pub raw_report: String,
    pub theme: AppTheme,
    pub use_windows_accent: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum InfoHit {
    None,
    ToggleLocation,
    ToggleStripAll,
    ExifToggle,
    ExifCopy,
    FooterShow,
    FooterCancel,
    FooterSave,
}

struct InfoWindowState {
    renderer: D2dRenderer,
    palette: ThemePalette,
    scale: f32,
    width: f32,
    height: f32,
    model: FileInfoModel,
    loading: bool,
    progress: f32,
    display_progress: f32,
    status_label: String,
    rx: Option<Receiver<InfoProgressEvent>>,
    remove_location: bool,
    strip_all: bool,
    exif_expanded: bool,
    scroll_y: f32,
    max_scroll: f32,
    hovered: InfoHit,
    hit_rects: Vec<(InfoHit, UiRect)>,
    action: FileInfoAction,
    done: bool,
}

thread_local! {
    static INFO_WIN: RefCell<Option<InfoWindowState>> = const { RefCell::new(None) };
}

impl InfoWindowState {
    const HEADER_H: f32 = 76.0;
    const FOOTER_H: f32 = 64.0;

    fn poll_events(&mut self) -> bool {
        let mut dirty = false;
        if let Some(ref rx) = self.rx {
            while let Ok(ev) = rx.try_recv() {
                dirty = true;
                match ev {
                    InfoProgressEvent::Status { progress, label } => {
                        self.progress = progress.clamp(0.0, 1.0);
                        self.status_label = label;
                    }
                    InfoProgressEvent::MediaOrMediaFacts {
                        summary,
                        kind_glyph,
                        facts,
                    } => {
                        if !summary.is_empty() {
                            self.model.summary = summary;
                        }
                        self.model.kind_glyph = kind_glyph;
                        self.model.facts.extend(facts);
                    }
                    InfoProgressEvent::AddFact(k, v) => {
                        self.model.facts.push((k, v));
                    }
                    InfoProgressEvent::ExifTags(tags) => {
                        self.model.exif_tags = tags;
                    }
                    InfoProgressEvent::Finished { raw_report } => {
                        self.model.raw_report = raw_report;
                        self.progress = 1.0;
                        self.display_progress = 1.0;
                        self.loading = false;
                    }
                }
            }
        }
        if self.loading {
            let diff = self.progress - self.display_progress;
            if diff.abs() > 0.004 {
                self.display_progress += diff * 0.22;
                dirty = true;
            }
        }
        dirty
    }

    fn render(&mut self, hdc: windows::Win32::Graphics::Gdi::HDC, px_w: i32, px_h: i32) {
        self.width = (px_w as f32 / self.scale).max(340.0);
        self.height = (px_h as f32 / self.scale).max(300.0);
        self.hit_rects.clear();

        let s = self.scale;
        let w = self.width;
        let h = self.height;
        let pal = self.palette;

        // Responsive margins and column widths
        let body_top = Self::HEADER_H;
        let body_bottom = h - Self::FOOTER_H;
        let pad_x = if w < 480.0 { 14.0 } else { 24.0 };
        let card_w = (w - pad_x * 2.0).max(200.0);
        let key_w = (card_w * 0.24).clamp(80.0, 140.0);
        let exif_key_w = (card_w * 0.34).clamp(110.0, 230.0);

        let mut y = body_top + 4.0 - self.scroll_y;

        let progress_rect = if self.loading {
            let r = UiRect::new(pad_x, y, card_w, 62.0);
            y += 74.0;
            Some(r)
        } else {
            None
        };

        let facts_h = 20.0 + (self.model.facts.len() as f32) * 26.0;
        let facts_rect = UiRect::new(pad_x, y, card_w, facts_h);
        y += facts_h + 12.0;

        let toggle_text_w = (card_w - 122.0).max(100.0);
        let t_loc = Loc::t("Remove location");
        let t_loc_hint = Loc::t("Leave the GPS position out of the copy.");
        let loc_rect = if self.model.can_strip_location {
            let hint_h = self.renderer.measure_text_height(
                &t_loc_hint,
                12.0,
                D2dRenderer::text_regular(),
                toggle_text_w,
            );
            let h_card = (36.0 + hint_h + 14.0).max(66.0);
            let r = UiRect::new(pad_x, y, card_w, h_card);
            y += h_card + 10.0;
            Some(r)
        } else {
            None
        };

        let t_meta = Loc::t("Remove all metadata");
        let t_meta_hint = Loc::t(if self.model.is_video {
            "Strip title, camera, GPS, chapters and tags without re-encoding."
        } else {
            "Strip EXIF, XMP, IPTC, comments and tags from the copy."
        });
        let strip_rect = if self.model.can_strip {
            let hint_h = self.renderer.measure_text_height(
                &t_meta_hint,
                12.0,
                D2dRenderer::text_regular(),
                toggle_text_w,
            );
            let h_card = (36.0 + hint_h + 14.0).max(66.0);
            let r = UiRect::new(pad_x, y, card_w, h_card);
            y += h_card + 10.0;
            Some(r)
        } else {
            None
        };

        let has_exif = !self.model.exif_tags.is_empty();
        let exif_section_y = y + 8.0;
        let exif_card_y = exif_section_y + 24.0;
        let exif_rows_h = if self.exif_expanded {
            16.0 + (self.model.exif_tags.len().min(120) as f32) * 22.0
        } else {
            0.0
        };
        let exif_card_h = 68.0 + exif_rows_h;
        let exif_rect = if has_exif {
            y = exif_card_y + exif_card_h + 24.0;
            Some(UiRect::new(pad_x, exif_card_y, card_w, exif_card_h))
        } else {
            y += 16.0;
            None
        };

        let content_total_h = (y + self.scroll_y) - body_top;
        let viewport_h = (body_bottom - body_top).max(1.0);
        self.max_scroll = (content_total_h - viewport_h).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);

        // Pre-compute localized button labels & exact DirectWrite widths
        let t_exif_copy = Loc::t("Copy");
        let t_exif_toggle = Loc::t(if self.exif_expanded {
            "Hide tags"
        } else {
            "View tags"
        });
        let exif_toggle_w = self
            .renderer
            .measure_button_width(&t_exif_toggle, false, 84.0, (card_w * 0.34).max(110.0));
        let exif_copy_w = self
            .renderer
            .measure_button_width(&t_exif_copy, false, 64.0, (card_w * 0.24).max(90.0));
        let exif_btns = exif_rect.map(|r| {
            let toggle_btn = UiRect::new(r.x + r.w - exif_toggle_w - 16.0, r.y + 18.0, exif_toggle_w, 32.0);
            let copy_btn = UiRect::new(toggle_btn.x - exif_copy_w - 8.0, r.y + 18.0, exif_copy_w, 32.0);
            (copy_btn, toggle_btn)
        });

        // Register clipped interactive rects inside viewport (never overlapping header or footer)
        let mut push_clipped = |hit: InfoHit, rect: UiRect| {
            let top = rect.y.max(body_top);
            let bottom = (rect.y + rect.h).min(body_bottom);
            if bottom > top {
                self.hit_rects
                    .push((hit, UiRect::new(rect.x, top, rect.w, bottom - top)));
            }
        };
        if let Some(r) = loc_rect {
            push_clipped(InfoHit::ToggleLocation, r);
        }
        if let Some(r) = strip_rect {
            push_clipped(InfoHit::ToggleStripAll, r);
        }
        if let Some((copy_btn, toggle_btn)) = exif_btns {
            push_clipped(InfoHit::ExifToggle, toggle_btn);
            push_clipped(InfoHit::ExifCopy, copy_btn);
        }

        // Footer button rects pushed LAST so they always take priority (measured right-to-left)
        let foot_y = h - Self::FOOTER_H;
        let t_show = Loc::t("Show in folder");
        let t_close = Loc::t("Close");
        let will_save = self.remove_location || self.strip_all;
        let t_primary = Loc::t(if will_save { "Save copy" } else { "Copy info" });
        let save_w = self.renderer.measure_button_width(&t_primary, true, 92.0, 200.0);
        let cancel_w = self.renderer.measure_button_width(&t_close, false, 78.0, 160.0);
        let show_w = self.renderer.measure_button_width(&t_show, false, 100.0, 210.0);
        let save_btn = UiRect::new(w - pad_x - save_w, foot_y + 16.0, save_w, 32.0);
        let cancel_btn = UiRect::new(save_btn.x - 8.0 - cancel_w, foot_y + 16.0, cancel_w, 32.0);
        let show_btn = UiRect::new(cancel_btn.x - 8.0 - show_w, foot_y + 16.0, show_w, 32.0);
        self.hit_rects.push((InfoHit::FooterShow, show_btn));
        self.hit_rects.push((InfoHit::FooterCancel, cancel_btn));
        self.hit_rects.push((InfoHit::FooterSave, save_btn));

        let hovered = self.hovered;
        let remove_location = self.remove_location;
        let strip_all = self.strip_all;
        let exif_expanded = self.exif_expanded;
        let disp_progress = self.display_progress;
        let status_label = self.status_label.as_str();
        let model = &self.model;

        self.renderer.paint_to_hdc(hdc, px_w, px_h, |r| {
            r.clear(pal.surface_base);

            // --- Scrollable body ---
            // 0. Live Analysis Progress Card (shown while loading)
            if let Some(pr) = progress_rect {
                r.draw_card(pr, &pal, s);
                let pct = (disp_progress * 100.0).round() as u32;
                let pct_str = format!("{pct}%");
                let t_status = Loc::t(status_label);
                r.draw_text(
                    UiRect::new(pr.x + 16.0, pr.y + 12.0, pr.w - 86.0, 20.0),
                    &t_status,
                    13.0,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(pr.x + pr.w - 64.0, pr.y + 12.0, 48.0, 20.0),
                    &pct_str,
                    12.5,
                    D2dRenderer::text_semibold(),
                    pal.text_secondary,
                    D2dRenderer::align_center(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                let bar_w = pr.w - 32.0;
                let track = UiRect::new(pr.x + 16.0, pr.y + 40.0, bar_w, 6.0);
                r.fill_round(track, 3.0, subtle_fill(&pal), s);
                let fill_w = (bar_w * disp_progress.clamp(0.04, 1.0)).max(8.0);
                let fill = UiRect::new(pr.x + 16.0, pr.y + 40.0, fill_w, 6.0);
                r.fill_round(fill, 3.0, pal.accent, s);
            }

            // 1. Facts Card
            r.draw_card(facts_rect, &pal, s);
            for (idx, (k, v)) in model.facts.iter().enumerate() {
                let ry = facts_rect.y + 10.0 + idx as f32 * 26.0;
                if ry + 26.0 < body_top || ry > body_bottom {
                    continue;
                }
                let tk = Loc::t(k);
                r.draw_text(
                    UiRect::new(facts_rect.x + 16.0, ry, key_w, 22.0),
                    &tk,
                    12.5,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(
                        facts_rect.x + 22.0 + key_w,
                        ry,
                        (facts_rect.w - key_w - 38.0).max(60.0),
                        22.0,
                    ),
                    v,
                    12.5,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
            }

            // 2. Remove Location Card
            if let Some(lr) = loc_rect {
                r.draw_card(lr, &pal, s);
                r.draw_glyph(
                    UiRect::new(lr.x + 14.0, lr.y + 18.0, 28.0, 30.0),
                    "\u{E707}",
                    18.0,
                    pal.text_primary,
                    s,
                );
                r.draw_text(
                    UiRect::new(lr.x + 52.0, lr.y + 12.0, toggle_text_w, 20.0),
                    &t_loc,
                    14.0,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(lr.x + 52.0, lr.y + 34.0, toggle_text_w, (lr.h - 42.0).max(20.0)),
                    &t_loc_hint,
                    12.0,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_top(),
                    true,
                    s,
                );
                let sw = UiRect::new(lr.x + lr.w - 58.0, lr.y + (lr.h - 20.0) / 2.0, 42.0, 20.0);
                r.draw_toggle(sw, remove_location, hovered == InfoHit::ToggleLocation, &pal, s);
            }

            // 3. Remove All Metadata Card
            if let Some(sr) = strip_rect {
                r.draw_card(sr, &pal, s);
                r.draw_glyph(
                    UiRect::new(sr.x + 14.0, sr.y + 18.0, 28.0, 30.0),
                    "\u{EA18}",
                    18.0,
                    pal.text_primary,
                    s,
                );
                r.draw_text(
                    UiRect::new(sr.x + 52.0, sr.y + 12.0, toggle_text_w, 20.0),
                    &t_meta,
                    14.0,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(sr.x + 52.0, sr.y + 34.0, toggle_text_w, (sr.h - 42.0).max(20.0)),
                    &t_meta_hint,
                    12.0,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_top(),
                    true,
                    s,
                );
                let sw = UiRect::new(sr.x + sr.w - 58.0, sr.y + (sr.h - 20.0) / 2.0, 42.0, 20.0);
                r.draw_toggle(sw, strip_all, hovered == InfoHit::ToggleStripAll, &pal, s);
            }

            // 4. ExifTool Metadata Section & Collapsible Card
            if let (Some(er), Some((copy_btn, toggle_btn))) = (exif_rect, exif_btns) {
                let exif_text_w = (copy_btn.x - (er.x + 52.0) - 10.0).max(80.0);
                let t_exif_title = Loc::t("ExifTool metadata");
                let count_str = model.exif_tags.len().to_string();
                let status = Loc::fmt("{0} embedded tags in this file.", &[&count_str]);
                r.draw_text(
                    UiRect::new(pad_x + 2.0, exif_section_y, 200.0, 20.0),
                    "ExifTool",
                    13.0,
                    D2dRenderer::text_semibold(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_card(er, &pal, s);
                r.draw_glyph(
                    UiRect::new(er.x + 14.0, er.y + 19.0, 28.0, 30.0),
                    "\u{E946}",
                    18.0,
                    pal.text_primary,
                    s,
                );
                r.draw_text(
                    UiRect::new(er.x + 52.0, er.y + 14.0, exif_text_w, 20.0),
                    &t_exif_title,
                    14.0,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(er.x + 52.0, er.y + 35.0, exif_text_w, 20.0),
                    &status,
                    12.0,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_button(
                    copy_btn,
                    &t_exif_copy,
                    false,
                    hovered == InfoHit::ExifCopy,
                    true,
                    &pal,
                    s,
                );
                r.draw_button(
                    toggle_btn,
                    &t_exif_toggle,
                    false,
                    hovered == InfoHit::ExifToggle,
                    true,
                    &pal,
                    s,
                );

                if exif_expanded {
                    r.draw_line(
                        er.x + 16.0,
                        er.y + 66.0,
                        er.x + er.w - 16.0,
                        er.y + 66.0,
                        pal.stroke,
                        1.0,
                        s,
                    );
                    for (idx, (grp, name, val)) in model.exif_tags.iter().take(120).enumerate() {
                        let ty = er.y + 74.0 + idx as f32 * 22.0;
                        if ty + 22.0 < body_top || ty > body_bottom {
                            continue;
                        }
                        let left_label = format!("[{grp}] {name}");
                        r.draw_text(
                            UiRect::new(er.x + 16.0, ty, exif_key_w, 20.0),
                            &left_label,
                            11.5,
                            D2dRenderer::text_regular(),
                            tertiary_text(&pal),
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_mono(
                            UiRect::new(
                                er.x + 24.0 + exif_key_w,
                                ty,
                                (er.w - exif_key_w - 40.0).max(60.0),
                                20.0,
                            ),
                            val,
                            11.5,
                            pal.text_primary,
                            s,
                        );
                    }
                }
            }

            // --- Pinned Header (drawn over scrolled content so scroll clips cleanly!) ---
            r.fill_rect(UiRect::new(0.0, 0.0, w, Self::HEADER_H), pal.surface_base, s);
            let icon_tile = UiRect::new(24.0, 16.0, 44.0, 44.0);
            r.fill_round(icon_tile, 10.0, subtle_fill(&pal), s);
            r.draw_glyph(icon_tile, model.kind_glyph, 20.0, pal.text_primary, s);
            r.draw_text(
                UiRect::new(82.0, 16.0, w - 106.0, 24.0),
                &model.file_name,
                18.0,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_text(
                UiRect::new(82.0, 42.0, w - 106.0, 20.0),
                &model.summary,
                12.5,
                D2dRenderer::text_regular(),
                pal.text_secondary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );

            // --- Pinned Footer ---
            let t_hint = Loc::t("Your original stays as it is. Changes go into a copy next to it.");
            r.fill_rect(UiRect::new(0.0, foot_y, w, Self::FOOTER_H), pal.surface, s);
            r.draw_line(0.0, foot_y, w, foot_y, pal.stroke, 1.0, s);
            let hint_avail_w = show_btn.x - pad_x - 14.0;
            if hint_avail_w >= 120.0 {
                r.draw_text(
                    UiRect::new(pad_x, foot_y + 12.0, hint_avail_w, 40.0),
                    &t_hint,
                    11.5,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    true,
                    s,
                );
            }
            r.draw_button(
                show_btn,
                &t_show,
                false,
                hovered == InfoHit::FooterShow,
                true,
                &pal,
                s,
            );
            r.draw_button(
                cancel_btn,
                &t_close,
                false,
                hovered == InfoHit::FooterCancel,
                true,
                &pal,
                s,
            );
            r.draw_button(
                save_btn,
                &t_primary,
                true,
                hovered == InfoHit::FooterSave,
                true,
                &pal,
                s,
            );
        });
    }

    fn hit_test(&self, px: f32, py: f32) -> InfoHit {
        for &(hit, rect) in self.hit_rects.iter().rev() {
            if rect.contains(px, py) {
                return hit;
            }
        }
        InfoHit::None
    }
}

/// Opens the modern Direct2D File Info & Metadata window instantly, streaming
/// analysis progress & results live from `progress_rx`.
/// Returns `(action, latest_raw_report)` so "Copy info" always copies the completed report.
pub fn open_modern_file_info(
    owner: HWND,
    model: FileInfoModel,
    progress_rx: Option<Receiver<InfoProgressEvent>>,
) -> (FileInfoAction, String) {
    unsafe {
        let fallback_report = model.raw_report.clone();
        let Ok(hinst) = GetModuleHandleW(None) else {
            return (FileInfoAction::Close, fallback_report);
        };
        let cls = w!("AetherDrop.ModernInfoWindowClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(modern_info_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mon = MonitorInfo::primary();
        let scale = mon.scale;
        let win_w = (620.0 * scale).round() as i32;
        let win_h = (640.0 * scale).round() as i32;
        let x = mon.work_area.left + (mon.work_area.width() - win_w) / 2;
        let y = mon.work_area.top + (mon.work_area.height() - win_h) / 2;

        let title = format!("AetherDrop — {} — {}", Loc::t("File Info"), model.file_name);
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
            return (FileInfoAction::Close, fallback_report);
        };

        let sys = WindowsTheme::query();
        let palette = ThemePalette::resolve(model.theme, sys, model.use_windows_accent);
        WindowsTheme::apply_window_backdrop(hwnd, palette.is_dark, false);

        let Ok(renderer) = D2dRenderer::new() else {
            let _ = DestroyWindow(hwnd);
            return (FileInfoAction::Close, fallback_report);
        };

        let is_loading = progress_rx.is_some();
        INFO_WIN.with(|c| {
            *c.borrow_mut() = Some(InfoWindowState {
                renderer,
                palette,
                scale,
                width: 620.0,
                height: 640.0,
                model,
                loading: is_loading,
                progress: if is_loading { 0.08 } else { 1.0 },
                display_progress: if is_loading { 0.05 } else { 1.0 },
                status_label: "Analyzing file…".to_string(),
                rx: progress_rx,
                remove_location: false,
                strip_all: false,
                exif_expanded: false,
                scroll_y: 0.0,
                max_scroll: 0.0,
                hovered: InfoHit::None,
                hit_rects: Vec::new(),
                action: FileInfoAction::Close,
                done: false,
            });
        });

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        if is_loading {
            SetTimer(hwnd, TIMER_POLL_PROGRESS, 30, None);
        }
        let _ = owner;

        let mut msg = MSG::default();
        loop {
            let done = INFO_WIN.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true));
            if done {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        INFO_WIN.with(|c| {
            c.borrow_mut()
                .take()
                .map(|s| (s.action, s.model.raw_report))
                .unwrap_or((FileInfoAction::Close, fallback_report))
        })
    }
}

unsafe extern "system" fn modern_info_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let scale = INFO_WIN
                .with(|c| c.borrow().as_ref().map(|s| s.scale).unwrap_or(1.0));
            mmi.ptMinTrackSize = POINT {
                x: (420.0 * scale).round() as i32,
                y: (360.0 * scale).round() as i32,
            };
            return LRESULT(0);
        }
        WM_TIMER => {
            if wparam.0 == TIMER_POLL_PROGRESS {
                let mut dirty = false;
                let mut stop_timer = false;
                INFO_WIN.with(|c| {
                    if let Some(ref mut st) = *c.borrow_mut() {
                        dirty = st.poll_events();
                        if !st.loading {
                            stop_timer = true;
                        }
                    }
                });
                if stop_timer {
                    let _ = KillTimer(hwnd, TIMER_POLL_PROGRESS);
                }
                if dirty {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            INFO_WIN.with(|c| {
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
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as f32;
            INFO_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.scroll_y = (st.scroll_y - delta * 0.45).clamp(0.0, st.max_scroll);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut changed = false;
            INFO_WIN.with(|c| {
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
            INFO_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    match st.hit_test(lx / st.scale, ly / st.scale) {
                        InfoHit::ToggleLocation => st.remove_location = !st.remove_location,
                        InfoHit::ToggleStripAll => st.strip_all = !st.strip_all,
                        InfoHit::ExifToggle => st.exif_expanded = !st.exif_expanded,
                        InfoHit::ExifCopy => {
                            st.action = FileInfoAction::CopyReport;
                            st.done = true;
                            close = true;
                        }
                        InfoHit::FooterShow => {
                            st.action = FileInfoAction::Reveal;
                            st.done = true;
                            close = true;
                        }
                        InfoHit::FooterCancel => {
                            st.action = FileInfoAction::Close;
                            st.done = true;
                            close = true;
                        }
                        InfoHit::FooterSave => {
                            if st.remove_location || st.strip_all {
                                st.action = FileInfoAction::Metadata(MetadataEdit {
                                    remove_location: st.remove_location,
                                    strip_all: st.strip_all,
                                    ..Default::default()
                                });
                            } else {
                                st.action = FileInfoAction::CopyReport;
                            }
                            st.done = true;
                            close = true;
                        }
                        InfoHit::None => {}
                    }
                }
            });
            if close {
                let _ = KillTimer(hwnd, TIMER_POLL_PROGRESS);
                let _ = DestroyWindow(hwnd);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            let _ = KillTimer(hwnd, TIMER_POLL_PROGRESS);
            INFO_WIN.with(|c| {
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
