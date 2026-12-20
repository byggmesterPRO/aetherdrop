//! Modern Direct2D + DirectWrite Fluent dialog for creating and editing custom Orbit
//! wheel elements (`.bat` scripts, console commands, or open/share with specific apps),
//! matching AetherDrop's Light/Dark/Accent Settings aesthetic and fully responsive to
//! window resizing, DPI scaling, and vertical scrolling.

use std::cell::RefCell;
use std::path::PathBuf;

use aetherdrop_core::{expand_template, CustomActionKind, CustomWheelAction, Loc, OperationMode};
use aetherdrop_infrastructure::AppTheme;
use aetherdrop_windows::{load_app_icon, MonitorInfo, WindowsTheme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreateSolidBrush, DeleteObject, EndPaint, InvalidateRect,
    RedrawWindow, SetBkColor, SetTextColor, HBRUSH, HDC, HFONT, PAINTSTRUCT, RDW_ALLCHILDREN,
    RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetActiveWindow, SetFocus};
use windows::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetClientRect, GetMessageW, GetWindowTextLengthW, GetWindowTextW, IsWindowVisible, LoadCursorW,
    RegisterClassW, SendMessageW, SetForegroundWindow, SetWindowPos, SetWindowTextW, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, EN_CHANGE, EN_KILLFOCUS, EN_SETFOCUS, ES_AUTOHSCROLL,
    HMENU, IDC_ARROW, MINMAXINFO, MSG, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOREDRAW, SWP_NOZORDER,
    SWP_SHOWWINDOW, SW_HIDE, SW_SHOW, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CLOSE, WM_COMMAND, WM_CTLCOLOREDIT,
    WM_ERASEBKGND, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL,
    WM_PAINT, WM_SETFONT, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_CHILD, WS_CLIPCHILDREN,
    WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_SYSMENU, WS_TABSTOP, WS_THICKFRAME, WS_VISIBLE,
};

use crate::d2d_ui::{hover_fill, subtle_fill, tertiary_text, D2dRenderer, UiRect};
use crate::dialogs::pick_file_dialog;
use crate::tokens::{ColorRgba, ThemePalette};

const ID_ED_NAME: usize = 3101;
const ID_ED_TARGET: usize = 3102;
const ID_ED_ARGS: usize = 3103;
const ID_ED_EXTS: usize = 3104;

const DEFAULT_CLIENT_W: f32 = 640.0;
const DEFAULT_CLIENT_H: f32 = 760.0;
const FOOTER_H: f32 = 62.0;

/// Clickable console command presets shown in the contextual guide card.
const CONSOLE_PRESETS: &[(&str, &str, &str)] = &[
    (
        "Example: Comprimir RAR",
        "Comprimir RAR",
        "rar a \"{stem}.rar\" {files}",
    ),
    (
        "Example: Hash SHA-256",
        "SHA-256",
        "certutil -hashfile {file} SHA256",
    ),
    (
        "Example: FFmpeg MP4",
        "FFmpeg MP4",
        "ffmpeg -i {file} \"{stem}_out.mp4\"",
    ),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    KindSeg(usize),
    ModeSeg(usize),
    BtnBrowse,
    ExamplePreset(usize),
    TogglePerFile,
    ToggleConsole,
    BtnCancel,
    BtnSave,
}

struct DialogLayout {
    body_bottom: f32,
    content_height: f32,
    stacked_selectors: bool,

    header_y: f32,

    card_identity: UiRect,
    name_box: UiRect,
    kind_label_y: f32,
    kind_seg: UiRect,
    mode_label_y: f32,
    mode_seg: UiRect,

    card_target: UiRect,
    target_box: UiRect,
    browse_btn: UiRect,
    args_label_y: f32,
    args_box: UiRect,
    exts_label_y: f32,
    exts_box: UiRect,

    card_guide: UiRect,
    preset_rects: Vec<UiRect>,
    preview_box: UiRect,

    card_opts: UiRect,
    row_per_file: UiRect,
    sw_per_file: UiRect,
    row_console: UiRect,
    sw_console: UiRect,

    cancel_btn: UiRect,
    save_btn: UiRect,
}

