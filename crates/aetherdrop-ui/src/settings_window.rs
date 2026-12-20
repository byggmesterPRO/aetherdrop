//! Modern Direct2D + DirectWrite Settings window faithfully matching AetherDrop's
//! `SettingsWindow.xaml`: 232px Fluent navigation sidebar, visual System/Light/Dark
//! theme cards with instant live preview, rounded setting cards with pill toggle switches,
//! segmented controls, and pinned Save / Cancel bar.

use std::cell::RefCell;
use std::collections::HashSet;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;

use aetherdrop_core::{
    CustomWheelAction, Loc, OperationMode, OperationRegistry, OutputLocation, WheelCatalogBuilder,
    WheelCategory, WheelChoice, WheelEntry,
};
use aetherdrop_infrastructure::{
    AppSettings, AppTheme, SettingsSync, TriggerKey, WheelSize,
};
use aetherdrop_windows::{load_app_icon, MonitorInfo, StartupRegistration, WindowsTheme};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    IsWindow, LoadCursorW, RegisterClassW, SetForegroundWindow, SetWindowTextW, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, IDC_ARROW, MINMAXINFO, MSG, SW_RESTORE, SW_SHOW,
    WM_CLOSE, WM_ERASEBKGND, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_PAINT, WM_RBUTTONUP, WM_SIZE, WNDCLASSW, WS_CAPTION, WS_EX_APPWINDOW,
    WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};

static OPEN_SETTINGS_HWND: AtomicUsize = AtomicUsize::new(0);

use crate::custom_action_dialog::open_modern_custom_action_dialog;
use crate::d2d_ui::{blend_color, hover_fill, subtle_fill, tertiary_text, D2dRenderer, UiRect};
use crate::dialogs::pick_folder_dialog;
use crate::geometry::{HitResult, WheelGeometry};
use crate::tokens::{ColorRgba, ThemePalette};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NavTab {
    General,
    Appearance,
    Shortcuts,
    Keys,
    Wheel,
    Conversions,
    Advanced,
}

const NAV_TABS: &[(Option<&str>, NavTab, &str, &str)] = &[
    (Some("GENERAL"), NavTab::General, "\u{E713}", "General"),
    (None, NavTab::Appearance, "\u{E790}", "Appearance"),
    (None, NavTab::Shortcuts, "\u{E765}", "Shortcuts"),
    (None, NavTab::Keys, "\u{E92E}", "Keys"),
    (Some("FILES"), NavTab::Wheel, "\u{E7F4}", "Wheel"),
    (None, NavTab::Conversions, "\u{E8AB}", "Conversions"),
    (Some("APP"), NavTab::Advanced, "\u{E90F}", "Advanced & About"),
];

const LANGS: &[(&str, &str)] = &[
    ("auto", "Auto"),
    ("en", "English"),
    ("es", "Spanish"),
    ("pt", "Portuguese"),
    ("de", "German"),
    ("fr", "French"),
    ("ar", "Arabic"),
    ("el", "Greek"),
    ("zh", "Chinese"),
    ("ja", "Japanese"),
];

const SHORTCUT_PRESETS: &[&str] = &["Ctrl+Alt+Space", "Ctrl+Shift+Space", "Alt+Space"];
const JPEG_QUALITIES: &[u8] = &[75, 85, 92, 100];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Hit {
    None,
    Nav(NavTab),
    // General
    ToggleExplorerOnly,
    ToggleSteadyClicks,
    ToggleStartup,
    ToggleCompletionNotifs,
    ToggleRevealDone,
    ToggleOfferUndo,
    ToggleMasterNotifs,
    // Appearance
    ThemeCard(usize), // 0=System, 1=Light, 2=Dark
    LangSeg(usize),
    ToggleGlass,
    ToggleWinAccent,
    WheelSizeSeg(usize),
    ToggleReduceMotion,
    // Shortcuts
    TriggerKeySeg(usize),
    ShortcutSeg(usize),
    ToggleKeepOpen,
    ToggleClipboard,
    TogglePasteFile,
    ToggleContextMenu,
    // Keys
    ToggleScreenText,
    ToggleInputLock,
    ToggleInputLockMouse,
    ToggleFocusFollowsMouse,
    ToggleFocusRaise,
    ToggleMouseToNew,
    // Wheel
    WheelKindSeg(usize),
    WheelModeSeg(usize),
    BtnWheelReset,
    BtnAddCustomAction,
    ToggleCustomAction(usize),
    EditCustomAction(usize),
    DeleteCustomAction(usize),
    ToggleLinkSupport,
    BtnPickLinkFolder,
    BtnResetLinkFolder,
    ToggleLastUsedFirst,
    ToggleSizeEstimates,
    // Conversions
    OutputLocSeg(usize),
    JpegQualitySeg(usize),
    // Advanced
    ToggleDetailedLog,
    BtnCopySyncCode,
    BtnResetDefaults,
    BtnOpenGitHub,
    // Footer
    BtnCancel,
    BtnSave,
}

/// Events emitted by the non-blocking Settings window so changes like wheel size,
/// theme, and language apply live while Settings is open.
#[derive(Debug, Clone)]
pub enum SettingsEvent {
    Preview(AppSettings),
    Saved(AppSettings, bool),
    Canceled,
}

type PreviewCallback = Box<dyn Fn(&AppSettings)>;

struct SettingsState {
    hwnd: HWND,
    renderer: D2dRenderer,
    palette: ThemePalette,
    scale: f32,
    width: f32,
    height: f32,
    tab: NavTab,
    initial_lang: String,
    draft: AppSettings,
    startup: bool,
    scroll_y: f32,
    max_scroll: f32,
    hovered: Hit,
    hits: Vec<(Hit, UiRect)>,
    status_flash: Option<String>,
    on_preview: Option<PreviewCallback>,
    result: Option<(AppSettings, bool)>,
    done: bool,

    // Interactive Wheel Editor state
    registry: Option<Arc<OperationRegistry>>,
    wheel_catalog: Vec<WheelCategory>,
    wheel_kind_idx: usize,
    wheel_mode: OperationMode,
    wheel_group_key: Option<String>,
    wheel_disc_rect: Option<UiRect>,
    wheel_hover: HitResult,
    wheel_press_slice: Option<usize>,
    wheel_press_pt: (f32, f32),
    wheel_drag_pt: (f32, f32),
    wheel_dragging: bool,
    wheel_drop_at: Option<usize>,
}

thread_local! {
    static SETTINGS_WIN: RefCell<Option<SettingsState>> = const { RefCell::new(None) };
}

impl SettingsState {
    const FOOTER_H: f32 = 62.0;
    const WHEEL_DRAG_THRESHOLD: f32 = 6.0;

    fn sidebar_w(win_w: f32) -> f32 {
        if win_w < 680.0 { 168.0 } else { 232.0 }
    }

    fn rebuild_wheel_catalog(&mut self) {
        self.wheel_catalog = if let Some(ref reg) = self.registry {
            WheelCatalogBuilder::build(reg, &self.draft.custom_actions)
        } else {
            Vec::new()
        };
        if self.wheel_kind_idx >= self.wheel_catalog.len() {
            self.wheel_kind_idx = 0;
        }
        self.ensure_valid_wheel_mode();
    }

    fn ensure_valid_wheel_mode(&mut self) {
        if let Some(cat) = self.wheel_catalog.get(self.wheel_kind_idx) {
            if !cat.modes.iter().any(|m| m.mode == self.wheel_mode) {
                if let Some(first) = cat.modes.first() {
                    self.wheel_mode = first.mode;
                }
            }
        }
        // Validate active group key still exists in current kind+mode
        if let Some(ref gkey) = self.wheel_group_key {
            let exists = self
                .current_top_entries()
                .iter()
                .any(|e| e.choice.key == *gkey && !e.members.is_empty());
            if !exists {
                self.wheel_group_key = None;
            }
        }
    }

    fn current_top_entries(&self) -> Vec<WheelEntry> {
        let Some(cat) = self.wheel_catalog.get(self.wheel_kind_idx) else {
            return Vec::new();
        };
        let Some(sec) = cat.modes.iter().find(|m| m.mode == self.wheel_mode) else {
            return Vec::new();
        };
        WheelCatalogBuilder::ordered_entries(&sec.entries, &self.draft.option_order)
    }

    /// Returns `(choices, is_subgroup, group_label)` currently shown on the interactive Wheel Editor.
    fn current_wheel_slices(&self) -> (Vec<(WheelChoice, bool)>, bool, Option<String>) {
        let top = self.current_top_entries();
        if let Some(ref gkey) = self.wheel_group_key {
            if let Some(entry) = top.iter().find(|e| e.choice.key == *gkey && !e.members.is_empty()) {
                let items = entry
                    .members
                    .iter()
                    .map(|m| (m.clone(), false))
                    .collect();
                return (items, true, Some(entry.choice.label.clone()));
            }
        }
        let items = top
            .into_iter()
            .map(|e| {
                let has_members = !e.members.is_empty();
                (e.choice, has_members)
            })
            .collect();
        (items, false, None)
    }

    fn wheel_hit_test(&self, px: f32, py: f32) -> HitResult {
        if self.tab != NavTab::Wheel || py < 0.0 || py >= self.height - Self::FOOTER_H {
            return HitResult::Outside;
        }
        let Some(rect) = self.wheel_disc_rect else {
            return HitResult::Outside;
        };
        let (slices, _, _) = self.current_wheel_slices();
        let disc = rect.w.min(rect.h);
        if disc <= 1.0 {
            return HitResult::Outside;
        }
        let k = disc / WheelGeometry::DISC;
        let cx = rect.x + rect.w / 2.0;
        let cy = rect.y + rect.h / 2.0;
        WheelGeometry::hit_test((px - cx) / k, (py - cy) / k, slices.len())
    }

    fn wheel_slice_at_angle(&self, px: f32, py: f32, count: usize) -> usize {
        let Some(rect) = self.wheel_disc_rect else {
            return 0;
        };
        let n = count.max(1);
        let cx = rect.x + rect.w / 2.0;
        let cy = rect.y + rect.h / 2.0;
        let deg = (py - cy).atan2(px - cx) * 180.0 / PI;
        let step = 360.0 / n as f32;
        let rel = ((deg + 90.0 + step / 2.0) % 360.0 + 360.0) % 360.0;
        ((rel / step).floor() as usize).min(n - 1)
    }

    fn toggle_hidden_key(&mut self, key: &str) {
        if let Some(pos) = self.draft.hidden_options.iter().position(|k| k == key) {
            self.draft.hidden_options.remove(pos);
        } else {
            self.draft.hidden_options.push(key.to_string());
        }
        self.emit_preview();
    }

    fn reorder_top_slices(&mut self, from: usize, to: usize) {
        let mut entries = self.current_top_entries();
        if from >= entries.len() || to >= entries.len() || from == to {
            return;
        }
        let item = entries.remove(from);
        entries.insert(to, item);
        let keys: Vec<String> = entries.into_iter().map(|e| e.choice.key).collect();
        let key_set: HashSet<&str> = keys.iter().map(String::as_str).collect();
        let mut next_order = keys.clone();
        for existing in &self.draft.option_order {
            if !key_set.contains(existing.as_str()) {
                next_order.push(existing.clone());
            }
        }
        self.draft.option_order = next_order;
        self.emit_preview();
    }

    fn emit_preview(&self) {
        if let Some(ref cb) = self.on_preview {
            cb(&self.draft);
        }
    }

