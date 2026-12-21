#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod controller;

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use crossbeam_channel::unbounded;
use aetherdrop_conversion::{
    BpmProvider, DocumentProvider, ImageConversionProvider, MediaEditingProvider,
    MediaFoundationProvider, PdfProvider, PdfToolsProvider,
};
use aetherdrop_core::{CustomWheelAction, Loc, OperationProvider, OperationRegistry};
use aetherdrop_infrastructure::{AppLog, AppSettings, SettingsStore};
use aetherdrop_jobs::JobQueue;
use aetherdrop_tools::{
    ArchiveProvider, CustomActionsProvider, FileActionsProvider, FileUsersProvider,
    ImageTextProvider, ImageToolsProvider, MetadataProvider, PrintProvider, QrReadProvider,
    WebPagePdfProvider, YtDlpProvider,
};
use aetherdrop_ui::{
    InputLockBadge, PointerHint, RadialWheel, SettingsEvent, SettingsWindow, ShelfWindow,
    ThemePalette, ToastManager, ToastService, TrayCommand, TrayFlyout, WheelInputEvent,
};
use aetherdrop_windows::hotkey::{
    HOTKEY_INPUT_LOCK_ID, HOTKEY_SCREEN_TEXT_ID, HOTKEY_WHEEL_ID,
};
use aetherdrop_windows::{
    set_link_support_enabled, AppSleep, ClipboardPayload, ContextMenuRegistration, DragEvent,
    DragSessionDetector, DropEvent, ExplorerSelection, FocusFollowsMouse, GlobalHotkeyManager,
    InputLock, MessageWindow, MonitorInfo, NativeDropTarget, SingleInstance, StartupRegistration,
    TrayAction, TrayIcon, WinShellIntegration, WindowMessage, WindowsTheme,
};
use parking_lot::RwLock;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE, WM_QUIT,
};

use crate::controller::InteractionController;

/// Builds the full `OperationRegistry` (16 built-in providers + user custom actions).
pub fn build_registry(
    recent_folders: Arc<RwLock<Vec<PathBuf>>>,
    custom_actions: Arc<RwLock<Vec<CustomWheelAction>>>,
) -> Arc<OperationRegistry> {
    let providers: Vec<Arc<dyn OperationProvider>> = vec![
        Arc::new(ImageConversionProvider),
        Arc::new(PdfProvider),
        Arc::new(PdfToolsProvider),
        Arc::new(DocumentProvider),
        Arc::new(MediaFoundationProvider),
        Arc::new(MediaEditingProvider),
        Arc::new(BpmProvider),
        Arc::new(ImageToolsProvider),
        Arc::new(ArchiveProvider),
        Arc::new(FileActionsProvider::new(recent_folders)),
        Arc::new(QrReadProvider),
        Arc::new(PrintProvider),
        Arc::new(WebPagePdfProvider),
        Arc::new(YtDlpProvider),
        Arc::new(FileUsersProvider),
        Arc::new(ImageTextProvider),
        Arc::new(MetadataProvider),
        Arc::new(CustomActionsProvider::new(custom_actions)),
    ];
    Arc::new(OperationRegistry::new(providers))
}