impl DialogLayout {
    fn compute(
        renderer: &D2dRenderer,
        w: f32,
        h: f32,
        scroll_y: f32,
        kind: CustomActionKind,
    ) -> Self {
        let pad = if w < 480.0 { 14.0 } else { 20.0 };
        let cw = (w - pad * 2.0).max(260.0);
        let body_bottom = (h - FOOTER_H).max(120.0);

        let kind_labels = [Loc::t("Script .bat"), Loc::t("Console"), Loc::t("App")];
        let kind_refs: Vec<&str> = kind_labels.iter().map(String::as_str).collect();
        let mode_labels = [Loc::t("Actions"), Loc::t("Tools"), Loc::t("Convert")];
        let mode_refs: Vec<&str> = mode_labels.iter().map(String::as_str).collect();
        let need_kind_w = renderer.measure_segmented_width(&kind_refs);
        let need_mode_w = renderer.measure_segmented_width(&mode_refs);
        let stacked_selectors = (cw - 32.0) < (need_kind_w + need_mode_w + 14.0);

        let header_y = 14.0 - scroll_y;

        // Card 1: Name + Type + Mode (stacks neatly whenever translated segments need more room)
        let c1_y = header_y + 52.0;
        let name_box = UiRect::new(pad + 16.0, c1_y + 34.0, cw - 32.0, 32.0);
        let kind_label_y = c1_y + 76.0;
        let (kind_seg, mode_label_y, mode_seg, c1_h) = if stacked_selectors {
            let ks = UiRect::new(pad + 16.0, kind_label_y + 22.0, cw - 32.0, 32.0);
            let mly = ks.y + ks.h + 10.0;
            let ms = UiRect::new(pad + 16.0, mly + 22.0, cw - 32.0, 32.0);
            (ks, mly, ms, (ms.y + ms.h + 14.0) - c1_y)
        } else {
            let gap = 12.0;
            let avail = cw - 32.0 - gap;
            let total_need = (need_kind_w + need_mode_w).max(1.0);
            let kw = (avail * (need_kind_w / total_need)).clamp(need_kind_w, avail - need_mode_w);
            let mw = avail - kw;
            let ks = UiRect::new(pad + 16.0, kind_label_y + 22.0, kw, 32.0);
            let ms = UiRect::new(ks.x + kw + gap, kind_label_y + 22.0, mw, 32.0);
            (ks, kind_label_y, ms, (ks.y + ks.h + 14.0) - c1_y)
        };
        let card_identity = UiRect::new(pad, c1_y, cw, c1_h);

        // Card 2: Target + Browse + Arguments + Extensions
        let c2_y = card_identity.y + card_identity.h + 10.0;
        let browse_lbl = Loc::t("Browse…");
        let browse_w = renderer.measure_button_width(&browse_lbl, false, 88.0, (cw * 0.36).max(110.0));
        let target_box = UiRect::new(
            pad + 16.0,
            c2_y + 34.0,
            (cw - 32.0 - browse_w - 8.0).max(120.0),
            32.0,
        );
        let browse_btn = UiRect::new(target_box.x + target_box.w + 8.0, c2_y + 34.0, browse_w, 32.0);
        let args_label_y = target_box.y + target_box.h + 10.0;
        let args_box = UiRect::new(pad + 16.0, args_label_y + 22.0, cw - 32.0, 30.0);
        let exts_label_y = args_box.y + args_box.h + 22.0;
        let exts_box = UiRect::new(pad + 16.0, exts_label_y + 22.0, cw - 32.0, 30.0);
        let c2_h = (exts_box.y + exts_box.h + 24.0) - c2_y;
        let card_target = UiRect::new(pad, c2_y, cw, c2_h);

        // Card 3 (Contextual Guide): rich interactive guide for ConsoleCommand, compact tip for Bat/App
        let cg_y = card_target.y + card_target.h + 10.0;
        let mut preset_rects = Vec::new();
        let (card_guide, preview_box) = if kind == CustomActionKind::ConsoleCommand {
            let inner_w = (cw - 32.0).max(160.0);
            let two_col_vars = inner_w >= 440.0;
            let vars_h = if two_col_vars { 66.0 } else { 126.0 };

            // Clickable example pills measured with DirectWrite (wrap cleanly on narrow widths)
            let pill_start_y = cg_y + 56.0 + vars_h + 6.0;
            let pill_h = 26.0;
            let pill_gap = 6.0;
            let mut px = pad + 16.0;
            let mut py = pill_start_y;
            for &(key, _, _) in CONSOLE_PRESETS {
                let lbl = Loc::t(key);
                let pw = (renderer.measure_text_width(&lbl, 11.0, D2dRenderer::text_semibold()) + 22.0)
                    .clamp(104.0, inner_w);
                if px > pad + 16.0 && (px + pw) > (pad + 16.0 + inner_w) {
                    px = pad + 16.0;
                    py += pill_h + pill_gap;
                }
                preset_rects.push(UiRect::new(px, py, pw, pill_h));
                px += pw + pill_gap;
            }
            let preview_y = py + pill_h + 10.0;
            let preview_box = UiRect::new(pad + 16.0, preview_y, inner_w, 28.0);
            let cg_h = (preview_box.y + preview_box.h + 14.0) - cg_y;
            (UiRect::new(pad, cg_y, cw, cg_h), preview_box)
        } else {
            let tip_key = if kind == CustomActionKind::BatScript {
                "Tip: Your .bat receives dropped files in %1 (first) or %* (all). Leave Arguments empty to pass all selected files automatically."
            } else {
                "Tip: Pick any .exe or .lnk shortcut. Leave Arguments empty to open or send the selected files directly to that app."
            };
            let tip_h = renderer.measure_text_height(
                &Loc::t(tip_key),
                11.0,
                D2dRenderer::text_regular(),
                (cw - 32.0).max(140.0),
            );
            let cg_h = (36.0 + tip_h + 12.0).max(68.0);
            (UiRect::new(pad, cg_y, cw, cg_h), UiRect::default())
        };

        // Card 4: Toggles
        let c3_y = card_guide.y + card_guide.h + 10.0;
        let card_opts = UiRect::new(pad, c3_y, cw, 86.0);
        let row_per_file = UiRect::new(pad + 12.0, c3_y + 5.0, cw - 24.0, 36.0);
        let sw_per_file = UiRect::new(pad + cw - 58.0, c3_y + 13.0, 42.0, 20.0);
        let row_console = UiRect::new(pad + 12.0, c3_y + 45.0, cw - 24.0, 36.0);
        let sw_console = UiRect::new(pad + cw - 58.0, c3_y + 53.0, 42.0, 20.0);

        let content_height = (card_opts.y + card_opts.h + scroll_y) + 16.0;

        // Pinned Footer with text-adaptive button widths
        let foot_y = body_bottom;
        let save_w = renderer.measure_button_width(&Loc::t("Save"), true, 88.0, 170.0);
        let cancel_w = renderer.measure_button_width(&Loc::t("Cancel"), false, 84.0, 170.0);
        let save_btn = UiRect::new(w - pad - save_w, foot_y + 15.0, save_w, 32.0);
        let cancel_btn = UiRect::new(save_btn.x - cancel_w - 10.0, foot_y + 15.0, cancel_w, 32.0);

        Self {
            body_bottom,
            content_height,
            stacked_selectors,
            header_y,
            card_identity,
            name_box,
            kind_label_y,
            kind_seg,
            mode_label_y,
            mode_seg,
            card_target,
            target_box,
            browse_btn,
            args_label_y,
            args_box,
            exts_label_y,
            exts_box,
            card_guide,
            preset_rects,
            preview_box,
            card_opts,
            row_per_file,
            sw_per_file,
            row_console,
            sw_console,
            cancel_btn,
            save_btn,
        }
    }
}

struct ModernCustomDlgState {
    owner: HWND,
    hwnd: HWND,
    renderer: D2dRenderer,
    palette: ThemePalette,
    scale: f32,
    width: f32,
    height: f32,
    scroll_y: f32,
    max_scroll: f32,

    is_edit: bool,
    original_id: String,
    enabled: bool,

    kind: CustomActionKind,
    mode: OperationMode,
    run_per_file: bool,
    show_console: bool,