    fn refresh_window_title(&self) {
        let title = format!("AetherDrop — {}", Loc::t("Settings"));
        let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(wide.as_ptr()));
        }
    }

    fn refresh_palette(&mut self) {
        let sys = WindowsTheme::query();
        self.palette =
            ThemePalette::resolve(self.draft.theme, sys, self.draft.use_windows_accent);
        WindowsTheme::apply_window_backdrop(self.hwnd, self.palette.is_dark, false);
    }

    fn render(&mut self, hdc: windows::Win32::Graphics::Gdi::HDC, px_w: i32, px_h: i32) {
        self.width = (px_w as f32 / self.scale).max(460.0);
        self.height = (px_h as f32 / self.scale).max(340.0);
        self.hits.clear();
        self.wheel_disc_rect = None;

        let s = self.scale;
        let w = self.width;
        let h = self.height;
        let pal = self.palette;
        let sidebar_w = Self::sidebar_w(w);
        let body_bottom = h - Self::FOOTER_H;

        // Build responsive sidebar hit rects
        let mut nav_y = 76.0;
        let mut nav_layout: Vec<(Option<&'static str>, f32, NavTab, &'static str, &'static str, UiRect)> =
            Vec::new();
        for &(section, tab, glyph, label) in NAV_TABS {
            let mut sec_y = nav_y;
            if section.is_some() {
                sec_y = nav_y;
                nav_y += 24.0;
            }
            let item_rect = UiRect::new(10.0, nav_y, sidebar_w - 20.0, 36.0);
            self.hits.push((Hit::Nav(tab), item_rect));
            nav_layout.push((section, sec_y, tab, glyph, label, item_rect));
            nav_y += 40.0;
        }

        // Footer button rects sized dynamically to translated label widths
        let foot_y = body_bottom;
        let t_save_lbl = Loc::t("Save");
        let t_cancel_lbl = Loc::t("Cancel");
        let save_w = self.renderer.measure_button_width(&t_save_lbl, true, 88.0, 180.0);
        let cancel_w = self.renderer.measure_button_width(&t_cancel_lbl, false, 84.0, 180.0);
        let save_rect = UiRect::new(w - 20.0 - save_w, foot_y + 15.0, save_w, 32.0);
        let cancel_rect = UiRect::new(save_rect.x - 10.0 - cancel_w, foot_y + 15.0, cancel_w, 32.0);

        // Precompute current Wheel Editor slices before borrowing `self.hits` mutably
        let wheel_slices_view = if self.tab == NavTab::Wheel {
            Some(self.current_wheel_slices())
        } else {
            None
        };

        // Pre-layout responsive page controls & collect interactive hits
        let pad_x = if w < 740.0 { 16.0 } else { 32.0 };
        let content_x = sidebar_w + pad_x;
        let content_w = (w - sidebar_w - pad_x * 2.0).max(260.0);
        let mut b = PageBuilder {
            x: content_x,
            w: content_w,
            y: 24.0 - self.scroll_y,
            body_bottom,
            renderer: &self.renderer,
            items: Vec::new(),
            hits: &mut self.hits,
        };

        let page_title = match self.tab {
            NavTab::General => "General",
            NavTab::Appearance => "Appearance",
            NavTab::Shortcuts => "Shortcuts",
            NavTab::Keys => "Keys & Extra Tools",
            NavTab::Wheel => "Wheel",
            NavTab::Conversions => "Conversions",
            NavTab::Advanced => "Advanced & About",
        };
        b.heading(page_title);

        match self.tab {
            NavTab::General => {
                b.toggle(
                    "\u{EC50}",
                    "Work only in File Explorer",
                    "The wheel opens only for files dragged from File Explorer or the desktop.",
                    self.draft.work_only_in_explorer,
                    Hit::ToggleExplorerOnly,
                );
                b.toggle(
                    "\u{E759}",
                    "Steady clicks",
                    "Prevents tiny mouse wobbles from turning ordinary clicks into accidental drags.",
                    self.draft.safe_drag,
                    Hit::ToggleSteadyClicks,
                );
                b.toggle(
                    "\u{E7E8}",
                    "Launch at Windows sign-in",
                    "Start AetherDrop quietly in the notification area when you sign in.",
                    self.startup,
                    Hit::ToggleStartup,
                );
                b.toggle(
                    "\u{EA8F}",
                    "Show completion notifications",
                    "Show the modern result card when a conversion or tool finishes.",
                    self.draft.show_completion_notifications,
                    Hit::ToggleCompletionNotifs,
                );
                b.toggle(
                    "\u{E838}",
                    "Show new files in File Explorer",
                    "Automatically open and select the output file after each task.",
                    self.draft.reveal_when_done,
                    Hit::ToggleRevealDone,
                );
                b.toggle(
                    "\u{E7A7}",
                    "Undo button",
                    "Offer Undo on finished notifications to move generated outputs to the Recycle Bin.",
                    self.draft.offer_undo,
                    Hit::ToggleOfferUndo,
                );
                b.toggle(
                    "\u{EA8F}",
                    "Notifications",
                    "Master switch for non-error notifications. Errors are always shown.",
                    self.draft.notifications,
                    Hit::ToggleMasterNotifs,
                );
            }
            NavTab::Appearance => {
                let sel_theme = match self.draft.theme {
                    AppTheme::System => 0,
                    AppTheme::Light => 1,
                    AppTheme::Dark => 2,
                };
                b.theme_picker(sel_theme);

                let lang_sel = LANGS
                    .iter()
                    .position(|&(c, _)| c.eq_ignore_ascii_case(&self.draft.language))
                    .unwrap_or(0);
                b.segmented(
                    "\u{E774}",
                    "Language",
                    "Applies to wheel menus, operations, and notifications.",
                    LANGS.iter().map(|&(_, l)| l).collect(),
                    lang_sel,
                    312.0,
                    Hit::LangSeg,
                );

                let size_sel = match self.draft.wheel_size {
                    WheelSize::Small => 0,
                    WheelSize::Compact => 1,
                    WheelSize::Standard => 2,
                    WheelSize::Large => 3,
                };
                b.segmented(
                    "\u{E7F4}",
                    "Wheel size",
                    "Adjust the diameter of the radial wheel around your pointer.",
                    vec!["Small", "Compact", "Standard", "Large"],
                    size_sel,
                    328.0,
                    Hit::WheelSizeSeg,
                );

                b.toggle(
                    "\u{E727}",
                    "Glass look",
                    "Translucent frosted surfaces matching Windows 11 Acrylic design.",
                    self.draft.glass_look,
                    Hit::ToggleGlass,
                );
                b.toggle(
                    "\u{E771}",
                    "Use Windows accent color",
                    "Tint highlights with your system accent when contrast is high enough.",
                    self.draft.use_windows_accent,
                    Hit::ToggleWinAccent,
                );
                b.toggle(
                    "\u{E945}",
                    "Reduce motion",
                    "Minimize wheel bloom and toast slide animations.",
                    self.draft.reduce_motion,
                    Hit::ToggleReduceMotion,
                );
            }
            NavTab::Shortcuts => {
                let trig_sel = match self.draft.trigger_key {
                    TriggerKey::Shift => 0,
                    TriggerKey::Ctrl => 1,
                };
                b.segmented(
                    "\u{E765}",
                    "Wheel trigger key",
                    "Tap this key while dragging a file to open the wheel or cycle modes.",
                    vec!["Shift", "Ctrl"],
                    trig_sel,
                    160.0,
                    Hit::TriggerKeySeg,
                );

                let sc_sel = SHORTCUT_PRESETS
                    .iter()
                    .position(|s| s.eq_ignore_ascii_case(&self.draft.wheel_shortcut))
                    .unwrap_or(0);
                b.segmented(
                    "\u{E92E}",
                    "Keyboard shortcut",
                    "Open the wheel for copied files or links without dragging.",
                    SHORTCUT_PRESETS.to_vec(),
                    sc_sel,
                    340.0,
                    Hit::ShortcutSeg,
                );

                b.toggle(
                    "\u{E762}",
                    "Keep wheel open on centre release",
                    "Let go on the centre hub to switch into click mode instead of canceling.",
                    self.draft.keep_open_on_centre,
                    Hit::ToggleKeepOpen,
                );
                b.toggle(
                    "\u{E77F}",
                    "Use clipboard when nothing is selected",
                    "Open the wheel for a copied file, screenshot, or web link.",
                    self.draft.use_clipboard,
                    Hit::ToggleClipboard,
                );
                b.toggle(
                    "\u{E8C8}",
                    "Paste image or text as file",
                    "Press Ctrl+V in File Explorer to save a copied image or text as a file.",
                    self.draft.paste_as_file,
                    Hit::TogglePasteFile,
                );
                b.toggle(
                    "\u{E700}",
                    "Right-click Explorer menu",
                    "Show AetherDrop inside File Explorer's right-click context menu.",
                    self.draft.context_menu,
                    Hit::ToggleContextMenu,
                );
            }
            NavTab::Keys => {
                b.toggle(
                    "\u{E8C1}",
                    "Text from screen (OCR)",
                    "Press Ctrl+Alt+O to snip any area of the screen and extract text offline.",
                    self.draft.screen_text_on,
                    Hit::ToggleScreenText,
                );
                b.toggle(
                    "\u{E72E}",
                    "Input lock",
                    "Press Ctrl+Alt+L to lock keyboard input while cleaning or watching video.",
                    self.draft.input_lock_on,
                    Hit::ToggleInputLock,
                );
                b.toggle(
                    "\u{E962}",
                    "Lock mouse when Input Lock is active",
                    "Also block accidental clicks and cursor movement while locked.",
                    self.draft.input_lock_mouse,
                    Hit::ToggleInputLockMouse,
                );
                b.toggle(
                    "\u{E8B0}",
                    "Focus follows mouse",
                    "Automatically focus windows when the pointer rests over them.",
                    self.draft.focus_follows_mouse,
                    Hit::ToggleFocusFollowsMouse,
                );
                b.toggle(
                    "\u{E737}",
                    "Raise focused window to front",
                    "Bring the window under the cursor to the top when Focus follows mouse is on.",
                    self.draft.focus_raise,
                    Hit::ToggleFocusRaise,
                );
                b.toggle(
                    "\u{E8B4}",
                    "Move mouse to new windows",
                    "Center the pointer on newly opened windows automatically.",
                    self.draft.mouse_to_new_windows,
                    Hit::ToggleMouseToNew,
                );
            }
            NavTab::Wheel => {
                // 1. Interactive Wheel Editor card (click slice to disable/enable, drag to reorder, right-click group for sub-items)
                if !self.wheel_catalog.is_empty() {
                    let kind_labels: Vec<String> = self
                        .wheel_catalog
                        .iter()
                        .map(|c| Loc::t(c.title))
                        .collect();
                    let mode_list: Vec<OperationMode> = self
                        .wheel_catalog
                        .get(self.wheel_kind_idx)
                        .map(|c| c.modes.iter().map(|m| m.mode).collect())
                        .unwrap_or_default();
                    let mode_labels: Vec<String> = mode_list
                        .iter()
                        .map(|m| Loc::t(m.title()))
                        .collect();
                    let mode_sel = mode_list
                        .iter()
                        .position(|&m| m == self.wheel_mode)
                        .unwrap_or(0);
                    let (slices, in_subgroup, group_label) = wheel_slices_view
                        .unwrap_or_else(|| (Vec::new(), false, None));

                    let disc_rect = b.wheel_editor_card(
                        kind_labels,
                        self.wheel_kind_idx,
                        mode_labels,
                        mode_sel,
                        slices,
                        in_subgroup,
                        group_label,
                    );
                    self.wheel_disc_rect = Some(disc_rect);
                }

                // 2. Custom Orbit Elements (.bat scripts, console commands, open/share with specific apps)
                b.section_label("Custom Orbit elements");
                b.action_styled(
                    "\u{E710}",
                    "Custom Orbit elements",
                    "Add your own .bat scripts, console commands, or apps to send files to directly from the wheel.",
                    "Add element",
                    true,
                    Hit::BtnAddCustomAction,
                );

                if self.draft.custom_actions.is_empty() {
                    b.info_banner(
                        78.0,
                        "No custom elements yet",
                        "Click \"Add element\" to attach a .bat script, a console command, or a specific app to the Orbit wheel.",
                    );
                } else {
                    for (idx, ca) in self.draft.custom_actions.iter().enumerate() {
                        b.custom_action_card(idx, ca);
                    }
                }

                // 3. Wheel Extras
                b.section_label("Extras");
                b.toggle(
                    "\u{E71B}",
                    "Web link support",
                    "Open the Orbit wheel when dragging or copying video links (YouTube, Instagram, Facebook, X, TikTok).",
                    self.draft.link_support,
                    Hit::ToggleLinkSupport,
                );
                if self.draft.link_support {
                    b.folder_picker_card(
                        "\u{E8B7}",
                        "Video download folder",
                        self.draft.link_download_folder.as_deref(),
                        "Default (Downloads)",
                        Hit::BtnPickLinkFolder,
                        Hit::BtnResetLinkFolder,
                    );
                }
                b.toggle(
                    "\u{E81C}",
                    "Put last choice first",
                    "Promote your most recently used operation for each file type to 12 o'clock.",
                    self.draft.last_used_first,
                    Hit::ToggleLastUsedFirst,
                );
                b.toggle(
                    "\u{E9D9}",
                    "Show estimated output size",
                    "Estimate approximate converted file sizes in the centre hub while hovering.",
                    self.draft.show_size_estimates,
                    Hit::ToggleSizeEstimates,
                );
            }
            NavTab::Conversions => {
                let loc_sel = match self.draft.output_location {
                    OutputLocation::BesideOriginal => 0,
                    OutputLocation::Folder => 1,
                };
                b.segmented(
                    "\u{E8B7}",
                    "Output location",
                    "Originals are never overwritten; results get a safe name like photo (2).jpg.",
                    vec!["Beside original", "Custom folder"],
                    loc_sel,
                    240.0,
                    Hit::OutputLocSeg,
                );

                let q_sel = JPEG_QUALITIES
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, &q)| (q as i32 - self.draft.jpeg_quality as i32).abs())
                    .map(|(i, _)| i)
                    .unwrap_or(2);
                b.segmented(
                    "\u{EB9F}",
                    "JPEG quality",
                    "Used for JPG/JFIF conversions, PDF image embedding, and compression.",
                    vec!["75%", "85%", "92%", "100%"],
                    q_sel,
                    220.0,
                    Hit::JpegQualitySeg,
                );

                b.info_banner(
                    122.0,
                    "Built-in Capabilities (16 Providers · 100% Local)",
                    "Images: PNG, JPG, WebP, JFIF, BMP, TIFF, GIF, TGA, QOI, ICO, PNM, SVG, HEIC/AVIF · Video & Audio: MP4, WMV, MP3, M4A, WAV, WMA, FLAC, OGG, GIF, Trim, Compress, Snapshot, BPM · PDF: Create, Combine, Merge, Split, Rotate, Compress, Render PNG/JPG · Archives: ZIP, TAR, TAR.GZ · Tools: OCR, QR Reader, Metadata/GPS Strip, ExifTool, Restart Manager.",
                );
            }
            NavTab::Advanced => {
                b.toggle(
                    "\u{E9F9}",
                    "Detailed logging",
                    "Include full file paths in daily logs under %LOCALAPPDATA%\\AetherDrop\\logs.",
                    self.draft.detailed_logging,
                    Hit::ToggleDetailedLog,
                );
                b.action(
                    "\u{E895}",
                    "Settings sync code (ODS1.)",
                    "Export a compact portable code to transfer your AetherDrop setup to another PC.",
                    "Copy sync code",
                    Hit::BtnCopySyncCode,
                );
                b.action(
                    "\u{E777}",
                    "Reset all settings",
                    "Restore every option on all tabs back to AetherDrop's defaults.",
                    "Reset defaults",
                    Hit::BtnResetDefaults,
                );
                b.info_banner(
                    96.0,
                    "AetherDrop — Rust Native Edition v1.0.5",
                    "Native Win32 + Direct2D + DirectWrite · MIT License · Everything runs locally on your PC with zero telemetry and zero uploads.",
                );
                b.credits_card();
            }
        }

        let cy = b.y;
        let items = b.items;

        // Register footer hits LAST so no scrolled card can ever intercept Save or Cancel
        self.hits.push((Hit::BtnCancel, cancel_rect));
        self.hits.push((Hit::BtnSave, save_rect));

        let content_total = (cy + self.scroll_y) + 16.0;
        self.max_scroll = (content_total - body_bottom).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, self.max_scroll);

        let hovered = self.hovered;
        let active_tab = self.tab;
        let hidden_set: HashSet<String> = self.draft.hidden_options.iter().cloned().collect();
        let wheel_hover = self.wheel_hover;
        let wheel_dragging = self.wheel_dragging;
        let wheel_press_slice = self.wheel_press_slice;
        let wheel_drop_at = self.wheel_drop_at;
        let wheel_drag_pt = self.wheel_drag_pt;
        let status_text = self
            .status_flash
            .as_deref()
            .unwrap_or("Settings are saved atomically to settings.json and applied immediately.");

        self.renderer.paint_to_hdc(hdc, px_w, px_h, |r| {
            // Main background
            r.clear(pal.surface_base);

            // --- Left Navigation Sidebar ---
            let sidebar_bg = if pal.is_dark {
                ColorRgba::from_hex(0xFF17171C)
            } else {
                ColorRgba::from_hex(0xFFECECF1)
            };
            r.fill_rect(UiRect::new(0.0, 0.0, sidebar_w, body_bottom), sidebar_bg, s);
            r.draw_line(
                sidebar_w,
                0.0,
                sidebar_w,
                body_bottom,
                pal.stroke,
                1.0,
                s,
            );

            // Brand header in sidebar (AetherDrop spiral vortex emblem + title + prominent by Mitsu)
            r.draw_brand_emblem(32.0, 38.0, 14.5, s);
            r.draw_text(
                UiRect::new(54.0, 15.0, (sidebar_w - 62.0).max(80.0), 21.0),
                "AetherDrop",
                15.5,
                D2dRenderer::text_semibold(),
                pal.text_primary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_text(
                UiRect::new(54.0, 36.0, (sidebar_w - 62.0).max(80.0), 19.0),
                "by Mitsu",
                13.5,
                D2dRenderer::text_semibold(),
                pal.accent,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_text(
                UiRect::new(54.0, 54.0, (sidebar_w - 62.0).max(80.0), 14.0),
                "v1.0.5",
                10.5,
                D2dRenderer::text_regular(),
                tertiary_text(&pal),
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );

            for &(section, sec_y, tab, glyph, label, rect) in &nav_layout {
                if let Some(sec_name) = section {
                    let t_sec = Loc::t(sec_name);
                    r.draw_text(
                        UiRect::new(20.0, sec_y + 4.0, sidebar_w - 30.0, 16.0),
                        &t_sec,
                        10.0,
                        D2dRenderer::text_bold(),
                        tertiary_text(&pal),
                        D2dRenderer::align_left(),
                        D2dRenderer::valign_center(),
                        false,
                        s,
                    );
                }
                let is_sel = tab == active_tab;
                let is_hov = hovered == Hit::Nav(tab);
                if is_sel {
                    r.fill_round(rect, 7.0, pal.surface, s);
                    // Left accent indicator pill
                    r.fill_round(
                        UiRect::new(rect.x + 2.0, rect.y + 8.0, 3.0, rect.h - 16.0),
                        1.5,
                        pal.accent,
                        s,
                    );
                } else if is_hov {
                    r.fill_round(rect, 7.0, hover_fill(&pal), s);
                }
                r.draw_glyph(
                    UiRect::new(rect.x + 12.0, rect.y, 22.0, rect.h),
                    glyph,
                    15.0,
                    if is_sel { pal.text_primary } else { pal.text_secondary },
                    s,
                );
                let t_label = Loc::t(label);
                r.draw_text(
                    UiRect::new(rect.x + 42.0, rect.y, rect.w - 48.0, rect.h),
                    &t_label,
                    13.5,
                    if is_sel {
                        D2dRenderer::text_semibold()
                    } else {
                        D2dRenderer::text_regular()
                    },
                    if is_sel { pal.text_primary } else { pal.text_secondary },
                    D2dRenderer::align_left(),
                    D2dRenderer::valign_center(),
                    false,
                    s,
                );
            }

            // --- Right Page Content ---
            for item in &items {
                match item {
                    PageWidget::Heading(rect, text) => {
                        if rect.y + rect.h > 0.0 && rect.y < body_bottom {
                            let t_text = Loc::t(text);
                            r.draw_text(
                                *rect,
                                &t_text,
                                22.0,
                                D2dRenderer::text_semibold(),
                                pal.text_primary,
                                D2dRenderer::align_left(),
                                D2dRenderer::valign_center(),
                                false,
                                s,
                            );
                        }
                    }
                    PageWidget::ToggleCard {
                        card,
                        sw,
                        glyph,
                        title,
                        hint,
                        on,
                        hit,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_title = Loc::t(title);
                        let t_hint = Loc::t(hint);
                        r.draw_card(*card, &pal, s);
                        r.draw_glyph(
                            UiRect::new(card.x + 14.0, card.y + 19.0, 26.0, 30.0),
                            glyph,
                            18.0,
                            pal.text_primary,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 13.0, card.w - 124.0, 21.0),
                            &t_title,
                            14.0,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 35.0, (card.w - 124.0).max(80.0), (card.h - 44.0).max(20.0)),
                            &t_hint,
                            12.0,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );
                        r.draw_toggle(*sw, *on, hovered == *hit, &pal, s);
                    }
                    PageWidget::SegmentedCard {
                        card,
                        seg,
                        wrapped_pills,
                        glyph,
                        title,
                        hint,
                        labels,
                        selected,
                        make_hit,
                        stacked,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_title = Loc::t(title);
                        let t_hint = Loc::t(hint);
                        let t_labels: Vec<String> = labels.iter().map(|l| Loc::t(l)).collect();
                        let t_refs: Vec<&str> = t_labels.iter().map(String::as_str).collect();
                        r.draw_card(*card, &pal, s);
                        r.draw_glyph(
                            UiRect::new(card.x + 14.0, card.y + 18.0, 26.0, 28.0),
                            glyph,
                            18.0,
                            pal.text_primary,
                            s,
                        );
                        let text_w = if *stacked {
                            (card.w - 68.0).max(80.0)
                        } else {
                            (seg.x - (card.x + 52.0) - 12.0).max(80.0)
                        };
                        let hint_h = if *stacked {
                            (seg.y - (card.y + 34.0) - 6.0).max(20.0)
                        } else {
                            (card.h - 42.0).max(20.0)
                        };
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 12.0, text_w, 21.0),
                            &t_title,
                            14.0,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 34.0, text_w, hint_h),
                            &t_hint,
                            12.0,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );
                        if let Some(pills) = wrapped_pills {
                            for (i, pr) in pills.iter().enumerate() {
                                let is_sel = i == *selected;
                                let is_hov = hovered == make_hit(i);
                                let bg = if is_sel {
                                    pal.accent
                                } else if is_hov {
                                    hover_fill(&pal)
                                } else {
                                    subtle_fill(&pal)
                                };
                                r.fill_round(*pr, 6.0, bg, s);
                                let fg = if is_sel {
                                    pal.on_accent
                                } else {
                                    pal.text_primary
                                };
                                r.draw_text(
                                    *pr,
                                    &t_labels[i],
                                    12.0,
                                    if is_sel {
                                        D2dRenderer::text_semibold()
                                    } else {
                                        D2dRenderer::text_regular()
                                    },
                                    fg,
                                    D2dRenderer::align_center(),
                                    D2dRenderer::valign_center(),
                                    false,
                                    s,
                                );
                            }
                        } else {
                            let hov_idx = (0..labels.len()).find(|&i| hovered == make_hit(i));
                            r.draw_segmented(*seg, &t_refs, *selected, hov_idx, &pal, s);
                        }
                    }
                    PageWidget::SectionLabel(rect, text) => {
                        if rect.y + rect.h > 0.0 && rect.y < body_bottom {
                            let t_text = Loc::t(text);
                            r.draw_text(
                                *rect,
                                &t_text,
                                13.0,
                                D2dRenderer::text_semibold(),
                                pal.text_secondary,
                                D2dRenderer::align_left(),
                                D2dRenderer::valign_center(),
                                false,
                                s,
                            );
                        }
                    }
                    PageWidget::ActionCard {
                        card,
                        btn,
                        glyph,
                        title,
                        hint,
                        btn_label,
                        accent,
                        hit,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_title = Loc::t(title);
                        let t_hint = Loc::t(hint);
                        let t_btn = Loc::t(btn_label);
                        r.draw_card(*card, &pal, s);
                        r.draw_glyph(
                            UiRect::new(card.x + 14.0, card.y + 19.0, 26.0, 30.0),
                            glyph,
                            18.0,
                            pal.text_primary,
                            s,
                        );
                        let text_w = (btn.x - (card.x + 52.0) - 14.0).max(80.0);
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 13.0, text_w, 21.0),
                            &t_title,
                            14.0,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 35.0, text_w, (card.h - 44.0).max(20.0)),
                            &t_hint,
                            12.0,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );
                        r.draw_button(*btn, &t_btn, *accent, hovered == *hit, true, &pal, s);
                    }
                    PageWidget::FolderPickerCard {
                        card,
                        pick_btn,
                        reset_btn,
                        glyph,
                        title,
                        folder_display,
                        pick_hit,
                        reset_hit,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_title = Loc::t(title);
                        let t_pick = Loc::t("Choose folder…");
                        let t_reset = Loc::t("Reset");
                        r.draw_card(*card, &pal, s);
                        r.draw_glyph(
                            UiRect::new(card.x + 14.0, card.y + 19.0, 26.0, 30.0),
                            glyph,
                            18.0,
                            pal.text_primary,
                            s,
                        );
                        let left_btn_x = reset_btn.map(|rb| rb.x).unwrap_or(pick_btn.x);
                        let text_w = (left_btn_x - (card.x + 52.0) - 14.0).max(80.0);
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 13.0, text_w, 21.0),
                            &t_title,
                            14.0,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 35.0, text_w, (card.h - 44.0).max(20.0)),
                            folder_display,
                            12.0,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );
                        if let Some(rb) = reset_btn {
                            r.draw_button(*rb, &t_reset, false, hovered == *reset_hit, true, &pal, s);
                        }
                        r.draw_button(*pick_btn, &t_pick, false, hovered == *pick_hit, true, &pal, s);
                    }
                    PageWidget::WheelEditorCard {
                        card,
                        hint_h,
                        kind_pills,
                        kind_sel,
                        mode_seg,
                        mode_labels,
                        mode_sel,
                        disc,
                        slices,
                        in_subgroup,
                        group_label,
                        reset_btn,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        r.draw_card(*card, &pal, s);

                        // Card header
                        let t_title = Loc::t("Customize slices");
                        let t_hint = Loc::t("Click any slice to disable or enable it. Drag a slice to reorder. Right-click a group (• • •) to edit items inside it.");
                        r.draw_text(
                            UiRect::new(card.x + 16.0, card.y + 14.0, card.w - 32.0, 22.0),
                            &t_title,
                            14.5,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 16.0, card.y + 36.0, card.w - 32.0, *hint_h),
                            &t_hint,
                            11.5,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );

                        // Responsive wrapping kind pills (never clip or overlap on narrow windows)
                        for (i, (pill, label)) in kind_pills.iter().enumerate() {
                            let is_sel = i == *kind_sel;
                            let is_hov = hovered == Hit::WheelKindSeg(i);
                            if is_sel {
                                r.fill_round(*pill, 6.0, pal.accent, s);
                            } else {
                                r.fill_round(
                                    *pill,
                                    6.0,
                                    if is_hov { hover_fill(&pal) } else { subtle_fill(&pal) },
                                    s,
                                );
                                r.stroke_round(*pill, 6.0, pal.stroke, 1.0, s);
                            }
                            r.draw_text(
                                *pill,
                                label,
                                12.0,
                                if is_sel {
                                    D2dRenderer::text_semibold()
                                } else {
                                    D2dRenderer::text_regular()
                                },
                                if is_sel { pal.on_accent } else { pal.text_primary },
                                D2dRenderer::align_center(),
                                D2dRenderer::valign_center(),
                                false,
                                s,
                            );
                        }

                        // Mode segmented control
                        let mode_refs: Vec<&str> = mode_labels.iter().map(String::as_str).collect();
                        let mode_hov = (0..mode_labels.len())
                            .find(|&i| hovered == Hit::WheelModeSeg(i));
                        r.draw_segmented(*mode_seg, &mode_refs, *mode_sel, mode_hov, &pal, s);

                        // Interactive radial wheel disc
                        let k = disc.w.min(disc.h) / WheelGeometry::DISC;
                        let cx = disc.x + disc.w / 2.0;
                        let cy = disc.y + disc.h / 2.0;

                        r.fill_circle(cx, cy, WheelGeometry::DISC_R * k, pal.wheel_base, s);
                        r.stroke_circle(
                            cx,
                            cy,
                            WheelGeometry::DISC_R * k,
                            pal.wheel_segment_text.with_alpha(0.20),
                            1.0,
                            s,
                        );

                        // While dragging a top-level slice, preview the reordered arrangement live
                        let active_drag = wheel_dragging
                            && !*in_subgroup
                            && wheel_press_slice.is_some()
                            && wheel_drop_at.is_some();
                        let mut display_slices = slices.clone();
                        if active_drag {
                            if let (Some(from), Some(to)) = (wheel_press_slice, wheel_drop_at) {
                                if from < display_slices.len() && to < display_slices.len() {
                                    let moved = display_slices.remove(from);
                                    display_slices.insert(to, moved);
                                }
                            }
                        }

                        let n = display_slices.len();
                        let ro = (WheelGeometry::OUTER_R - WheelGeometry::CORNER / 2.0) * k;
                        let ri = (WheelGeometry::INNER_R + WheelGeometry::CORNER / 2.0) * k;
                        let gap_pad = (WheelGeometry::GAP / 2.0 + WheelGeometry::CORNER / 2.0) * k;

                        for (i, (choice, has_members)) in display_slices.iter().enumerate() {
                            let is_hidden = hidden_set.contains(&choice.key);
                            let is_moving = active_drag && wheel_drop_at == Some(i);
                            let is_hov = is_moving
                                || (!active_drag && wheel_hover == HitResult::Segment(i));
                            let (start_a, end_a, mid_a) = WheelGeometry::slice_angles(i, n);

                            if is_hidden {
                                let dash_color = pal
                                    .wheel_segment_text
                                    .with_alpha(if is_hov { 0.72 } else { 0.36 });
                                r.draw_wheel_sector(
                                    cx,
                                    cy,
                                    ri,
                                    ro,
                                    start_a,
                                    end_a,
                                    gap_pad,
                                    n == 1,
                                    None,
                                    Some((dash_color, 1.5, true)),
                                    s,
                                );
                            } else {
                                let fill_col = if is_hov {
                                    blend_color(pal.wheel_segment, pal.accent, 0.22)
                                } else {
                                    pal.wheel_segment
                                };
                                let stroke_col = if is_hov {
                                    pal.accent
                                } else {
                                    pal.wheel_segment
                                };
                                let stroke_w = if is_moving {
                                    2.8
                                } else if is_hov {
                                    2.0
                                } else {
                                    WheelGeometry::CORNER * k * 0.72
                                };
                                r.draw_wheel_sector(
                                    cx,
                                    cy,
                                    ri,
                                    ro,
                                    start_a,
                                    end_a,
                                    gap_pad,
                                    n == 1,
                                    Some(fill_col),
                                    Some((stroke_col, stroke_w, false)),
                                    s,
                                );
                            }

                            let lr = WheelGeometry::LABEL_R * k;
                            let lx = cx + mid_a.cos() * lr;
                            let ly = cy + mid_a.sin() * lr;
                            let ink = pal
                                .wheel_segment_text
                                .with_alpha(if is_hidden { 0.44 } else { 1.0 });

                            if is_hidden {
                                r.draw_glyph(
                                    UiRect::new(lx - 14.0, ly - 22.0, 28.0, 16.0),
                                    "\u{ED1A}",
                                    12.0,
                                    ink,
                                    s,
                                );
                            } else if choice.is_custom {
                                // Subtle accent indicator dot for user-defined custom elements
                                r.fill_circle(lx, ly - 15.0, 2.8, pal.accent, s);
                            }

                            let font_sz = if n > 7 { 9.5 } else { 10.5 };
                            let label_y = if is_hidden {
                                ly - 5.0
                            } else if *has_members {
                                ly - 12.0
                            } else {
                                ly - 10.0
                            };
                            r.draw_text(
                                UiRect::new(lx - 34.0, label_y, 68.0, 22.0),
                                &choice.label,
                                font_sz,
                                D2dRenderer::text_semibold(),
                                ink,
                                D2dRenderer::align_center(),
                                D2dRenderer::valign_center(),
                                true,
                                s,
                            );

                            if *has_members && !is_hidden {
                                r.draw_text(
                                    UiRect::new(lx - 20.0, ly + 8.0, 40.0, 12.0),
                                    "• • •",
                                    7.5,
                                    D2dRenderer::text_regular(),
                                    ink.with_alpha(0.8),
                                    D2dRenderer::align_center(),
                                    D2dRenderer::valign_center(),
                                    false,
                                    s,
                                );
                            }
                        }

                        // Center hub
                        let hub_r = WheelGeometry::HUB_R * k;
                        r.fill_circle(cx, cy, hub_r, pal.wheel_hub, s);
                        r.stroke_circle(
                            cx,
                            cy,
                            hub_r,
                            if *in_subgroup && wheel_hover == HitResult::Hub {
                                pal.accent
                            } else {
                                pal.wheel_segment_text.with_alpha(0.16)
                            },
                            if *in_subgroup && wheel_hover == HitResult::Hub {
                                1.8
                            } else {
                                1.0
                            },
                            s,
                        );

                        let shown_count = slices
                            .iter()
                            .filter(|(c, _)| !hidden_set.contains(&c.key))
                            .count();
                        let big_txt = if n == 0 {
                            "—".to_string()
                        } else {
                            Loc::fmt(
                                "{0} of {1}",
                                &[&shown_count.to_string(), &n.to_string()],
                            )
                        };
                        let small_txt = if active_drag {
                            Loc::t("Drop to place it")
                        } else if *in_subgroup {
                            if let HitResult::Segment(idx) = wheel_hover {
                                if let Some((ch, _)) = slices.get(idx) {
                                    if hidden_set.contains(&ch.key) {
                                        Loc::t("Click to show")
                                    } else {
                                        Loc::t("Click to hide")
                                    }
                                } else {
                                    Loc::t("Click centre to go back")
                                }
                            } else {
                                Loc::t("Click centre to go back")
                            }
                        } else if let HitResult::Segment(idx) = wheel_hover {
                            if let Some((ch, _)) = slices.get(idx) {
                                if hidden_set.contains(&ch.key) {
                                    Loc::t("Click to show · drag to move")
                                } else {
                                    Loc::t("Click to hide · drag to move")
                                }
                            } else {
                                Loc::t("on the wheel")
                            }
                        } else {
                            Loc::t("on the wheel")
                        };

                        r.draw_text(
                            UiRect::new(cx - hub_r + 4.0, cy - 22.0, (hub_r - 4.0) * 2.0, 22.0),
                            &big_txt,
                            15.5,
                            D2dRenderer::text_semibold(),
                            pal.wheel_segment_text,
                            D2dRenderer::align_center(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(cx - hub_r + 6.0, cy + 1.0, (hub_r - 6.0) * 2.0, 28.0),
                            &small_txt,
                            9.5,
                            D2dRenderer::text_regular(),
                            pal.wheel_segment_text.with_alpha(0.68),
                            D2dRenderer::align_center(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );

                        // Dragged slice floating pill under pointer
                        if active_drag {
                            if let Some(from) = wheel_press_slice {
                                if let Some((ch, _)) = slices.get(from) {
                                    let pill_w = (ch.label.len() as f32 * 7.5 + 24.0).clamp(64.0, 170.0);
                                    let pill = UiRect::new(
                                        wheel_drag_pt.0 + 12.0,
                                        wheel_drag_pt.1 + 12.0,
                                        pill_w,
                                        26.0,
                                    );
                                    r.fill_round(pill, 13.0, pal.accent, s);
                                    r.draw_text(
                                        pill,
                                        &ch.label,
                                        11.5,
                                        D2dRenderer::text_semibold(),
                                        pal.on_accent,
                                        D2dRenderer::align_center(),
                                        D2dRenderer::valign_center(),
                                        false,
                                        s,
                                    );
                                }
                            }
                        }

                        // Card bottom footer bar
                        let foot_line_y = reset_btn.y - 10.0;
                        r.draw_line(
                            card.x + 16.0,
                            foot_line_y,
                            card.x + card.w - 16.0,
                            foot_line_y,
                            pal.stroke,
                            1.0,
                            s,
                        );
                        let left_note = if let Some(ref gname) = group_label {
                            format!("{gname} · {}", Loc::t("Click centre to go back"))
                        } else {
                            Loc::t("Right-click a group (• • •) to edit its sub-items.")
                        };
                        r.draw_text(
                            UiRect::new(
                                card.x + 16.0,
                                reset_btn.y,
                                (reset_btn.x - card.x - 24.0).max(80.0),
                                reset_btn.h,
                            ),
                            &left_note,
                            11.5,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        let t_reset = Loc::t("Reset wheel");
                        r.draw_button(
                            *reset_btn,
                            &t_reset,
                            false,
                            hovered == Hit::BtnWheelReset,
                            true,
                            &pal,
                            s,
                        );
                    }
                    PageWidget::CustomActionCard {
                        card,
                        sw,
                        edit_btn,
                        del_btn,
                        index,
                        name,
                        badge,
                        meta,
                        target,
                        glyph,
                        enabled,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        r.draw_card(*card, &pal, s);
                        r.draw_glyph(
                            UiRect::new(card.x + 14.0, card.y + 20.0, 26.0, 30.0),
                            glyph,
                            18.0,
                            if *enabled {
                                pal.text_primary
                            } else {
                                tertiary_text(&pal)
                            },
                            s,
                        );

                        let right_edge = sw.x - 12.0;
                        let text_w = (right_edge - (card.x + 52.0)).max(90.0);

                        // Badge pill (BAT / CMD / APP)
                        let badge_rect = UiRect::new(card.x + 52.0, card.y + 13.0, 38.0, 18.0);
                        r.fill_round(
                            badge_rect,
                            4.0,
                            if *enabled {
                                pal.accent.with_alpha(0.16)
                            } else {
                                subtle_fill(&pal)
                            },
                            s,
                        );
                        r.draw_text(
                            badge_rect,
                            badge,
                            10.0,
                            D2dRenderer::text_bold(),
                            if *enabled {
                                pal.accent
                            } else {
                                tertiary_text(&pal)
                            },
                            D2dRenderer::align_center(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );

                        // Title next to badge
                        r.draw_text(
                            UiRect::new(
                                card.x + 96.0,
                                card.y + 11.0,
                                (text_w - 44.0).max(60.0),
                                21.0,
                            ),
                            name,
                            14.0,
                            D2dRenderer::text_semibold(),
                            if *enabled {
                                pal.text_primary
                            } else {
                                tertiary_text(&pal)
                            },
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );

                        // Target + meta line
                        let subtitle = if meta.is_empty() {
                            target.clone()
                        } else {
                            format!("{meta} · {target}")
                        };
                        r.draw_text(
                            UiRect::new(card.x + 52.0, card.y + 35.0, text_w, 24.0),
                            &subtitle,
                            11.5,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );

                        // Controls: Toggle switch + Edit + Delete
                        r.draw_toggle(
                            *sw,
                            *enabled,
                            hovered == Hit::ToggleCustomAction(*index),
                            &pal,
                            s,
                        );
                        let t_edit = Loc::t("Edit");
                        let t_del = Loc::t("Delete");
                        r.draw_button(
                            *edit_btn,
                            &t_edit,
                            false,
                            hovered == Hit::EditCustomAction(*index),
                            true,
                            &pal,
                            s,
                        );
                        r.draw_button(
                            *del_btn,
                            &t_del,
                            false,
                            hovered == Hit::DeleteCustomAction(*index),
                            true,
                            &pal,
                            s,
                        );
                    }
                    PageWidget::ThemePicker {
                        card,
                        rects,
                        selected,
                    } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_theme = Loc::t("Theme");
                        let t_sub = Loc::t("Changes preview instantly across AetherDrop's surfaces.");
                        r.draw_card(*card, &pal, s);
                        r.draw_text(
                            UiRect::new(card.x + 16.0, card.y + 14.0, card.w - 32.0, 21.0),
                            &t_theme,
                            14.0,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 16.0, card.y + 35.0, card.w - 32.0, 18.0),
                            &t_sub,
                            12.0,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        let names = ["System", "Light", "Dark"];
                        for i in 0..3 {
                            let tr = rects[i];
                            let is_sel = *selected == i;
                            let is_hov = hovered == Hit::ThemeCard(i);
                            r.fill_round(
                                tr,
                                8.0,
                                if is_hov { hover_fill(&pal) } else { subtle_fill(&pal) },
                                s,
                            );
                            let pv = UiRect::new(tr.x + 8.0, tr.y + 8.0, tr.w - 16.0, 62.0);
                            match i {
                                0 => {
                                    let left = UiRect::new(pv.x, pv.y, pv.w / 2.0, pv.h);
                                    let right = UiRect::new(pv.x + pv.w / 2.0, pv.y, pv.w / 2.0, pv.h);
                                    r.fill_rect(left, ColorRgba::from_hex(0xFFF3F3F6), s);
                                    r.fill_rect(right, ColorRgba::from_hex(0xFF1C1C21), s);
                                    r.fill_circle(pv.x + pv.w / 2.0, pv.y + pv.h / 2.0, 16.0, ColorRgba::from_hex(0xFFFFFFFF), s);
                                    r.fill_circle(pv.x + pv.w / 2.0, pv.y + pv.h / 2.0, 6.5, ColorRgba::from_hex(0xFF1C1C21), s);
                                }
                                1 => {
                                    r.fill_round(pv, 5.0, ColorRgba::from_hex(0xFFF3F3F6), s);
                                    r.fill_circle(pv.x + pv.w / 2.0, pv.y + pv.h / 2.0, 17.0, ColorRgba::from_hex(0xFFFFFFFF), s);
                                    r.fill_circle(pv.x + pv.w / 2.0, pv.y + pv.h / 2.0, 7.0, ColorRgba::from_hex(0xFF111114), s);
                                }
                                _ => {
                                    r.fill_round(pv, 5.0, ColorRgba::from_hex(0xFF1C1C21), s);
                                    r.fill_circle(pv.x + pv.w / 2.0, pv.y + pv.h / 2.0, 17.0, ColorRgba::from_hex(0xFF2F2F38), s);
                                    r.fill_circle(pv.x + pv.w / 2.0, pv.y + pv.h / 2.0, 7.0, ColorRgba::from_hex(0xFFF4F4F6), s);
                                }
                            }
                            let t_name = Loc::t(names[i]);
                            r.draw_text(
                                UiRect::new(tr.x, tr.y + 74.0, tr.w, 20.0),
                                &t_name,
                                12.5,
                                if is_sel {
                                    D2dRenderer::text_semibold()
                                } else {
                                    D2dRenderer::text_regular()
                                },
                                pal.text_primary,
                                D2dRenderer::align_center(),
                                D2dRenderer::valign_center(),
                                false,
                                s,
                            );
                            if is_sel {
                                r.stroke_round(tr, 8.0, pal.accent, 2.0, s);
                            } else {
                                r.stroke_round(tr, 8.0, pal.stroke, 1.0, s);
                            }
                        }
                    }
                    PageWidget::CreditsCard { card, link_btn } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_credits = Loc::t("Credits");
                        let t_origin = Loc::t("Based on OrbitDrop by Mohammed Essam.");
                        let is_hov = hovered == Hit::BtnOpenGitHub;
                        r.draw_card(*card, &pal, s);
                        r.draw_brand_emblem(card.x + 36.0, card.y + card.h * 0.5, 20.0, s);
                        r.draw_text(
                            UiRect::new(card.x + 70.0, card.y + 11.0, (card.w - 86.0).max(100.0), 16.0),
                            &t_credits,
                            11.5,
                            D2dRenderer::text_semibold(),
                            tertiary_text(&pal),
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 70.0, card.y + 27.0, (card.w - 86.0).max(100.0), 28.0),
                            "by Mitsu",
                            20.0,
                            D2dRenderer::text_bold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(
                                card.x + 70.0,
                                card.y + 57.0,
                                (card.w - 86.0).max(100.0),
                                (link_btn.y - (card.y + 57.0) - 6.0).max(18.0),
                            ),
                            &t_origin,
                            12.5,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );
                        r.fill_round(
                            *link_btn,
                            6.0,
                            if is_hov {
                                pal.accent.with_alpha(0.20)
                            } else {
                                pal.accent.with_alpha(0.11)
                            },
                            s,
                        );
                        r.stroke_round(
                            *link_btn,
                            6.0,
                            pal.accent.with_alpha(if is_hov { 0.55 } else { 0.28 }),
                            1.0,
                            s,
                        );
                        r.draw_text(
                            *link_btn,
                            "GitHub · github.com/xyris-co/aetherdrop ↗",
                            12.0,
                            D2dRenderer::text_semibold(),
                            pal.accent,
                            D2dRenderer::align_center(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                    }
                    PageWidget::InfoBanner { card, title, body } => {
                        if card.y + card.h < 0.0 || card.y > body_bottom {
                            continue;
                        }
                        let t_title = Loc::t(title);
                        let t_body = Loc::t(body);
                        r.draw_card(*card, &pal, s);
                        r.draw_text(
                            UiRect::new(card.x + 16.0, card.y + 12.0, card.w - 32.0, 22.0),
                            &t_title,
                            13.5,
                            D2dRenderer::text_semibold(),
                            pal.text_primary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_center(),
                            false,
                            s,
                        );
                        r.draw_text(
                            UiRect::new(card.x + 16.0, card.y + 36.0, card.w - 32.0, card.h - 44.0),
                            &t_body,
                            12.0,
                            D2dRenderer::text_regular(),
                            pal.text_secondary,
                            D2dRenderer::align_left(),
                            D2dRenderer::valign_top(),
                            true,
                            s,
                        );
                    }
                }
            }

            // --- Pinned Footer ---
            let t_status = Loc::t(status_text);
            r.fill_rect(UiRect::new(0.0, foot_y, w, Self::FOOTER_H), pal.surface, s);
            r.draw_line(0.0, foot_y, w, foot_y, pal.stroke, 1.0, s);
            r.draw_text(
                UiRect::new(24.0, foot_y + 14.0, (cancel_rect.x - 36.0).max(100.0), 34.0),
                &t_status,
                12.0,
                D2dRenderer::text_regular(),
                pal.text_secondary,
                D2dRenderer::align_left(),
                D2dRenderer::valign_center(),
                false,
                s,
            );
            r.draw_button(
                cancel_rect,
                &t_cancel_lbl,
                false,
                hovered == Hit::BtnCancel,
                true,
                &pal,
                s,
            );
            r.draw_button(
                save_rect,
                &t_save_lbl,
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

enum ClickOutcome {
    Stay,
    Close,
    OpenAddCustom(HWND, AppTheme, bool),
    OpenEditCustom(HWND, usize, CustomWheelAction, AppTheme, bool),
    PickLinkDownloadFolder(HWND),
    OpenUrl(&'static str),
}

impl SettingsState {
    fn handle_click(&mut self, hit: Hit) -> ClickOutcome {
        self.status_flash = None;
        let mut changed_draft = true;
        match hit {
            Hit::None => {
                changed_draft = false;
            }
            Hit::Nav(t) => {
                self.tab = t;
                self.scroll_y = 0.0;
                self.wheel_group_key = None;
                self.wheel_hover = HitResult::Outside;
                changed_draft = false;
            }
            Hit::ToggleExplorerOnly => self.draft.work_only_in_explorer = !self.draft.work_only_in_explorer,
            Hit::ToggleSteadyClicks => self.draft.safe_drag = !self.draft.safe_drag,
            Hit::ToggleStartup => self.startup = !self.startup,
            Hit::ToggleCompletionNotifs => {
                self.draft.show_completion_notifications = !self.draft.show_completion_notifications;
            }
            Hit::ToggleRevealDone => self.draft.reveal_when_done = !self.draft.reveal_when_done,
            Hit::ToggleOfferUndo => self.draft.offer_undo = !self.draft.offer_undo,
            Hit::ToggleMasterNotifs => self.draft.notifications = !self.draft.notifications,

            Hit::ThemeCard(i) => {
                self.draft.theme = match i {
                    1 => AppTheme::Light,
                    2 => AppTheme::Dark,
                    _ => AppTheme::System,
                };
                self.refresh_palette();
            }
            Hit::LangSeg(i) => {
                if let Some(&(code, _)) = LANGS.get(i) {
                    self.draft.language = code.to_string();
                    Loc::set_language(&self.draft.language);
                    self.refresh_window_title();
                    self.rebuild_wheel_catalog();
                }
            }
            Hit::ToggleGlass => self.draft.glass_look = !self.draft.glass_look,
            Hit::ToggleWinAccent => {
                self.draft.use_windows_accent = !self.draft.use_windows_accent;
                self.refresh_palette();
            }
            Hit::WheelSizeSeg(i) => {
                self.draft.wheel_size = match i {
                    0 => WheelSize::Small,
                    1 => WheelSize::Compact,
                    3 => WheelSize::Large,
                    _ => WheelSize::Standard,
                };
            }
            Hit::ToggleReduceMotion => self.draft.reduce_motion = !self.draft.reduce_motion,

            Hit::TriggerKeySeg(i) => {
                self.draft.trigger_key = if i == 1 {
                    TriggerKey::Ctrl
                } else {
                    TriggerKey::Shift
                };
            }
            Hit::ShortcutSeg(i) => {
                if let Some(&sc) = SHORTCUT_PRESETS.get(i) {
                    self.draft.wheel_shortcut = sc.to_string();
                }
            }
            Hit::ToggleKeepOpen => self.draft.keep_open_on_centre = !self.draft.keep_open_on_centre,
            Hit::ToggleClipboard => self.draft.use_clipboard = !self.draft.use_clipboard,
            Hit::TogglePasteFile => self.draft.paste_as_file = !self.draft.paste_as_file,
            Hit::ToggleContextMenu => self.draft.context_menu = !self.draft.context_menu,

            Hit::ToggleScreenText => self.draft.screen_text_on = !self.draft.screen_text_on,
            Hit::ToggleInputLock => self.draft.input_lock_on = !self.draft.input_lock_on,
            Hit::ToggleInputLockMouse => self.draft.input_lock_mouse = !self.draft.input_lock_mouse,
            Hit::ToggleFocusFollowsMouse => {
                self.draft.focus_follows_mouse = !self.draft.focus_follows_mouse;
            }
            Hit::ToggleFocusRaise => self.draft.focus_raise = !self.draft.focus_raise,
            Hit::ToggleMouseToNew => self.draft.mouse_to_new_windows = !self.draft.mouse_to_new_windows,

            Hit::WheelKindSeg(i) => {
                changed_draft = false;
                if i < self.wheel_catalog.len() {
                    self.wheel_kind_idx = i;
                    self.wheel_group_key = None;
                    self.ensure_valid_wheel_mode();
                }
            }
            Hit::WheelModeSeg(i) => {
                changed_draft = false;
                if let Some(cat) = self.wheel_catalog.get(self.wheel_kind_idx) {
                    if let Some(sec) = cat.modes.get(i) {
                        self.wheel_mode = sec.mode;
                        self.wheel_group_key = None;
                    }
                }
            }
            Hit::BtnWheelReset => {
                self.draft.hidden_options.clear();
                self.draft.option_order.clear();
                self.wheel_group_key = None;
                self.status_flash = Some("Wheel reset to defaults.".into());
            }
            Hit::BtnAddCustomAction => {
                return ClickOutcome::OpenAddCustom(
                    self.hwnd,
                    self.draft.theme,
                    self.draft.use_windows_accent,
                );
            }
            Hit::ToggleCustomAction(idx) => {
                if let Some(ca) = self.draft.custom_actions.get_mut(idx) {
                    ca.enabled = !ca.enabled;
                    self.rebuild_wheel_catalog();
                } else {
                    changed_draft = false;
                }
            }
            Hit::EditCustomAction(idx) => {
                if let Some(ca) = self.draft.custom_actions.get(idx).cloned() {
                    return ClickOutcome::OpenEditCustom(
                        self.hwnd,
                        idx,
                        ca,
                        self.draft.theme,
                        self.draft.use_windows_accent,
                    );
                }
                changed_draft = false;
            }
            Hit::DeleteCustomAction(idx) => {
                if idx < self.draft.custom_actions.len() {
                    let removed = self.draft.custom_actions.remove(idx);
                    let op_id = removed.op_id();
                    self.draft.hidden_options.retain(|k| k != &op_id);
                    self.draft.option_order.retain(|k| k != &op_id);
                    self.rebuild_wheel_catalog();
                    self.status_flash = Some("Custom element removed.".into());
                } else {
                    changed_draft = false;
                }
            }
            Hit::ToggleLinkSupport => self.draft.link_support = !self.draft.link_support,
            Hit::BtnPickLinkFolder => {
                return ClickOutcome::PickLinkDownloadFolder(self.hwnd);
            }
            Hit::BtnResetLinkFolder => {
                self.draft.link_download_folder = None;
                self.status_flash = Some("Download folder updated.".into());
            }
            Hit::ToggleLastUsedFirst => self.draft.last_used_first = !self.draft.last_used_first,
            Hit::ToggleSizeEstimates => self.draft.show_size_estimates = !self.draft.show_size_estimates,

            Hit::OutputLocSeg(i) => {
                self.draft.output_location = if i == 1 {
                    OutputLocation::Folder
                } else {
                    OutputLocation::BesideOriginal
                };
            }
            Hit::JpegQualitySeg(i) => {
                if let Some(&q) = JPEG_QUALITIES.get(i) {
                    self.draft.jpeg_quality = q;
                }
            }

            Hit::ToggleDetailedLog => self.draft.detailed_logging = !self.draft.detailed_logging,
            Hit::BtnCopySyncCode => {
                changed_draft = false;
                if let Ok(code) = SettingsSync::export_code(&self.draft) {
                    let shell = aetherdrop_windows::WinShellIntegration::new();
                    let _ = aetherdrop_core::ShellIntegration::set_clipboard_text(&shell, &code);
                    self.status_flash = Some("Copied ODS1. settings sync code to clipboard.".into());
                }
            }
            Hit::BtnResetDefaults => {
                self.draft = AppSettings::default();
                self.startup = false;
                Loc::set_language(&self.draft.language);
                self.refresh_window_title();
                self.refresh_palette();
                self.wheel_group_key = None;
                self.rebuild_wheel_catalog();
                self.status_flash = Some("Defaults restored. Click Save to apply.".into());
            }
            Hit::BtnOpenGitHub => {
                return ClickOutcome::OpenUrl(aetherdrop_infrastructure::GITHUB_URL);
            }
            Hit::BtnCancel => {
                Loc::set_language(&self.initial_lang);
                self.result = None;
                self.done = true;
                return ClickOutcome::Close;
            }
            Hit::BtnSave => {
                self.draft.normalize();
                self.result = Some((self.draft.clone(), self.startup));
                self.done = true;
                return ClickOutcome::Close;
            }
        }
        if changed_draft {
            self.emit_preview();
        }
        ClickOutcome::Stay
    }
}

struct PageBuilder<'a> {
    x: f32,
    w: f32,
    y: f32,
    body_bottom: f32,
    renderer: &'a D2dRenderer,
    items: Vec<PageWidget>,
    hits: &'a mut Vec<(Hit, UiRect)>,
}

impl PageBuilder<'_> {
    fn push_clipped_hit(&mut self, hit: Hit, rect: UiRect) {
        let top = rect.y.max(0.0);
        let bottom = (rect.y + rect.h).min(self.body_bottom);
        if bottom > top {
            self.hits.push((hit, UiRect::new(rect.x, top, rect.w, bottom - top)));
        }
    }

    fn heading(&mut self, text: &'static str) {
        self.items
            .push(PageWidget::Heading(UiRect::new(self.x, self.y, self.w, 32.0), text));
        self.y += 44.0;
    }

    fn section_label(&mut self, text: &'static str) {
        self.y += 6.0;
        self.items
            .push(PageWidget::SectionLabel(UiRect::new(self.x + 2.0, self.y, self.w - 4.0, 22.0), text));
        self.y += 28.0;
    }

    fn toggle(
        &mut self,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        on: bool,
        hit: Hit,
    ) {
        let t_hint = Loc::t(hint);
        let hint_h = self.renderer.measure_text_height(
            &t_hint,
            12.0,
            D2dRenderer::text_regular(),
            (self.w - 124.0).max(80.0),
        );
        let card_h = (36.0 + hint_h + 14.0).max(68.0);
        let card = UiRect::new(self.x, self.y, self.w, card_h);
        let sw = UiRect::new(card.x + card.w - 58.0, card.y + (card_h - 20.0) / 2.0, 42.0, 20.0);
        self.push_clipped_hit(hit, card);
        self.items.push(PageWidget::ToggleCard {
            card,
            sw,
            glyph,
            title,
            hint,
            on,
            hit,
        });
        self.y += card_h + 8.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn segmented(
        &mut self,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        labels: Vec<&'static str>,
        selected: usize,
        min_seg_w: f32,
        make_hit: fn(usize) -> Hit,
    ) {
        let t_labels: Vec<String> = labels.iter().map(|l| Loc::t(l)).collect();
        let t_refs: Vec<&str> = t_labels.iter().map(String::as_str).collect();
        let t_hint = Loc::t(hint);

        let natural_seg_w = self.renderer.measure_segmented_width(&t_refs).max(min_seg_w);
        let avail_w = (self.w - 32.0).max(140.0);
        let needs_wrap = natural_seg_w > avail_w && labels.len() > 2;
        let stacked = needs_wrap || self.w < natural_seg_w + 260.0;

        let (card_h, seg, wrapped_pills) = if needs_wrap {
            let text_w = (self.w - 68.0).max(80.0);
            let hint_h = self.renderer.measure_text_height(
                &t_hint,
                12.0,
                D2dRenderer::text_regular(),
                text_w,
            );
            let start_y = self.y + 38.0 + hint_h + 8.0;
            let pill_h = 28.0;
            let gap_x = 6.0;
            let gap_y = 6.0;
            let mut pills = Vec::with_capacity(t_labels.len());
            let mut cur_x = self.x + 16.0;
            let mut cur_y = start_y;
            let max_x = self.x + 16.0 + avail_w;
            for lbl in &t_labels {
                let tw = self.renderer.measure_text_width(
                    lbl,
                    12.0,
                    D2dRenderer::text_semibold(),
                );
                let pw = (tw + 20.0).clamp(40.0, avail_w);
                if cur_x > self.x + 16.0 && cur_x + pw > max_x + 0.5 {
                    cur_x = self.x + 16.0;
                    cur_y += pill_h + gap_y;
                }
                pills.push(UiRect::new(cur_x, cur_y, pw, pill_h));
                cur_x += pw + gap_x;
            }
            let total_pills_h = (cur_y + pill_h) - start_y;
            let s_rect = UiRect::new(self.x + 16.0, start_y, avail_w, total_pills_h);
            let h = (start_y + total_pills_h + 12.0) - self.y;
            (h, s_rect, Some(pills))
        } else if stacked {
            let text_w = (self.w - 68.0).max(80.0);
            let hint_h = self.renderer.measure_text_height(
                &t_hint,
                12.0,
                D2dRenderer::text_regular(),
                text_w,
            );
            let seg_y = self.y + 38.0 + hint_h + 8.0;
            let seg_w = natural_seg_w.clamp(160.0, avail_w);
            let s_rect = UiRect::new(self.x + 16.0, seg_y, seg_w, 32.0);
            let h = (seg_y + 32.0 + 12.0) - self.y;
            (h, s_rect, None)
        } else {
            let seg_w = natural_seg_w.min((self.w - 250.0).max(140.0));
            let text_w = (self.w - seg_w - 80.0).max(120.0);
            let hint_h = self.renderer.measure_text_height(
                &t_hint,
                12.0,
                D2dRenderer::text_regular(),
                text_w,
            );
            let h = (36.0 + hint_h + 14.0).max(72.0);
            let s_rect = UiRect::new(
                self.x + self.w - seg_w - 16.0,
                self.y + (h - 32.0) / 2.0,
                seg_w,
                32.0,
            );
            (h, s_rect, None)
        };

        let card = UiRect::new(self.x, self.y, self.w, card_h);
        if let Some(ref pills) = wrapped_pills {
            for (i, r) in pills.iter().enumerate() {
                self.push_clipped_hit(make_hit(i), *r);
            }
        } else {
            let seg_rects = self.renderer.layout_segmented_rects(seg, &t_refs);
            for (i, r) in seg_rects.into_iter().enumerate() {
                self.push_clipped_hit(make_hit(i), r);
            }
        }
        self.items.push(PageWidget::SegmentedCard {
            card,
            seg,
            wrapped_pills,
            glyph,
            title,
            hint,
            labels,
            selected,
            make_hit,
            stacked,
        });
        self.y += card_h + 8.0;
    }

    fn action(
        &mut self,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        btn_label: &'static str,
        hit: Hit,
    ) {
        self.action_styled(glyph, title, hint, btn_label, false, hit);
    }

    fn action_styled(
        &mut self,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        btn_label: &'static str,
        accent: bool,
        hit: Hit,
    ) {
        let t_btn = Loc::t(btn_label);
        let max_btn_w = (self.w * 0.42).max(132.0);
        let btn_w = self
            .renderer
            .measure_button_width(&t_btn, accent, 106.0, max_btn_w);
        let text_w = (self.w - 52.0 - btn_w - 30.0).max(90.0);
        let t_hint = Loc::t(hint);
        let hint_h = self
            .renderer
            .measure_text_height(&t_hint, 12.0, D2dRenderer::text_regular(), text_w);
        let card_h = (36.0 + hint_h + 14.0).max(68.0);
        let card = UiRect::new(self.x, self.y, self.w, card_h);
        let btn = UiRect::new(
            card.x + card.w - btn_w - 16.0,
            card.y + (card_h - 32.0) / 2.0,
            btn_w,
            32.0,
        );
        self.push_clipped_hit(hit, btn);
        self.items.push(PageWidget::ActionCard {
            card,
            btn,
            glyph,
            title,
            hint,
            btn_label,
            accent,
            hit,
        });
        self.y += card_h + 8.0;
    }

    fn folder_picker_card(
        &mut self,
        glyph: &'static str,
        title: &'static str,
        current_folder: Option<&str>,
        default_label_key: &'static str,
        pick_hit: Hit,
        reset_hit: Hit,
    ) {
        let custom_path = current_folder
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let folder_display = match custom_path {
            Some(p) => p.to_string(),
            None => Loc::t(default_label_key),
        };
        let t_pick = Loc::t("Choose folder…");
        let max_btn_w = (self.w * 0.38).max(132.0);
        let pick_w = self
            .renderer
            .measure_button_width(&t_pick, false, 108.0, max_btn_w);
        let reset_w = if custom_path.is_some() {
            Some(
                self.renderer
                    .measure_button_width(&Loc::t("Reset"), false, 68.0, 130.0),
            )
        } else {
            None
        };
        let total_btns_w = pick_w + reset_w.map(|rw| rw + 8.0).unwrap_or(0.0);
        let text_w = (self.w - 52.0 - total_btns_w - 30.0).max(90.0);
        let hint_h = self.renderer.measure_text_height(
            &folder_display,
            12.0,
            D2dRenderer::text_regular(),
            text_w,
        );
        let card_h = (36.0 + hint_h + 14.0).max(68.0);
        let card = UiRect::new(self.x, self.y, self.w, card_h);
        let btn_y = card.y + (card_h - 32.0) / 2.0;
        let pick_btn = UiRect::new(card.x + card.w - pick_w - 16.0, btn_y, pick_w, 32.0);
        let reset_btn = reset_w.map(|rw| UiRect::new(pick_btn.x - rw - 8.0, btn_y, rw, 32.0));
        if let Some(rb) = reset_btn {
            self.push_clipped_hit(reset_hit, rb);
        }
        self.push_clipped_hit(pick_hit, pick_btn);
        self.items.push(PageWidget::FolderPickerCard {
            card,
            pick_btn,
            reset_btn,
            glyph,
            title,
            folder_display,
            pick_hit,
            reset_hit,
        });
        self.y += card_h + 8.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn wheel_editor_card(
        &mut self,
        kind_labels: Vec<String>,
        kind_sel: usize,
        mode_labels: Vec<String>,
        mode_sel: usize,
        slices: Vec<(WheelChoice, bool)>,
        in_subgroup: bool,
        group_label: Option<String>,
    ) -> UiRect {
        let avail_w = (self.w - 32.0).max(160.0);
        let t_hint = Loc::t("Click any slice to disable or enable it. Drag a slice to reorder. Right-click a group (• • •) to edit items inside it.");
        let hint_h = self
            .renderer
            .measure_text_height(&t_hint, 11.5, D2dRenderer::text_regular(), avail_w)
            .max(24.0);
        let pills_start_y = self.y + 40.0 + hint_h + 4.0;

        // Lay out category pills using exact DirectWrite text widths across centered rows
        let pill_h = 28.0;
        let pill_gap_x = 6.0;
        let pill_gap_y = 6.0;
        let mut rows: Vec<Vec<(usize, f32, String)>> = Vec::new();
        let mut cur_row: Vec<(usize, f32, String)> = Vec::new();
        let mut cur_w = 0.0f32;
        for (i, label) in kind_labels.into_iter().enumerate() {
            let pw = (self
                .renderer
                .measure_text_width(&label, 12.0, D2dRenderer::text_semibold())
                + 24.0)
                .clamp(54.0, avail_w);
            let add_w = if cur_row.is_empty() { pw } else { pill_gap_x + pw };
            if !cur_row.is_empty() && cur_w + add_w > avail_w {
                rows.push(std::mem::take(&mut cur_row));
                cur_w = 0.0;
            }
            cur_w += if cur_row.is_empty() { pw } else { pill_gap_x + pw };
            cur_row.push((i, pw, label));
        }
        if !cur_row.is_empty() {
            rows.push(cur_row);
        }

        let mut kind_pills: Vec<(UiRect, String)> = Vec::new();
        let mut row_y = pills_start_y;
        for row in &rows {
            let total_w: f32 = row.iter().map(|(_, pw, _)| *pw).sum::<f32>()
                + pill_gap_x * (row.len().saturating_sub(1) as f32);
            let mut px = self.x + (self.w - total_w) / 2.0;
            for (idx, pw, label) in row {
                let r = UiRect::new(px, row_y, *pw, pill_h);
                self.push_clipped_hit(Hit::WheelKindSeg(*idx), r);
                kind_pills.push((r, label.clone()));
                px += *pw + pill_gap_x;
            }
            row_y += pill_h + pill_gap_y;
        }
        let kind_bottom_y = if rows.is_empty() {
            pills_start_y
        } else {
            row_y - pill_gap_y
        };

        let mode_refs: Vec<&str> = mode_labels.iter().map(String::as_str).collect();
        let mode_w = self
            .renderer
            .measure_segmented_width(&mode_refs)
            .clamp(160.0, avail_w);
        let mode_seg = UiRect::new(
            self.x + (self.w - mode_w) / 2.0,
            kind_bottom_y + 10.0,
            mode_w,
            30.0,
        );
        for (i, r) in self
            .renderer
            .layout_segmented_rects(mode_seg, &mode_refs)
            .into_iter()
            .enumerate()
        {
            self.push_clipped_hit(Hit::WheelModeSeg(i), r);
        }

        let disc_sz = (self.w - 48.0).clamp(240.0, 308.0);
        let disc = UiRect::new(
            self.x + (self.w - disc_sz) / 2.0,
            mode_seg.y + mode_seg.h + 14.0,
            disc_sz,
            disc_sz,
        );

        let card_h = (disc.y + disc.h + 18.0 + 48.0) - self.y;
        let card = UiRect::new(self.x, self.y, self.w, card_h);

        let reset_lbl = Loc::t("Reset wheel");
        let reset_w = self
            .renderer
            .measure_button_width(&reset_lbl, false, 108.0, 220.0);
        let reset_btn = UiRect::new(
            card.x + card.w - reset_w - 16.0,
            card.y + card.h - 40.0,
            reset_w,
            30.0,
        );
        self.push_clipped_hit(Hit::BtnWheelReset, reset_btn);

        self.items.push(PageWidget::WheelEditorCard {
            card,
            hint_h,
            kind_pills,
            kind_sel,
            mode_seg,
            mode_labels,
            mode_sel,
            disc,
            slices,
            in_subgroup,
            group_label,
            reset_btn,
        });
        self.y += card_h + 10.0;
        disc
    }

    fn custom_action_card(&mut self, index: usize, action: &CustomWheelAction) {
        let card = UiRect::new(self.x, self.y, self.w, 68.0);
        let del_w = self
            .renderer
            .measure_button_width(&Loc::t("Delete"), false, 64.0, 140.0);
        let edit_w = self
            .renderer
            .measure_button_width(&Loc::t("Edit"), false, 60.0, 140.0);
        let del_btn = UiRect::new(card.x + card.w - del_w - 14.0, card.y + 19.0, del_w, 30.0);
        let edit_btn = UiRect::new(del_btn.x - edit_w - 8.0, card.y + 19.0, edit_w, 30.0);
        let sw = UiRect::new(edit_btn.x - 54.0, card.y + 24.0, 42.0, 20.0);

        self.push_clipped_hit(Hit::ToggleCustomAction(index), sw);
        self.push_clipped_hit(Hit::EditCustomAction(index), edit_btn);
        self.push_clipped_hit(Hit::DeleteCustomAction(index), del_btn);

        let mode_label = Loc::t(action.mode.title());
        let ext_part = if action.extensions.trim().is_empty() {
            Loc::t("All files")
        } else {
            action.extensions.trim().to_string()
        };
        let meta = format!("{mode_label} · {ext_part}");
        let target_display = if action.arguments.trim().is_empty() {
            action.target.clone()
        } else {
            format!("{} {}", action.target, action.arguments)
        };

        self.items.push(PageWidget::CustomActionCard {
            card,
            sw,
            edit_btn,
            del_btn,
            index,
            name: action.name.clone(),
            badge: action.kind.short_badge(),
            meta,
            target: target_display,
            glyph: action.kind.glyph(),
            enabled: action.enabled,
        });
        self.y += 76.0;
    }

    fn theme_picker(&mut self, selected: usize) {
        let card = UiRect::new(self.x, self.y, self.w, 178.0);
        let card_inner_w = (card.w - 48.0) / 3.0;
        let mut rects = [UiRect::default(); 3];
        for (i, slot) in rects.iter_mut().enumerate() {
            let tr = UiRect::new(
                card.x + 16.0 + i as f32 * (card_inner_w + 8.0),
                card.y + 62.0,
                card_inner_w,
                100.0,
            );
            *slot = tr;
            self.push_clipped_hit(Hit::ThemeCard(i), tr);
        }
        self.items.push(PageWidget::ThemePicker {
            card,
            rects,
            selected,
        });
        self.y += 186.0;
    }

    fn credits_card(&mut self) {
        let t_origin = Loc::t("Based on OrbitDrop by Mohammed Essam.");
        let text_w = (self.w - 86.0).max(120.0);
        let origin_h = self.renderer.measure_text_height(
            &t_origin,
            12.5,
            D2dRenderer::text_regular(),
            text_w,
        );
        let link_y = self.y + 57.0 + origin_h + 10.0;
        let link_w = text_w.min(286.0);
        let link_btn = UiRect::new(self.x + 70.0, link_y, link_w, 28.0);
        let height = (57.0 + origin_h + 10.0 + 28.0 + 14.0).max(122.0);
        let card = UiRect::new(self.x, self.y, self.w, height);
        self.push_clipped_hit(Hit::BtnOpenGitHub, link_btn);
        self.items.push(PageWidget::CreditsCard { card, link_btn });
        self.y += height + 8.0;
    }

    fn info_banner(&mut self, min_height: f32, title: &'static str, body: &'static str) {
        let t_body = Loc::t(body);
        let body_h = self.renderer.measure_text_height(
            &t_body,
            12.0,
            D2dRenderer::text_regular(),
            (self.w - 32.0).max(120.0),
        );
        let height = (38.0 + body_h + 14.0).max(min_height);
        let card = UiRect::new(self.x, self.y, self.w, height);
        self.items.push(PageWidget::InfoBanner { card, title, body });
        self.y += height + 8.0;
    }
}

enum PageWidget {
    Heading(UiRect, &'static str),
    SectionLabel(UiRect, &'static str),
    ToggleCard {
        card: UiRect,
        sw: UiRect,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        on: bool,
        hit: Hit,
    },
    SegmentedCard {
        card: UiRect,
        seg: UiRect,
        wrapped_pills: Option<Vec<UiRect>>,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        labels: Vec<&'static str>,
        selected: usize,
        make_hit: fn(usize) -> Hit,
        stacked: bool,
    },
    ActionCard {
        card: UiRect,
        btn: UiRect,
        glyph: &'static str,
        title: &'static str,
        hint: &'static str,
        btn_label: &'static str,
        accent: bool,
        hit: Hit,
    },
    FolderPickerCard {
        card: UiRect,
        pick_btn: UiRect,
        reset_btn: Option<UiRect>,
        glyph: &'static str,
        title: &'static str,
        folder_display: String,
        pick_hit: Hit,
        reset_hit: Hit,
    },
    WheelEditorCard {
        card: UiRect,
        hint_h: f32,
        kind_pills: Vec<(UiRect, String)>,
        kind_sel: usize,
        mode_seg: UiRect,
        mode_labels: Vec<String>,
        mode_sel: usize,
        disc: UiRect,
        slices: Vec<(WheelChoice, bool)>,
        in_subgroup: bool,
        group_label: Option<String>,
        reset_btn: UiRect,
    },
    CustomActionCard {
        card: UiRect,
        sw: UiRect,
        edit_btn: UiRect,
        del_btn: UiRect,
        index: usize,
        name: String,
        badge: &'static str,
        meta: String,
        target: String,
        glyph: &'static str,
        enabled: bool,
    },
    ThemePicker {
        card: UiRect,
        rects: [UiRect; 3],
        selected: usize,
    },
    CreditsCard {
        card: UiRect,
        link_btn: UiRect,
    },
    InfoBanner {
        card: UiRect,
        title: &'static str,
        body: &'static str,
    },
}

/// Opens Settings non-blocking on its own UI thread so the radial wheel remains 100% active
/// while Settings is open! Streams live preview changes, final Save, or Cancel via `on_event`.
pub fn open_settings_async<F>(
    current: AppSettings,
    registry: Option<Arc<OperationRegistry>>,
    on_event: F,
) where
    F: Fn(SettingsEvent) + Send + Sync + 'static,
{
    let existing = OPEN_SETTINGS_HWND.load(Ordering::SeqCst);
    if existing != 0 {
        unsafe {
            let hwnd = HWND(existing as *mut core::ffi::c_void);
            if IsWindow(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
                let _ = SetForegroundWindow(hwnd);
                return;
            }
        }
        OPEN_SETTINGS_HWND.store(0, Ordering::SeqCst);
    }

    let cb = std::sync::Arc::new(on_event);
    thread::Builder::new()
        .name("aetherdrop-settings".into())
        .spawn(move || {
            let cb_preview = std::sync::Arc::clone(&cb);
            let preview: PreviewCallback = Box::new(move |draft| {
                cb_preview(SettingsEvent::Preview(draft.clone()));
            });
            if let Some((updated, startup)) =
                open_settings_dialog_inner(HWND::default(), &current, registry, Some(preview))
            {
                cb(SettingsEvent::Saved(updated, startup));
            } else {
                cb(SettingsEvent::Canceled);
            }
        })
        .ok();
}

/// Opens the modern Direct2D Settings window matching `SettingsWindow.xaml`.
pub fn open_settings_dialog(
    owner: HWND,
    current: &AppSettings,
    registry: Option<Arc<OperationRegistry>>,
) -> Option<(AppSettings, bool)> {
    open_settings_dialog_inner(owner, current, registry, None)
}

fn open_settings_dialog_inner(
    owner: HWND,
    current: &AppSettings,
    registry: Option<Arc<OperationRegistry>>,
    on_preview: Option<PreviewCallback>,
) -> Option<(AppSettings, bool)> {
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let cls = w!("AetherDrop.ModernSettingsClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(modern_settings_wnd_proc),
            hInstance: hinst.into(),
            hIcon: load_app_icon(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: cls,
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let mon = MonitorInfo::primary();
        let scale = mon.scale;
        let win_w = (980.0 * scale).round() as i32;
        let win_h = (690.0 * scale).round() as i32;
        let x = mon.work_area.left + (mon.work_area.width() - win_w) / 2;
        let y = mon.work_area.top + (mon.work_area.height() - win_h) / 2;

        let title = format!("AetherDrop — {}", Loc::t("Settings"));
        let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
        let hwnd = CreateWindowExW(
            WS_EX_APPWINDOW,
            cls,
            PCWSTR(wide_title.as_ptr()),
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_THICKFRAME | WS_VISIBLE,
            x,
            y,
            win_w,
            win_h,
            None,
            None,
            hinst,
            None,
        )
        .ok()?;
        OPEN_SETTINGS_HWND.store(hwnd.0 as usize, Ordering::SeqCst);

        let sys = WindowsTheme::query();
        let palette = ThemePalette::resolve(current.theme, sys, current.use_windows_accent);
        WindowsTheme::apply_window_backdrop(hwnd, palette.is_dark, false);

        let Ok(renderer) = D2dRenderer::new() else {
            let _ = DestroyWindow(hwnd);
            return None;
        };

        let mut initial_state = SettingsState {
            hwnd,
            renderer,
            palette,
            scale,
            width: 980.0,
            height: 690.0,
            tab: NavTab::General,
            initial_lang: current.language.clone(),
            draft: current.clone(),
            startup: StartupRegistration::is_enabled(),
            scroll_y: 0.0,
            max_scroll: 0.0,
            hovered: Hit::None,
            hits: Vec::new(),
            status_flash: None,
            on_preview,
            result: None,
            done: false,
            registry,
            wheel_catalog: Vec::new(),
            wheel_kind_idx: 0,
            wheel_mode: OperationMode::Convert,
            wheel_group_key: None,
            wheel_disc_rect: None,
            wheel_hover: HitResult::Outside,
            wheel_press_slice: None,
            wheel_press_pt: (0.0, 0.0),
            wheel_drag_pt: (0.0, 0.0),
            wheel_dragging: false,
            wheel_drop_at: None,
        };
        initial_state.rebuild_wheel_catalog();

        SETTINGS_WIN.with(|c| {
            *c.borrow_mut() = Some(initial_state);
        });

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
        let _ = owner;

        let mut msg = MSG::default();
        loop {
            let done = SETTINGS_WIN.with(|c| c.borrow().as_ref().map(|s| s.done).unwrap_or(true));
            if done {
                break;
            }
            if !GetMessageW(&mut msg, None, 0, 0).as_bool() {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        OPEN_SETTINGS_HWND.store(0, Ordering::SeqCst);
        SETTINGS_WIN.with(|c| c.borrow_mut().take().and_then(|s| s.result))
    }
}

unsafe extern "system" fn modern_settings_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_GETMINMAXINFO => {
            let mmi = &mut *(lparam.0 as *mut MINMAXINFO);
            let scale = SETTINGS_WIN
                .with(|c| c.borrow().as_ref().map(|s| s.scale).unwrap_or(1.0));
            mmi.ptMinTrackSize = POINT {
                x: (560.0 * scale).round() as i32,
                y: (420.0 * scale).round() as i32,
            };
            return LRESULT(0);
        }
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            SETTINGS_WIN.with(|c| {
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
            SETTINGS_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    st.scroll_y = (st.scroll_y - delta * 0.45).clamp(0.0, st.max_scroll);
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            return LRESULT(0);
        }
        WM_LBUTTONDOWN => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut captured = false;
            SETTINGS_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let px = lx / st.scale;
                    let py = ly / st.scale;
                    let wh = st.wheel_hit_test(px, py);
                    if let HitResult::Segment(idx) = wh {
                        st.wheel_press_slice = Some(idx);
                        st.wheel_press_pt = (px, py);
                        st.wheel_drag_pt = (px, py);
                        st.wheel_dragging = false;
                        st.wheel_drop_at = Some(idx);
                        captured = true;
                    }
                }
            });
            if captured {
                SetCapture(hwnd);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut changed = false;
            SETTINGS_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let px = lx / st.scale;
                    let py = ly / st.scale;
                    if let Some(press_idx) = st.wheel_press_slice {
                        let (_, in_sub, _) = st.current_wheel_slices();
                        if !in_sub {
                            let dx = px - st.wheel_press_pt.0;
                            let dy = py - st.wheel_press_pt.1;
                            if !st.wheel_dragging && (dx * dx + dy * dy).sqrt() > SettingsState::WHEEL_DRAG_THRESHOLD {
                                st.wheel_dragging = true;
                            }
                            if st.wheel_dragging {
                                st.wheel_drag_pt = (px, py);
                                let count = st.current_top_entries().len();
                                st.wheel_drop_at = Some(st.wheel_slice_at_angle(px, py, count));
                                changed = true;
                            }
                        }
                        let _ = press_idx;
                    } else {
                        let hit = st.hit_test(px, py);
                        if st.hovered != hit {
                            st.hovered = hit;
                            changed = true;
                        }
                        let wh = st.wheel_hit_test(px, py);
                        if st.wheel_hover != wh {
                            st.wheel_hover = wh;
                            changed = true;
                        }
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
            let _ = ReleaseCapture();

            let mut handled_wheel = false;
            let mut outcome = ClickOutcome::Stay;
            SETTINGS_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let px = lx / st.scale;
                    let py = ly / st.scale;
                    if let Some(press_idx) = st.wheel_press_slice.take() {
                        let dragged = st.wheel_dragging;
                        let drop_at = st.wheel_drop_at.take();
                        st.wheel_dragging = false;
                        handled_wheel = true;
                        if dragged {
                            if let Some(to_idx) = drop_at {
                                st.reorder_top_slices(press_idx, to_idx);
                            }
                        } else if st.wheel_hit_test(px, py) == HitResult::Segment(press_idx) {
                            let (slices, _, _) = st.current_wheel_slices();
                            if let Some((choice, _)) = slices.get(press_idx) {
                                let key = choice.key.clone();
                                st.toggle_hidden_key(&key);
                            }
                        }
                    } else if st.wheel_group_key.is_some() && st.wheel_hit_test(px, py) == HitResult::Hub {
                        st.wheel_group_key = None;
                        st.wheel_hover = HitResult::Outside;
                        handled_wheel = true;
                    } else {
                        let hit = st.hit_test(px, py);
                        outcome = st.handle_click(hit);
                    }
                }
            });

            if handled_wheel {
                let _ = InvalidateRect(hwnd, None, false);
                return LRESULT(0);
            }

            match outcome {
                ClickOutcome::Close => {
                    let _ = DestroyWindow(hwnd);
                }
                ClickOutcome::Stay => {
                    let _ = InvalidateRect(hwnd, None, false);
                }
                ClickOutcome::OpenAddCustom(owner_hwnd, theme, accent) => {
                    if let Some(new_action) =
                        open_modern_custom_action_dialog(owner_hwnd, None, theme, accent)
                    {
                        SETTINGS_WIN.with(|c| {
                            if let Some(ref mut st) = *c.borrow_mut() {
                                st.draft.custom_actions.push(new_action);
                                st.draft.custom_actions = CustomWheelAction::sanitize_list(
                                    std::mem::take(&mut st.draft.custom_actions),
                                );
                                st.rebuild_wheel_catalog();
                                st.status_flash = Some("Custom element added. Click Save to keep it.".into());
                                st.emit_preview();
                            }
                        });
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                ClickOutcome::OpenEditCustom(owner_hwnd, idx, initial, theme, accent) => {
                    if let Some(updated) =
                        open_modern_custom_action_dialog(owner_hwnd, Some(&initial), theme, accent)
                    {
                        SETTINGS_WIN.with(|c| {
                            if let Some(ref mut st) = *c.borrow_mut() {
                                if idx < st.draft.custom_actions.len() {
                                    st.draft.custom_actions[idx] = updated;
                                    st.draft.custom_actions = CustomWheelAction::sanitize_list(
                                        std::mem::take(&mut st.draft.custom_actions),
                                    );
                                    st.rebuild_wheel_catalog();
                                    st.status_flash = Some("Custom element updated.".into());
                                    st.emit_preview();
                                }
                            }
                        });
                    }
                    let _ = InvalidateRect(hwnd, None, false);
                }
                ClickOutcome::PickLinkDownloadFolder(owner_hwnd) => {
                    let picker_title = Loc::t("Video download folder");
                    if let Some(dir) = pick_folder_dialog(owner_hwnd, &picker_title) {
                        let dir_str = dir.to_string_lossy().into_owned();
                        SETTINGS_WIN.with(|c| {
                            if let Some(ref mut st) = *c.borrow_mut() {
                                st.draft.link_download_folder = Some(dir_str);
                                st.status_flash = Some("Download folder updated.".into());
                                st.emit_preview();
                            }
                        });
                    }
                    let _ = SetForegroundWindow(hwnd);
                    let _ = InvalidateRect(hwnd, None, false);
                }
                ClickOutcome::OpenUrl(url) => {
                    aetherdrop_windows::WinShellIntegration::open_url(url);
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            return LRESULT(0);
        }
        WM_RBUTTONUP => {
            let lx = (lparam.0 & 0xFFFF) as i16 as f32;
            let ly = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            let mut changed = false;
            SETTINGS_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    let px = lx / st.scale;
                    let py = ly / st.scale;
                    if st.wheel_group_key.is_some() {
                        if matches!(st.wheel_hit_test(px, py), HitResult::Hub | HitResult::Outside) {
                            st.wheel_group_key = None;
                            st.wheel_hover = HitResult::Outside;
                            changed = true;
                        }
                    } else if let HitResult::Segment(idx) = st.wheel_hit_test(px, py) {
                        let entries = st.current_top_entries();
                        if let Some(entry) = entries.get(idx) {
                            if !entry.members.is_empty() {
                                st.wheel_group_key = Some(entry.choice.key.clone());
                                st.wheel_hover = HitResult::Outside;
                                changed = true;
                            }
                        }
                    }
                }
            });
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            return LRESULT(0);
        }
        WM_CLOSE => {
            SETTINGS_WIN.with(|c| {
                if let Some(ref mut st) = *c.borrow_mut() {
                    Loc::set_language(&st.initial_lang);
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