fn main() {
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--version" | "-V" => {
                println!("AetherDrop {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--help" | "-h" => {
                println!(
                    "AetherDrop {} — Native Windows radial file workflow menu\n\n\
                     Usage:\n  AetherDrop [OPTIONS]\n\n\
                     Options:\n  -h, --help     Print help and exit\n  -V, --version  Print version and exit",
                    env!("CARGO_PKG_VERSION")
                );
                return;
            }
            _ => {}
        }
    }

    // Ensure physical pixel coordinates match across GetCursorPos, IDropTarget, and GetDpiForMonitor
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None);
    }

    let _single = match SingleInstance::acquire(|| {
        AppLog::info("Second instance activated existing AetherDrop.");
    }) {
        Some(guard) => guard,
        None => {
            unsafe { OleUninitialize() };
            return;
        }
    };

    let mut settings = SettingsStore::load();
    AppLog::set_detailed(settings.detailed_logging);
    Loc::set_language(&settings.language);
    let _ = ExplorerSelection::ensure_clipboard_dir();
    let _ = ContextMenuRegistration::set_enabled(settings.context_menu);
    set_link_support_enabled(settings.link_support);

    let recent_folders = Arc::new(RwLock::new(
        settings.recent_folders.iter().map(PathBuf::from).collect::<Vec<_>>(),
    ));
    let custom_actions = Arc::new(RwLock::new(settings.custom_actions.clone()));
    let registry = build_registry(Arc::clone(&recent_folders), Arc::clone(&custom_actions));
    let job_queue = Arc::new(JobQueue::new(Arc::clone(&registry), 2));
    let shelf = Arc::new(ShelfWindow::new());
    let toasts = Arc::new(ToastManager::new());
    ToastService::prewarm();
    let lock_badge = Arc::new(InputLockBadge::new());

    let shell = Arc::new(WinShellIntegration::new());
    {
        let shelf_ref = Arc::clone(&shelf);
        shell.set_float_handler(Arc::new(move |paths| {
            shelf_ref.add_files(paths);
        }));
    }

    let (msg_tx, msg_rx) = unbounded::<WindowMessage>();
    let (drag_tx, drag_rx) = unbounded::<DragEvent>();
    let (drop_tx, drop_rx) = unbounded::<DropEvent>();
    let (wheel_tx, wheel_rx) = unbounded::<WheelInputEvent>();
    let (settings_tx, settings_rx) = unbounded::<SettingsEvent>();

    let msg_win = match MessageWindow::create(msg_tx) {
        Ok(w) => w,
        Err(e) => {
            AppLog::error(&e);
            unsafe { OleUninitialize() };
            return;
        }
    };

    let mut tray = TrayIcon::create(msg_win.hwnd(), &Loc::t("AetherDrop — Ready")).ok();
    let mut hotkeys = GlobalHotkeyManager::new(msg_win.hwnd());
    register_hotkeys(&mut hotkeys, &settings);

    let sys_theme = WindowsTheme::query();
    let palette = ThemePalette::resolve(settings.theme, sys_theme, settings.use_windows_accent);
    let wheel = match RadialWheel::create(palette, wheel_tx) {
        Ok(w) => w,
        Err(e) => {
            AppLog::error(&e);
            unsafe { OleUninitialize() };
            return;
        }
    };

    let _drop_target = NativeDropTarget::register(wheel.hwnd(), drop_tx).ok();

    let detector = DragSessionDetector::start(drag_tx);
    detector.set_trigger_key(settings.trigger_key);
    detector.set_work_only_in_explorer(settings.work_only_in_explorer);
    set_link_support_enabled(settings.link_support);

    let app_sleep = AppSleep::start(settings.sleep_apps.clone());
    let mut focus = FocusFollowsMouse::new();
    focus.apply(
        settings.focus_follows_mouse,
        settings.focus_raise,
        settings.focus_delay_ms,
    );
    let input_lock = InputLock::new();
    input_lock.set_lock_mouse(settings.input_lock_mouse);

    let mut controller = InteractionController::new(
        msg_win.hwnd(),
        wheel,
        Arc::clone(&registry),
        job_queue,
        shell,
        toasts,
        Arc::clone(&recent_folders),
        settings.clone(),
    );

    let mut paused = false;
    let mut running = true;

    AppLog::info("AetherDrop (Rust) started and ready in notification area.");

    while running {
        // Pump pending Win32 messages
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    running = false;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if !running {
            break;
        }

        let asleep = app_sleep.is_asleep();
        let quiet = paused || asleep;
        detector.set_enabled(!quiet);

        // Apply any live previews, saves, or cancellations from the non-blocking Settings window
        while let Ok(sev) = settings_rx.try_recv() {
            match sev {
                SettingsEvent::Preview(draft) => {
                    apply_preview_settings(&draft, &custom_actions, &detector, &mut controller);
                }
                SettingsEvent::Saved(updated, startup) => {
                    apply_updated_settings(
                        &mut settings,
                        updated,
                        startup,
                        &custom_actions,
                        &detector,
                        &mut hotkeys,
                        &mut focus,
                        &input_lock,
                        &mut controller,
                    );
                    if let Some(ref t) = tray {
                        t.set_tooltip(&Loc::t(if paused {
                            "AetherDrop — Paused"
                        } else {
                            "AetherDrop — Ready"
                        }));
                    }
                }
                SettingsEvent::Canceled => {
                    apply_preview_settings(&settings, &custom_actions, &detector, &mut controller);
                }
            }
        }

        // Process window messages (hotkeys, tray, context menu, theme)
        while let Ok(wmsg) = msg_rx.try_recv() {
            match wmsg {
                WindowMessage::Hotkey(id) => {
                    if id == HOTKEY_WHEEL_ID && !quiet {
                        if controller.is_open() {
                            controller.cycle_mode();
                        } else if let Some(payload) = ExplorerSelection::read_clipboard() {
                            let (cx, cy) = MonitorInfo::cursor_position();
                            match payload {
                                ClipboardPayload::Files(fs) => controller.open_for_files(fs, cx, cy),
                                ClipboardPayload::WebLink { shortcut, .. } => {
                                    if settings.link_support {
                                        controller.open_for_files(
                                            aetherdrop_core::FileSet::from_paths([shortcut]),
                                            cx,
                                            cy,
                                        );
                                    } else {
                                        PointerHint::show("Web link support is disabled in Settings");
                                    }
                                }
                                ClipboardPayload::Text(_) => {
                                    PointerHint::show("Select files first (or copy an image/link)");
                                }
                            }
                        } else {
                            PointerHint::show("Select files first (or copy an image/link)");
                        }
                    } else if id == HOTKEY_INPUT_LOCK_ID && settings.input_lock_on {
                        let locked = input_lock.toggle();
                        lock_badge.set_locked(locked, &settings.input_lock_shortcut);
                    } else if id == HOTKEY_SCREEN_TEXT_ID && settings.screen_text_on {
                        let _ = std::process::Command::new("explorer.exe")
                            .arg("ms-screenclip:")
                            .spawn();
                    }
                }
                WindowMessage::ContextMenuFiles(paths) => {
                    let (cx, cy) = MonitorInfo::cursor_position();
                    controller.open_for_files(aetherdrop_core::FileSet::from_paths(paths), cx, cy);
                }
                WindowMessage::Tray(TrayAction::LeftClick | TrayAction::RightClick) => {
                    if let Some(cmd) = TrayFlyout::show(
                        msg_win.hwnd(),
                        paused,
                        asleep,
                        settings.theme,
                        settings.use_windows_accent,
                    ) {
                        match cmd {
                            TrayCommand::TogglePause => {
                                paused = !paused;
                                if let Some(ref t) = tray {
                                    t.set_tooltip(&Loc::t(if paused {
                                        "AetherDrop — Paused"
                                    } else {
                                        "AetherDrop — Ready"
                                    }));
                                }
                            }
                            TrayCommand::OpenSettings => {
                                let tx = settings_tx.clone();
                                SettingsWindow::show_async(
                                    settings.clone(),
                                    Some(Arc::clone(&registry)),
                                    move |ev| {
                                        let _ = tx.send(ev);
                                    },
                                );
                            }
                            TrayCommand::OpenShelf => {
                                let count = shelf.items().len();
                                PointerHint::show(&format!("Floating shelf: {count} item(s)"));
                            }
                            TrayCommand::OpenGuide => {
                                SettingsWindow::show_guide(
                                    settings.theme,
                                    settings.use_windows_accent,
                                );
                            }
                            TrayCommand::OpenAbout => {
                                let tx = settings_tx.clone();
                                SettingsWindow::show_async(
                                    settings.clone(),
                                    Some(Arc::clone(&registry)),
                                    move |ev| {
                                        let _ = tx.send(ev);
                                    },
                                );
                            }
                            TrayCommand::Quit => {
                                running = false;
                            }
                        }
                    }
                }
                WindowMessage::Tray(TrayAction::DoubleClick) => {
                    let tx = settings_tx.clone();
                    SettingsWindow::show_async(
                        settings.clone(),
                        Some(Arc::clone(&registry)),
                        move |ev| {
                            let _ = tx.send(ev);
                        },
                    );
                }
                WindowMessage::TaskbarCreated => {
                    tray = TrayIcon::create(msg_win.hwnd(), &Loc::t("AetherDrop — Ready")).ok();
                }
                WindowMessage::SystemThemeChanged => {
                    let sys = WindowsTheme::query();
                    let new_pal =
                        ThemePalette::resolve(settings.theme, sys, settings.use_windows_accent);
                    controller.set_palette(new_pal);
                    ToastService::refresh_theme(settings.theme, settings.use_windows_accent);
                }
            }
        }

        // Process COM OLE IDropTarget events FIRST so Drop always beats DragButtonReleased
        while let Ok(drop_ev) = drop_rx.try_recv() {
            match drop_ev {
                DropEvent::DragEnter { files, x, y } => {
                    if files.is_empty() {
                        detector.mute_until_release();
                        controller.dismiss();
                        detector.set_session_open(false);
                    } else {
                        controller.on_drag_enter(files, x, y);
                    }
                }
                DropEvent::DragOver {
                    x,
                    y,
                    ctrl_held,
                    alt_held,
                } => {
                    controller.on_drag_over(x, y, ctrl_held, alt_held);
                }
                DropEvent::DragLeave => {
                    controller.on_drag_leave();
                }
                DropEvent::Drop {
                    files,
                    x,
                    y,
                    ctrl_held,
                    alt_held,
                } => {
                    controller.on_drop(files, x, y, ctrl_held, alt_held);
                    if !controller.is_open() {
                        detector.set_session_open(false);
                    }
                }
            }
        }

        // Process click-mode pointer events on the wheel
        while let Ok(wev) = wheel_rx.try_recv() {
            match wev {
                WheelInputEvent::MouseMove { x, y } => controller.on_mouse_move(x, y),
                WheelInputEvent::LeftClick { x, y } => {
                    controller.on_left_click(x, y);
                    if !controller.is_open() {
                        detector.set_session_open(false);
                    }
                }
                WheelInputEvent::RightClick => {
                    controller.dismiss();
                    detector.set_session_open(false);
                }
            }
        }

        // Process drag detector events
        while let Ok(dev) = drag_rx.try_recv() {
            match dev {
                DragEvent::TriggerPressed { source_is_explorer } => {
                    if controller.is_open() {
                        controller.cycle_mode();
                    } else {
                        let (cx, cy) = MonitorInfo::cursor_position();
                        controller.open_for_drag(cx, cy, source_is_explorer);
                        detector.set_session_open(true);
                    }
                }
                DragEvent::EscapePressed => {
                    if controller.is_open() {
                        controller.dismiss();
                        detector.set_session_open(false);
                    }
                }
                DragEvent::CapsLockPressed => {
                    if controller.is_open() {
                        controller.on_caps_lock_pressed();
                        detector.set_session_state(
                            controller.is_open(),
                            controller.is_click_mode(),
                        );
                    }
                }
                DragEvent::DragButtonReleased => {
                    if controller.is_open() && !controller.is_click_mode() {
                        controller.on_drag_button_released();
                    }
                }
            }
        }

        // Tick missing-DragEnter timeout, deferred-dismiss, and dwell timers
        let timed_out_non_file = controller.tick();
        if timed_out_non_file {
            detector.mute_until_release();
        }
        detector.set_session_state(controller.is_open(), controller.is_click_mode());

        thread::sleep(Duration::from_millis(8));
    }

    focus.restore();
    settings.normalize();
    let _ = SettingsStore::save(&settings);
    unsafe {
        OleUninitialize();
    }
}