    ed_name: HWND,
    ed_target: HWND,
    ed_args: HWND,
    ed_exts: HWND,
    edit_font: HFONT,
    edit_brush: HBRUSH,
    input_bg: ColorRgba,

    focused_edit: usize,
    hovered: Hit,
    hits: Vec<(Hit, UiRect)>,
    error_text: Option<String>,
    result: Option<CustomWheelAction>,
    done: bool,
}

thread_local! {
    static MODERN_CA: RefCell<Option<ModernCustomDlgState>> = const { RefCell::new(None) };
}

impl ModernCustomDlgState {
    /// Computes the current layout & clamps `scroll_y` without touching Win32 child HWNDs
    /// (so `MODERN_CA`'s `RefCell` is never held across `MoveWindow`/`ShowWindow`, which
    /// synchronously dispatch `WM_CTLCOLOREDIT` and `WM_COMMAND(EN_KILLFOCUS)`).
    fn compute_layout(&mut self, px_w: i32, px_h: i32) -> DialogLayout {
        let s = self.scale;
        self.width = (px_w as f32 / s).max(320.0);
        self.height = (px_h as f32 / s).max(260.0);

        let probe = DialogLayout::compute(&self.renderer, self.width, self.height, 0.0, self.kind);
        self.max_scroll = (probe.content_height - probe.body_bottom).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);

        DialogLayout::compute(&self.renderer, self.width, self.height, self.scroll_y, self.kind)
    }

    fn edit_positions(&self, lay: &DialogLayout) -> [(HWND, UiRect, f32, f32); 4] {
        [
            (self.ed_name, lay.name_box, lay.body_bottom, self.scale),
            (self.ed_target, lay.target_box, lay.body_bottom, self.scale),
            (self.ed_args, lay.args_box, lay.body_bottom, self.scale),
            (self.ed_exts, lay.exts_box, lay.body_bottom, self.scale),
        ]
    }

    fn push_clipped_hit(&mut self, hit: Hit, rect: UiRect, body_bottom: f32) {
        let top = rect.y.max(0.0);
        let bottom = (rect.y + rect.h).min(body_bottom);
        if bottom > top {
            self.hits
                .push((hit, UiRect::new(rect.x, top, rect.w, bottom - top)));
        }
    }

    fn render(&mut self, hdc: HDC, px_w: i32, px_h: i32) {
        let lay = self.compute_layout(px_w, px_h);
        let s = self.scale;
        let w = self.width;
        let h = self.height;
        let pal = self.palette;
        let body_bottom = lay.body_bottom;

        let kind_labels_owned = [Loc::t("Script .bat"), Loc::t("Console"), Loc::t("App")];
        let kind_refs: Vec<&str> = kind_labels_owned.iter().map(String::as_str).collect();
        let mode_labels_owned = [Loc::t("Actions"), Loc::t("Tools"), Loc::t("Convert")];
        let mode_refs: Vec<&str> = mode_labels_owned.iter().map(String::as_str).collect();

        self.hits.clear();
        // Kind & Mode segmented hits matching exact DirectWrite proportional segment widths
        let kind_rects = self.renderer.layout_segmented_rects(lay.kind_seg, &kind_refs);
        for (i, r) in kind_rects.into_iter().enumerate() {
            self.push_clipped_hit(Hit::KindSeg(i), r, body_bottom);
        }
        let mode_rects = self.renderer.layout_segmented_rects(lay.mode_seg, &mode_refs);
        for (i, r) in mode_rects.into_iter().enumerate() {
            self.push_clipped_hit(Hit::ModeSeg(i), r, body_bottom);
        }
        self.push_clipped_hit(Hit::BtnBrowse, lay.browse_btn, body_bottom);
        for (i, pr) in lay.preset_rects.iter().enumerate() {
            self.push_clipped_hit(Hit::ExamplePreset(i), *pr, body_bottom);
        }
        self.push_clipped_hit(Hit::TogglePerFile, lay.row_per_file, body_bottom);
        self.push_clipped_hit(Hit::ToggleConsole, lay.row_console, body_bottom);

        // Footer hits LAST so footer always wins over scrolled content
        self.hits.push((Hit::BtnCancel, lay.cancel_btn));
        self.hits.push((Hit::BtnSave, lay.save_btn));

        let hovered = self.hovered;
        let focused = self.focused_edit;
        let input_bg = self.input_bg;
        let kind_sel = match self.kind {
            CustomActionKind::BatScript => 0,
            CustomActionKind::ConsoleCommand => 1,
            CustomActionKind::OpenWithApp => 2,
        };
        let mode_sel = match self.mode {
            OperationMode::Actions => 0,
            OperationMode::Tools => 1,
            OperationMode::Convert => 2,
        };
        let run_per_file = self.run_per_file;
        let show_console = self.show_console;
        let is_edit = self.is_edit;
        let error_text = self.error_text.clone();
        let _ = lay.stacked_selectors;

        let title = if is_edit {
            Loc::t("Edit custom element")
        } else {
            Loc::t("New custom element")
        };
        let subtitle = Loc::t(
            "Configure a .bat script, console command, or specific app for the Orbit wheel.",
        );
        let lbl_name = Loc::t("Name on wheel:");
        let lbl_type = Loc::t("Element type:");
        let lbl_mode = Loc::t("Wheel mode:");
        let lbl_target = match self.kind {
            CustomActionKind::BatScript => Loc::t("Batch script (.bat / .cmd)"),
            CustomActionKind::ConsoleCommand => Loc::t("Console command"),
            CustomActionKind::OpenWithApp => Loc::t("Open / share with app"),
        };
        let lbl_browse = Loc::t("Browse…");
        let lbl_args = Loc::t("Arguments (optional):");
        let hint_args = Loc::t("Placeholders: {file}  {files}  {dir}  {name}  {stem}  {ext}");
        let lbl_exts = Loc::t("File extensions (optional):");
        let hint_exts = Loc::t("Leave empty for any file (e.g. .png, .jpg, .pdf)");
        let lbl_per_file = Loc::t("Run separately for each file");
        let lbl_console = Loc::t("Show console window");
        let lbl_cancel = Loc::t("Cancel");
        let lbl_save = Loc::t("Save");

        let kind_val = self.kind;
        let live_preview = if kind_val == CustomActionKind::ConsoleCommand {
            let t_txt = unsafe { read_edit_text(self.ed_target) };
            let a_txt = unsafe { read_edit_text(self.ed_args) };
            let sample_cmd = if t_txt.trim().is_empty() {
                "rar a \"{stem}.rar\" {files}".to_string()
            } else if a_txt.trim().is_empty() {
                t_txt.trim().to_string()
            } else {
                format!("{} {}", t_txt.trim(), a_txt.trim())
            };
            let sample_files = [PathBuf::from(r"C:\Docs\informe.pdf")];
            let expanded = expand_template(&sample_cmd, &sample_files, None);
            format!("{} {expanded}", Loc::t("Preview:"))
        } else {
            String::new()
        };

        let draw_input_frame = |r: &D2dRenderer, box_rect: UiRect, id: usize| {
            r.fill_round(box_rect, 6.0, input_bg, s);
            if focused == id {
                r.stroke_round(box_rect, 6.0, pal.accent, 1.8, s);
            } else {
                r.stroke_round(box_rect, 6.0, pal.stroke, 1.0, s);
            }
        };

        self.renderer.paint_to_hdc(hdc, px_w, px_h, |r| {
            r.clear(pal.surface_base);

            // Header with AetherDrop vortex emblem
            let ring_cx = lay.card_identity.x + 14.0;
            let ring_cy = lay.header_y + 19.0;
            r.draw_brand_emblem(ring_cx, ring_cy, 13.0, s);
            r.draw_text(
                UiRect::new(
                    ring_cx + 22.0,
                    lay.header_y,
                    (w - ring_cx - 40.0).max(120.0),
                    22.0,
                ),
                &title,
                16.0,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_text(
                UiRect::new(
                    ring_cx + 22.0,
                    lay.header_y + 22.0,
                    (w - ring_cx - 40.0).max(120.0),
                    18.0,
                ),
                &subtitle,
                11.5,
                D2dRenderer::text_regular(),
                pal.text_secondary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );

            // Card 1: Name + Type + Mode
            r.draw_card(lay.card_identity, &pal, s);
            r.draw_text(
                UiRect::new(lay.name_box.x, lay.card_identity.y + 12.0, lay.name_box.w, 18.0),
                &lbl_name,
                12.5,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            draw_input_frame(r, lay.name_box, ID_ED_NAME);

            r.draw_text(
                UiRect::new(lay.kind_seg.x, lay.kind_label_y, lay.kind_seg.w, 18.0),
                &lbl_type,
                12.5,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            let kind_hov = (0..3).find(|&i| hovered == Hit::KindSeg(i));
            r.draw_segmented(lay.kind_seg, &kind_refs, kind_sel, kind_hov, &pal, s);

            r.draw_text(
                UiRect::new(lay.mode_seg.x, lay.mode_label_y, lay.mode_seg.w, 18.0),
                &lbl_mode,
                12.5,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            let mode_hov = (0..3).find(|&i| hovered == Hit::ModeSeg(i));
            r.draw_segmented(lay.mode_seg, &mode_refs, mode_sel, mode_hov, &pal, s);

            // Card 2: Target + Arguments + Extensions
            r.draw_card(lay.card_target, &pal, s);
            r.draw_text(
                UiRect::new(
                    lay.target_box.x,
                    lay.card_target.y + 12.0,
                    lay.card_target.w - 32.0,
                    18.0,
                ),
                &lbl_target,
                12.5,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            draw_input_frame(r, lay.target_box, ID_ED_TARGET);
            r.draw_button(
                lay.browse_btn,
                &lbl_browse,
                false,
                hovered == Hit::BtnBrowse,
                true,
                &pal,
                s,
            );

            r.draw_text(
                UiRect::new(lay.args_box.x, lay.args_label_y, lay.args_box.w, 18.0),
                &lbl_args,
                12.0,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            draw_input_frame(r, lay.args_box, ID_ED_ARGS);
            r.draw_text(
                UiRect::new(
                    lay.args_box.x,
                    lay.args_box.y + lay.args_box.h + 3.0,
                    lay.args_box.w,
                    16.0,
                ),
                &hint_args,
                10.5,
                D2dRenderer::text_regular(),
                tertiary_text(&pal),
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );

            r.draw_text(
                UiRect::new(lay.exts_box.x, lay.exts_label_y, lay.exts_box.w, 18.0),
                &lbl_exts,
                12.0,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            draw_input_frame(r, lay.exts_box, ID_ED_EXTS);
            r.draw_text(
                UiRect::new(
                    lay.exts_box.x,
                    lay.exts_box.y + lay.exts_box.h + 3.0,
                    lay.exts_box.w,
                    16.0,
                ),
                &hint_exts,
                10.5,
                D2dRenderer::text_regular(),
                tertiary_text(&pal),
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );

            // Card 3: Contextual Guide (Console command guide with clickable RAR/SHA/FFmpeg presets + live preview)
            r.draw_card(lay.card_guide, &pal, s);
            if kind_val == CustomActionKind::ConsoleCommand {
                let g_title = Loc::t("Console command guide");
                let g_sub = Loc::t("Click an example to autofill, or use variables inside your command:");
                r.draw_glyph(
                    UiRect::new(lay.card_guide.x + 14.0, lay.card_guide.y + 11.0, 20.0, 20.0),
                    "\u{E946}",
                    14.5,
                    pal.accent,
                    s,
                );
                r.draw_text(
                    UiRect::new(
                        lay.card_guide.x + 38.0,
                        lay.card_guide.y + 11.0,
                        lay.card_guide.w - 54.0,
                        20.0,
                    ),
                    &g_title,
                    12.5,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(
                        lay.card_guide.x + 16.0,
                        lay.card_guide.y + 33.0,
                        lay.card_guide.w - 32.0,
                        18.0,
                    ),
                    &g_sub,
                    11.0,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );

                // Variable reference chips (2 columns on standard width, 1 column on narrow)
                let vars: [(&str, &str); 6] = [
                    ("{files}", "All selected files (auto-quoted)"),
                    ("{file}", "Current file full path"),
                    ("{dir}", "Parent folder of the file"),
                    ("{name}", "File name with extension"),
                    ("{stem}", "File name without extension"),
                    ("{ext}", "File extension (e.g. .pdf)"),
                ];
                let inner_w = (lay.card_guide.w - 32.0).max(160.0);
                let two_col = inner_w >= 440.0;
                let col_w = if two_col { (inner_w - 10.0) / 2.0 } else { inner_w };
                let vars_top = lay.card_guide.y + 56.0;

                for (idx, (tok, desc_key)) in vars.iter().enumerate() {
                    let (col, row) = if two_col { (idx % 2, idx / 2) } else { (0, idx) };
                    let vx = lay.card_guide.x + 16.0 + col as f32 * (col_w + 10.0);
                    let vy = vars_top + row as f32 * 21.0;

                    let chip = UiRect::new(vx, vy + 1.0, 56.0, 17.0);
                    r.fill_round(chip, 4.0, pal.accent.with_alpha(0.14), s);
                    r.draw_mono(
                        UiRect::new(chip.x + 5.0, chip.y, chip.w - 6.0, chip.h),
                        tok,
                        10.5,
                        pal.accent,
                        s,
                    );
                    let desc = Loc::t(desc_key);
                    r.draw_text(
                        UiRect::new(vx + 62.0, vy, (col_w - 62.0).max(60.0), 19.0),
                        &desc,
                        11.0,
                        D2dRenderer::text_regular(),
                        pal.text_secondary,
                        D2dRenderer::align_left(),
                        D2dRenderer::valign_center(),
                        false,
                        s,
                    );
                }

                // Clickable preset example pills (RAR, SHA-256, FFmpeg)
                for (i, pr) in lay.preset_rects.iter().enumerate() {
                    let is_hov = hovered == Hit::ExamplePreset(i);
                    r.fill_round(
                        *pr,
                        6.0,
                        if is_hov { hover_fill(&pal) } else { subtle_fill(&pal) },
                        s,
                    );
                    r.stroke_round(
                        *pr,
                        6.0,
                        if is_hov { pal.accent } else { pal.stroke },
                        1.0,
                        s,
                    );
                    let lbl = Loc::t(CONSOLE_PRESETS[i].0);
                    r.draw_text(
                        *pr,
                        &lbl,
                        11.0,
                        D2dRenderer::text_semibold(),
                        if is_hov { pal.accent } else { pal.text_primary },
                        D2dRenderer::align_center(),
                        D2dRenderer::valign_center(),
                        false,
                        s,
                    );
                }

                // Live expanded command preview bar
                r.fill_round(lay.preview_box, 5.0, input_bg, s);
                r.stroke_round(lay.preview_box, 5.0, pal.stroke, 1.0, s);
                r.draw_mono(
                    UiRect::new(
                        lay.preview_box.x + 8.0,
                        lay.preview_box.y,
                        (lay.preview_box.w - 16.0).max(60.0),
                        lay.preview_box.h,
                    ),
                    &live_preview,
                    11.0,
                    pal.text_secondary,
                    s,
                );
            } else {
                let g_title = Loc::t("Quick guide");
                let g_body = if kind_val == CustomActionKind::BatScript {
                    Loc::t("Tip: Your .bat receives dropped files in %1 (first) or %* (all). Leave Arguments empty to pass all selected files automatically.")
                } else {
                    Loc::t("Tip: Pick any .exe or .lnk shortcut. Leave Arguments empty to open or send the selected files directly to that app.")
                };
                r.draw_glyph(
                    UiRect::new(lay.card_guide.x + 14.0, lay.card_guide.y + 11.0, 20.0, 20.0),
                    "\u{E946}",
                    14.5,
                    pal.accent,
                    s,
                );
                r.draw_text(
                    UiRect::new(
                        lay.card_guide.x + 38.0,
                        lay.card_guide.y + 11.0,
                        lay.card_guide.w - 54.0,
                        20.0,
                    ),
                    &g_title,
                    12.5,
                    D2dRenderer::text_semibold(),
                    pal.text_primary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
                r.draw_text(
                    UiRect::new(
                        lay.card_guide.x + 16.0,
                        lay.card_guide.y + 32.0,
                        lay.card_guide.w - 32.0,
                        lay.card_guide.h - 38.0,
                    ),
                    &g_body,
                    11.0,
                    D2dRenderer::text_regular(),
                    pal.text_secondary,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_top(),
                    true,
                    s,
                );
            }

            // Card 4: Toggles
            r.draw_card(lay.card_opts, &pal, s);
            r.draw_text(
                UiRect::new(
                    lay.card_opts.x + 16.0,
                    lay.row_per_file.y,
                    (lay.card_opts.w - 86.0).max(100.0),
                    lay.row_per_file.h,
                ),
                &lbl_per_file,
                13.0,
                D2dRenderer::text_regular(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_toggle(
                lay.sw_per_file,
                run_per_file,
                hovered == Hit::TogglePerFile,
                &pal,
                s,
            );
            r.draw_line(
                lay.card_opts.x + 16.0,
                lay.card_opts.y + 45.0,
                lay.card_opts.x + lay.card_opts.w - 16.0,
                lay.card_opts.y + 45.0,
                pal.stroke,
                1.0,
                s,
            );
            r.draw_text(
                UiRect::new(
                    lay.card_opts.x + 16.0,
                    lay.row_console.y,
                    (lay.card_opts.w - 86.0).max(100.0),
                    lay.row_console.h,
                ),
                &lbl_console,
                13.0,
                D2dRenderer::text_regular(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_toggle(
                lay.sw_console,
                show_console,
                hovered == Hit::ToggleConsole,
                &pal,
                s,
            );

            // Pinned Footer (always drawn LAST so scrolled cards are cleanly masked behind it)
            let foot_y = body_bottom;
            r.fill_rect(UiRect::new(0.0, foot_y, w, h - foot_y), pal.surface, s);
            r.draw_line(0.0, foot_y, w, foot_y, pal.stroke, 1.0, s);

            if let Some(ref err) = error_text {
                r.draw_text(
                    UiRect::new(
                        lay.card_identity.x,
                        foot_y + 10.0,
                        (lay.cancel_btn.x - lay.card_identity.x - 12.0).max(80.0),
                        42.0,
                    ),
                    err,
                    11.5,
                    D2dRenderer::text_semibold(),
                    pal.danger,
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    true,
                    s,
                );
            }
            r.draw_button(
                lay.cancel_btn,
                &lbl_cancel,
                false,
                hovered == Hit::BtnCancel,
                true,
                &pal,
                s,
            );
            r.draw_button(
                lay.save_btn,
                &lbl_save,
                true,
                hovered == Hit::BtnSave,
                true,
                &pal,
                s,
            );
        });
    }

    fn hit_test(&self, px: f32, py: f32) -> Hit {
        for &(hit, rect) in self.hits.iter().rev() {
            if rect.contains(px, py) {
                return hit;
            }
        }
        Hit::None
    }
}

/// Opens the modern Direct2D Fluent modal dialog to create or edit a custom Orbit element.
pub fn open_modern_custom_action_dialog(
    owner: HWND,
    initial: Option<&CustomWheelAction>,
    theme: AppTheme,
    use_windows_accent: bool,
) -> Option<CustomWheelAction> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cls = w!("AetherDrop.ModernCustomActionClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(modern_ca_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mon = MonitorInfo::primary();
        let scale = mon.scale;
        let style = WS_CAPTION
            | WS_SYSMENU
            | WS_MAXIMIZEBOX
            | WS_THICKFRAME
            | WS_CLIPCHILDREN
            | WS_VISIBLE;
        let ex_style = if owner.is_invalid() {
            WS_EX_APPWINDOW
        } else {
            WINDOW_EX_STYLE(0)
        };

        // Compute outer window rect from desired client area so all cards + footer fit cleanly
        let mut adj = RECT {
            left: 0,
            top: 0,
            right: (DEFAULT_CLIENT_W * scale).round() as i32,
            bottom: (DEFAULT_CLIENT_H * scale).round() as i32,
        };
        let _ = AdjustWindowRectEx(&mut adj, style, false, ex_style);
        let max_w = (mon.work_area.width() - 32).max(460);
        let max_h = (mon.work_area.height() - 32).max(420);
        let win_w = (adj.right - adj.left).min(max_w);
        let win_h = (adj.bottom - adj.top).min(max_h);
        let x = mon.work_area.left + (mon.work_area.width() - win_w) / 2;
        let y = mon.work_area.top + (mon.work_area.height() - win_h) / 2;

        let title = if initial.is_some() {
            format!("AetherDrop — {}", Loc::t("Edit custom element"))
        } else {
            format!("AetherDrop — {}", Loc::t("New custom element"))
        };
        let w_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();

        let hwnd = CreateWindowExW(
            ex_style,
            cls,
            PCWSTR(w_title.as_ptr()),
            style,
            x,
            y,
            win_w,
            win_h,
            owner,
            None,
            hinst,
            None,
        )
        .ok()?;

        let sys = WindowsTheme::query();
        let palette = ThemePalette::resolve(theme, sys, use_windows_accent);
        WindowsTheme::apply_window_backdrop(hwnd, palette.is_dark, false);

        let Ok(renderer) = D2dRenderer::new() else {
            let _ = DestroyWindow(hwnd);
            return None;
        };

        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let client_w = ((rc.right - rc.left) as f32 / scale).max(320.0);
        let client_h = ((rc.bottom - rc.top) as f32 / scale).max(260.0);
        let seed = initial.cloned().unwrap_or_default();
        let lay = DialogLayout::compute(&renderer, client_w, client_h, 0.0, seed.kind);

        let edit_font = create_segoe_font(-(13.5 * scale).round() as i32);
        let input_bg = subtle_fill(&palette);
        let edit_brush = CreateSolidBrush(to_colorref(input_bg));

        let ed_name = create_styled_edit(hwnd, lay.name_box, scale, ID_ED_NAME, edit_font, &seed.name);
        let ed_target = create_styled_edit(hwnd, lay.target_box, scale, ID_ED_TARGET, edit_font, &seed.target);
        let ed_args = create_styled_edit(hwnd, lay.args_box, scale, ID_ED_ARGS, edit_font, &seed.arguments);
        let ed_exts = create_styled_edit(hwnd, lay.exts_box, scale, ID_ED_EXTS, edit_font, &seed.extensions);

        MODERN_CA.with(|c| {
            *c.borrow_mut() = Some(ModernCustomDlgState {
                owner,
                hwnd,
                renderer,
                palette,
                scale,
                width: client_w,
                height: client_h,
                scroll_y: 0.0,
                max_scroll: (lay.content_height - lay.body_bottom).max(0.0),
                is_edit: initial.is_some(),
                original_id: seed.id,
                enabled: seed.enabled,
                kind: seed.kind,
                mode: seed.mode,
                run_per_file: seed.run_per_file,
                show_console: seed.show_console,
                ed_name,
                ed_target,
                ed_args,
                ed_exts,
                edit_font,
                edit_brush,
                input_bg,
                focused_edit: ID_ED_NAME,
                hovered: Hit::None,
                hits: Vec::new(),
                error_text: None,
                result: None,
                done: false,
            });
        });

        if !owner.is_invalid() {
            let _ = EnableWindow(owner, false);
        }
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(ed_name);
        let _ = InvalidateRect(hwnd, None, false);

        let mut msg = MSG::default();
        loop {
            let done = MODERN_CA.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true));
            if done {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        if !owner.is_invalid() {
            let _ = EnableWindow(owner, true);
            let _ = SetForegroundWindow(owner);
        }

        MODERN_CA.with(|c| {
            if let Some(st) = c.borrow_mut().take() {
                let _ = DeleteObject(st.edit_font);
                let _ = DeleteObject(st.edit_brush);
                st.result
            } else {
                None
            }
        })
    }
}

enum CaAction {
    None,
    Relayout,
    ApplyPreset(usize),
    Close,
    Browse(HWND, CustomActionKind),
}

unsafe extern "system" fn modern_ca_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let scale = MODERN_CA.with(|c| c.borrow().as_ref().map(|s| s.scale).unwrap_or(1.0));
            mmi.ptMinTrackSize = POINT {
                x: (420.0 * scale).round() as i32,
                y: (380.0 * scale).round() as i32,
            };
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_SIZE => {
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let edits = MODERN_CA.with(|c| {
                c.try_borrow_mut().ok().and_then(|mut guard| {
                    let st = guard.as_mut()?;
                    let lay = st.compute_layout(rc.right - rc.left, rc.bottom - rc.top);
                    Some(st.edit_positions(&lay))
                })
            });
            if let Some(positions) = edits {
                reposition_and_redraw_edits(hwnd, &positions);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as u16 as i16) as f32;
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            let edits = MODERN_CA.with(|c| {
                c.try_borrow_mut().ok().and_then(|mut guard| {
                    let st = guard.as_mut()?;
                    st.scroll_y = (st.scroll_y - delta * 0.45).clamp(0.0, st.max_scroll);
                    let lay = st.compute_layout(rc.right - rc.left, rc.bottom - rc.top);
                    Some(st.edit_positions(&lay))
                })
            });
            if let Some(positions) = edits {
                reposition_and_redraw_edits(hwnd, &positions);
            } else {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_CTLCOLOREDIT => {
            let hdc = HDC(wparam.0 as *mut core::ffi::c_void);
            let brush = MODERN_CA.with(|c| {
                c.try_borrow().ok().and_then(|guard| {
                    let st = guard.as_ref()?;
                    SetTextColor(hdc, to_colorref(st.palette.text_primary));
                    SetBkColor(hdc, to_colorref(st.input_bg));
                    Some(st.edit_brush)
                })
            });
            if let Some(b) = brush {
                return LRESULT(b.0 as isize);
            }
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as usize;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if code == EN_SETFOCUS || code == EN_KILLFOCUS {
                MODERN_CA.with(|c| {
                    if let Ok(mut guard) = c.try_borrow_mut() {
                        if let Some(ref mut st) = *guard {
                            if code == EN_SETFOCUS {
                                st.focused_edit = id;
                                st.error_text = None;
                            } else if st.focused_edit == id {
                                st.focused_edit = 0;
                            }
                        }
                    }
                });
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }
            if code == EN_CHANGE && (id == ID_ED_TARGET || id == ID_ED_ARGS) {
                let is_console = MODERN_CA.with(|c| {
                    c.try_borrow()
                        .ok()
                        .and_then(|g| g.as_ref().map(|st| st.kind == CustomActionKind::ConsoleCommand))
                        .unwrap_or(false)
                });
                if is_console {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                return LRESULT(0);
            }
        }
        WM_KEYDOWN => {
            if wparam.0 == 0x1B {
                close_dialog(hwnd);
                return LRESULT(0);
            }
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            MODERN_CA.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.render(hdc, rc.right - rc.left, rc.bottom - rc.top);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut changed = false;
            MODERN_CA.with(|c| {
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
            let mut action = CaAction::None;
            MODERN_CA.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let hit = st.hit_test(lx / st.scale, ly / st.scale);
                    match hit {
                        Hit::None => {}
                        Hit::KindSeg(i) => {
                            st.kind = match i {
                                1 => CustomActionKind::ConsoleCommand,
                                2 => CustomActionKind::OpenWithApp,
                                _ => CustomActionKind::BatScript,
                            };
                            st.show_console = st.kind != CustomActionKind::OpenWithApp;
                            st.error_text = None;
                            action = CaAction::Relayout;
                        }
                        Hit::ModeSeg(i) => {
                            st.mode = match i {
                                1 => OperationMode::Tools,
                                2 => OperationMode::Convert,
                                _ => OperationMode::Actions,
                            };
                        }
                        Hit::ExamplePreset(i) => {
                            if i < CONSOLE_PRESETS.len() {
                                st.error_text = None;
                                action = CaAction::ApplyPreset(i);
                            }
                        }
                        Hit::TogglePerFile => st.run_per_file = !st.run_per_file,
                        Hit::ToggleConsole => st.show_console = !st.show_console,
                        Hit::BtnBrowse => {
                            action = CaAction::Browse(st.hwnd, st.kind);
                        }
                        Hit::BtnCancel => {
                            st.done = true;
                            action = CaAction::Close;
                        }
                        Hit::BtnSave => {
                            let name = read_edit_text(st.ed_name).trim().to_string();
                            let target = read_edit_text(st.ed_target).trim().to_string();
                            if name.is_empty() || target.is_empty() {
                                st.error_text = Some(Loc::t(
                                    "Please enter both a name and a script, command, or app.",
                                ));
                            } else {
                                st.result = Some(CustomWheelAction {
                                    id: st.original_id.clone(),
                                    name,
                                    kind: st.kind,
                                    target,
                                    arguments: read_edit_text(st.ed_args).trim().to_string(),
                                    mode: st.mode,
                                    extensions: read_edit_text(st.ed_exts).trim().to_string(),
                                    run_per_file: st.run_per_file,
                                    show_console: st.show_console,
                                    enabled: st.enabled,
                                });
                                st.done = true;
                                action = CaAction::Close;
                            }
                        }
                    }
                }
            });

            match action {
                CaAction::Close => {
                    close_dialog(hwnd);
                }
                CaAction::Relayout => {
                    let mut rc = RECT::default();
                    let _ = GetClientRect(hwnd, &mut rc);
                    let edits = MODERN_CA.with(|c| {
                        c.try_borrow_mut().ok().and_then(|mut guard| {
                            let st = guard.as_mut()?;
                            let lay = st.compute_layout(rc.right - rc.left, rc.bottom - rc.top);
                            Some(st.edit_positions(&lay))
                        })
                    });
                    if let Some(positions) = edits {
                        reposition_and_redraw_edits(hwnd, &positions);
                    } else {
                        let _ = InvalidateRect(hwnd, None, false);
                    }
                }
                CaAction::ApplyPreset(idx) => {
                    if let Some(&(_, default_name, cmd_tpl)) = CONSOLE_PRESETS.get(idx) {
                        let hwnds = MODERN_CA.with(|c| {
                            c.try_borrow()
                                .ok()
                                .and_then(|g| g.as_ref().map(|st| (st.ed_name, st.ed_target, st.ed_args)))
                        });
                        if let Some((ed_name, ed_target, ed_args)) = hwnds {
                            write_edit_text(ed_target, cmd_tpl);
                            write_edit_text(ed_args, "");
                            if read_edit_text(ed_name).trim().is_empty() {
                                write_edit_text(ed_name, default_name);
                            }
                        }
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                CaAction::Browse(dlg_hwnd, kind) => {
                    let picked = match kind {
                        CustomActionKind::BatScript => pick_file_dialog(
                            dlg_hwnd,
                            &Loc::t("Batch script (.bat / .cmd)"),
                            &[
                                ("Batch scripts (*.bat;*.cmd)", "*.bat;*.cmd"),
                                ("All files (*.*)", "*.*"),
                            ],
                        ),
                        CustomActionKind::OpenWithApp => pick_file_dialog(
                            dlg_hwnd,
                            &Loc::t("Open / share with app"),
                            &[
                                ("Applications (*.exe;*.lnk;*.bat;*.cmd)", "*.exe;*.lnk;*.bat;*.cmd"),
                                ("All files (*.*)", "*.*"),
                            ],
                        ),
                        CustomActionKind::ConsoleCommand => pick_file_dialog(
                            dlg_hwnd,
                            &Loc::t("Console command"),
                            &[
                                ("Scripts & Apps (*.bat;*.cmd;*.exe;*.ps1)", "*.bat;*.cmd;*.exe;*.ps1"),
                                ("All files (*.*)", "*.*"),
                            ],
                        ),
                    };
                    if let Some(path) = picked {
                        MODERN_CA.with(|c| {
                            if let Some(ref mut st) = *c.borrow_mut() {
                                write_edit_text(st.ed_target, &path.to_string_lossy());
                                if read_edit_text(st.ed_name).trim().is_empty() {
                                    if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                                        write_edit_text(st.ed_name, stem);
                                    }
                                }
                                st.error_text = None;
                            }
                        });
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                CaAction::None => {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            close_dialog(hwnd);
            return LRESULT(0);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Re-enables and activates the owner (`Settings`) window *before* destroying the modal
/// dialog so Windows never drops Settings to the background when closing the dialog.
unsafe fn close_dialog(hwnd: HWND) {
    let owner = MODERN_CA.with(|c| {
        c.try_borrow_mut().ok().and_then(|mut g| {
            let st = g.as_mut()?;
            st.done = true;
            Some(st.owner)
        })
    });
    if let Some(ow) = owner {
        if !ow.is_invalid() {
            let _ = EnableWindow(ow, true);
            let _ = SetForegroundWindow(ow);
            let _ = SetActiveWindow(ow);
        }
    }
    let _ = DestroyWindow(hwnd);
}

fn to_colorref(c: ColorRgba) -> COLORREF {
    let r = (c.r.clamp(0.0, 1.0) * 255.0).round() as u32;
    let g = (c.g.clamp(0.0, 1.0) * 255.0).round() as u32;
    let b = (c.b.clamp(0.0, 1.0) * 255.0).round() as u32;
    COLORREF(r | (g << 8) | (b << 16))
}

unsafe fn create_segoe_font(height: i32) -> HFONT {
    CreateFontW(
        height,
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        1,
        0,
        0,
        5,
        0,
        w!("Segoe UI"),
    )
}

unsafe fn create_styled_edit(
    parent: HWND,
    box_rect: UiRect,
    scale: f32,
    id: usize,
    font: HFONT,
    initial: &str,
) -> HWND {
    let pad_x = 10.0;
    let pad_y = 6.0;
    let x = ((box_rect.x + pad_x) * scale).round() as i32;
    let y = ((box_rect.y + pad_y) * scale).round() as i32;
    let w = ((box_rect.w - pad_x * 2.0).max(40.0) * scale).round() as i32;
    let h = ((box_rect.h - pad_y * 2.0).max(16.0) * scale).round() as i32;

    let ctrl = CreateWindowExW(
        WINDOW_EX_STYLE(0),
        w!("EDIT"),
        None,
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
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
    SendMessageW(ctrl, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
    write_edit_text(ctrl, initial);
    ctrl
}

unsafe fn reposition_and_redraw_edits(
    parent: HWND,
    positions: &[(HWND, UiRect, f32, f32)],
) {
    for &(ctrl, rect, body_bottom, scale) in positions {
        position_styled_edit(ctrl, rect, body_bottom, scale);
    }
    let _ = RedrawWindow(
        parent,
        None,
        None,
        RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
    );
}

unsafe fn position_styled_edit(ctrl: HWND, box_rect: UiRect, body_bottom: f32, scale: f32) {
    let pad_x = 10.0;
    let pad_y = 6.0;
    let visible = box_rect.y >= 0.0 && (box_rect.y + box_rect.h) <= body_bottom;
    let currently_visible = IsWindowVisible(ctrl).as_bool();
    if !visible {
        if currently_visible {
            let _ = ShowWindow(ctrl, SW_HIDE);
        }
        return;
    }
    let x = ((box_rect.x + pad_x) * scale).round() as i32;
    let y = ((box_rect.y + pad_y) * scale).round() as i32;
    let w = ((box_rect.w - pad_x * 2.0).max(40.0) * scale).round() as i32;
    let h = ((box_rect.h - pad_y * 2.0).max(16.0) * scale).round() as i32;
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOCOPYBITS | SWP_NOREDRAW;
    if !currently_visible {
        flags |= SWP_SHOWWINDOW;
    }
    let _ = SetWindowPos(ctrl, None, x, y, w, h, flags);
    // Force the child EDIT control to erase its full background and repaint cleanly
    // so pixels from neighboring inputs can never smear/ghost during scroll.
    let _ = InvalidateRect(ctrl, None, true);
}

unsafe fn write_edit_text(hwnd: HWND, text: &str) {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let _ = SetWindowTextW(hwnd, PCWSTR(wide.as_ptr()));
}

unsafe fn read_edit_text(hwnd: HWND) -> String {
    let cap = GetWindowTextLengthW(hwnd).max(0) as usize + 1;
    let mut buf = vec![0u16; cap.max(256)];
    let len = GetWindowTextW(hwnd, &mut buf);
    if len <= 0 {
        String::new()
    } else {
        String::from_utf16_lossy(&buf[..len as usize])
    }
}