fn register_hotkeys(hotkeys: &mut GlobalHotkeyManager, settings: &AppSettings) {
    hotkeys.unregister_all();
    if settings.keyboard_shortcut {
        let _ = hotkeys.register(HOTKEY_WHEEL_ID, &settings.wheel_shortcut);
    }
    if settings.screen_text_on {
        let _ = hotkeys.register(HOTKEY_SCREEN_TEXT_ID, &settings.screen_text_shortcut);
    }
    if settings.input_lock_on {
        let _ = hotkeys.register(HOTKEY_INPUT_LOCK_ID, &settings.input_lock_shortcut);
    }
}

fn apply_preview_settings(
    draft: &AppSettings,
    custom_actions: &Arc<RwLock<Vec<CustomWheelAction>>>,
    detector: &DragSessionDetector,
    controller: &mut InteractionController,
) {
    Loc::set_language(&draft.language);
    *custom_actions.write() = draft.custom_actions.clone();
    detector.set_trigger_key(draft.trigger_key);
    detector.set_work_only_in_explorer(draft.work_only_in_explorer);
    set_link_support_enabled(draft.link_support);
    let sys = WindowsTheme::query();
    let palette = ThemePalette::resolve(draft.theme, sys, draft.use_windows_accent);
    controller.update_settings(draft.clone(), palette);
    ToastService::refresh_theme(draft.theme, draft.use_windows_accent);
}

#[allow(clippy::too_many_arguments)]
fn apply_updated_settings(
    settings: &mut AppSettings,
    updated: AppSettings,
    launch_at_startup: bool,
    custom_actions: &Arc<RwLock<Vec<CustomWheelAction>>>,
    detector: &DragSessionDetector,
    hotkeys: &mut GlobalHotkeyManager,
    focus: &mut FocusFollowsMouse,
    input_lock: &InputLock,
    controller: &mut InteractionController,
) {
    *settings = updated;
    AppLog::set_detailed(settings.detailed_logging);
    Loc::set_language(&settings.language);
    *custom_actions.write() = settings.custom_actions.clone();
    detector.set_trigger_key(settings.trigger_key);
    detector.set_work_only_in_explorer(settings.work_only_in_explorer);
    set_link_support_enabled(settings.link_support);
    register_hotkeys(hotkeys, settings);
    let _ = StartupRegistration::set_enabled(launch_at_startup);
    let _ = ContextMenuRegistration::set_enabled(settings.context_menu);
    focus.apply(
        settings.focus_follows_mouse,
        settings.focus_raise,
        settings.focus_delay_ms,
    );
    input_lock.set_lock_mouse(settings.input_lock_mouse);

    let sys = WindowsTheme::query();
    let palette = ThemePalette::resolve(settings.theme, sys, settings.use_windows_accent);
    controller.update_settings(settings.clone(), palette);
    ToastService::refresh_theme(settings.theme, settings.use_windows_accent);
    let _ = SettingsStore::save(settings);
    AppLog::info(&format!(
        "Settings updated and saved (wheelSize={:?}, lang={}, theme={:?}, hidden={}, custom={}).",
        settings.wheel_size,
        settings.language,
        settings.theme,
        settings.hidden_options.len(),
        settings.custom_actions.len(),
    ));
}
