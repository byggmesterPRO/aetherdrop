use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aetherdrop_conversion::{is_video, probe_media_info};
use aetherdrop_core::{
    ExactSize, FileSet, Loc, OperationContext, OperationDescriptor, OperationInput, OperationMenu,
    OperationMode, OperationRegistry, OutcomeStatus, OutputOptions, ShellIntegration, Undo,
    WebLink, WheelFilter, WheelMemory, WheelOrder,
};
use aetherdrop_infrastructure::{AppLog, AppSettings, SettingsStore, TriggerKey};
use aetherdrop_jobs::JobQueue;
use aetherdrop_tools::{
    apply_photo_edit, build_file_info_fast, cached_ytdlp_info, can_strip_location,
    can_strip_metadata, inspect_file_info_progressive, probe_ytdlp_formats, YtDlpMediaInfo,
};
use aetherdrop_ui::{
    file_display_name, open_exact_size_dialog, open_modern_file_info, open_photo_edit_dialog,
    open_trim_dialog, pick_folder_dialog, show_info_box, show_toast_popup, FileInfoAction,
    FileInfoModel, HitResult, InfoProgressEvent, RadialWheel, ThemePalette, ToastKind,
    ToastManager, ToastService, WheelState, DWELL_MS,
};
use aetherdrop_windows::MonitorInfo;
use parking_lot::RwLock;
use windows::Win32::Foundation::HWND;

/// Orchestrates the radial wheel session state machine:
/// `Idle` -> `Drag` / `Click` -> `DragEnter` -> `DragOver` (with 380ms subgroup dwell) -> `Drop` -> `JobQueue`.
pub struct InteractionController {
    owner_hwnd: HWND,
    wheel: RadialWheel,
    registry: Arc<OperationRegistry>,
    jobs: Arc<JobQueue>,
    shell: Arc<dyn ShellIntegration>,
    toasts: Arc<ToastManager>,
    recent_folders: Arc<RwLock<Vec<PathBuf>>>,
    settings: AppSettings,
    palette: ThemePalette,

    open: bool,
    click_mode: bool,
    anchor: (i32, i32),
    source_is_explorer: bool,
    awaiting_drag_enter: Option<Instant>,
    mode: OperationMode,
    files: FileSet,
    all_mode_ops: [Vec<OperationDescriptor>; 3],
    active_group: Option<String>,
    dwell_target: Option<(HitResult, Instant)>,
    pending_dismiss: Option<Instant>,
    ytdlp_probe_rx: Option<crossbeam_channel::Receiver<(String, Result<YtDlpMediaInfo, String>)>>,
    ytdlp_probing_url: Option<String>,
    ytdlp_probed_info: Option<YtDlpMediaInfo>,
    ytdlp_probe_started: Option<Instant>,
    last_busy_redraw: Option<Instant>,
    orbit_locked: bool,
}

impl InteractionController {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        owner_hwnd: HWND,
        wheel: RadialWheel,
        registry: Arc<OperationRegistry>,
        jobs: Arc<JobQueue>,
        shell: Arc<dyn ShellIntegration>,
        toasts: Arc<ToastManager>,
        recent_folders: Arc<RwLock<Vec<PathBuf>>>,
        settings: AppSettings,
    ) -> Self {
        let palette = wheel.state().palette;
        Self {
            owner_hwnd,
            wheel,
            registry,
            jobs,
            shell,
            toasts,
            recent_folders,
            settings,
            palette,
            open: false,
            click_mode: false,
            anchor: (0, 0),
            source_is_explorer: true,
            awaiting_drag_enter: None,
            mode: OperationMode::Convert,
            files: FileSet::empty(),
            all_mode_ops: [Vec::new(), Vec::new(), Vec::new()],
            active_group: None,
            dwell_target: None,
            pending_dismiss: None,
            ytdlp_probe_rx: None,
            ytdlp_probing_url: None,
            ytdlp_probed_info: None,
            ytdlp_probe_started: None,
            last_busy_redraw: None,
            orbit_locked: false,
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn is_click_mode(&self) -> bool {
        self.click_mode
    }

    pub fn set_palette(&mut self, palette: ThemePalette) {
        self.palette = palette;
        if self.open {
            self.refresh_wheel(1.0);
        }
    }

    pub fn update_settings(&mut self, settings: AppSettings, palette: ThemePalette) {
        let size_changed = self.settings.wheel_size != settings.wheel_size;
        let wheel_changed = self.settings.hidden_options != settings.hidden_options
            || self.settings.option_order != settings.option_order
            || self.settings.custom_actions != settings.custom_actions
            || self.settings.last_used_first != settings.last_used_first;
        self.settings = settings;
        self.palette = palette;
        if self.open {
            if wheel_changed && !self.files.is_empty() {
                let current_files = self.files.clone();
                let prev_mode = self.mode;
                self.populate_files(current_files);
                if !self.all_mode_ops[prev_mode.index()].is_empty() {
                    self.mode = prev_mode;
                }
            }
            if size_changed || wheel_changed {
                let (cx, cy) = self.anchor;
                let busiest = OperationMenu::busiest(&self.all_mode_ops).max(6);
                let st = self.build_state(1.0);
                self.wheel
                    .show_at(cx, cy, self.settings.wheel_size, busiest, st);
            } else {
                self.refresh_wheel(1.0);
            }
        }
    }

    /// Opens the wheel for an active OS drag session.
    /// If `!source_is_explorer`, opens nearly invisible (`0.02` opacity) until `DragEnter` confirms files.
    pub fn open_for_drag(&mut self, cursor_x: i32, cursor_y: i32, source_is_explorer: bool) {
        self.open = true;
        self.click_mode = false;
        self.anchor = (cursor_x, cursor_y);
        self.source_is_explorer = source_is_explorer;
        self.awaiting_drag_enter = Some(Instant::now());
        self.active_group = None;
        self.dwell_target = None;
        self.pending_dismiss = None;
        self.ytdlp_probe_rx = None;
        self.ytdlp_probing_url = None;
        self.ytdlp_probed_info = None;
        self.ytdlp_probe_started = None;
        self.last_busy_redraw = None;
        self.orbit_locked = false;
        self.files = FileSet::empty();
        self.mode = OperationMode::Convert;

        let mut state = WheelState::empty(self.palette);
        state.opacity = if source_is_explorer { 1.0 } else { 0.02 };
        state.mode_title = "AETHERDROP".to_string();
        state.hub_value = Loc::t("Drop here");
        self.wheel
            .show_at(cursor_x, cursor_y, self.settings.wheel_size, 6, state);
    }

    /// Opens the wheel in click mode for files selected via hotkey (`Ctrl+Alt+Space`) or context menu.
    pub fn open_for_files(&mut self, files: FileSet, cursor_x: i32, cursor_y: i32) {
        if files.is_empty() || !self.accepts_web_link_shortcuts(&files) {
            return;
        }
        self.open = true;
        self.click_mode = true;
        self.anchor = (cursor_x, cursor_y);
        self.source_is_explorer = true;
        self.awaiting_drag_enter = None;
        self.active_group = None;
        self.dwell_target = None;
        self.pending_dismiss = None;
        self.orbit_locked = false;
        self.populate_files(files);
        let busiest = OperationMenu::busiest(&self.all_mode_ops);
        let state = self.build_state(1.0);
        self.wheel
            .show_at(cursor_x, cursor_y, self.settings.wheel_size, busiest, state);
    }

    pub fn on_drag_enter(&mut self, files: FileSet, x: i32, y: i32) {
        if !self.open {
            return;
        }
        if !self.accepts_web_link_shortcuts(&files) {
            self.dismiss();
            return;
        }
        self.awaiting_drag_enter = None;
        self.populate_files(files);
        let busiest = OperationMenu::busiest(&self.all_mode_ops);
        let (cx, cy) = self.anchor;
        let mut state = self.build_state(1.0);
        state.hovered = self.wheel.hit_test_screen(x, y);
        self.wheel
            .show_at(cx, cy, self.settings.wheel_size, busiest, state);
    }

    pub fn on_drag_over(&mut self, x: i32, y: i32, _ctrl_held: bool, _alt_held: bool) {
        if !self.open {
            return;
        }
        let hit = self.wheel.hit_test_screen(x, y);
        if self.wheel.state().hovered != hit {
            self.dwell_target = Some((hit, Instant::now()));
            let mut st = self.wheel.state().clone();
            st.hovered = hit;
            if let HitResult::Segment(idx) = hit {
                if let Some(op) = st.items.get(idx) {
                    st.hub_value = op.label.clone();
                    st.hub_detail = op.drop_text.clone();
                }
            } else {
                st.hub_value = self.default_hub_value();
                st.hub_detail = self.default_hub_detail();
            }
            self.wheel.update_state(st);
        }
    }

    pub fn on_drag_leave(&mut self) {
        self.dwell_target = None;
        if self.pending_dismiss.is_some() {
            self.dismiss();
            return;
        }
        if self.open {
            self.wheel.set_hovered(HitResult::Outside);
        }
    }

    pub fn on_drag_button_released(&mut self) {
        if self.orbit_locked {
            self.click_mode = true;
            self.pending_dismiss = None;
            return;
        }
        let hovered = self.wheel.state().hovered;
        if self.settings.keep_open_on_centre && hovered == HitResult::Hub {
            self.click_mode = true;
            self.pending_dismiss = None;
            return;
        }
        // Outside or Hub: dismiss instantaneously (0ms) since no slice will execute
        if !matches!(hovered, HitResult::Segment(_)) {
            self.dismiss();
            return;
        }
        // Over a slice: brief 85ms grace window so OLE IDropTarget::Drop delivers cleanly
        if self.pending_dismiss.is_none() {
            self.pending_dismiss = Some(Instant::now());
        }
    }

    /// Toggles the Caps Lock padlock during link quality probing:
    /// - First press while probing locks the Orbit open in click mode so left-click and Shift can be released.
    /// - Second press while locked closes the Orbit immediately.
    pub fn on_caps_lock_pressed(&mut self) {
        if !self.open {
            return;
        }
        if self.orbit_locked {
            self.dismiss();
            return;
        }
        if self.ytdlp_probing_url.is_some() {
            self.orbit_locked = true;
            self.click_mode = true;
            self.pending_dismiss = None;
            self.wheel.set_hub_locked(true);
        }
    }

    pub fn on_mouse_move(&mut self, x: i32, y: i32) {
        if !self.open || !self.click_mode {
            return;
        }
        self.on_drag_over(x, y, false, false);
    }

    pub fn on_left_click(&mut self, x: i32, y: i32) {
        if !self.open || !self.click_mode {
            return;
        }
        let hit = self.wheel.hit_test_screen(x, y);
        match hit {
            HitResult::Outside => {
                if !self.orbit_locked {
                    self.dismiss();
                }
            }
            HitResult::Hub => {
                if self.active_group.is_some() {
                    self.active_group = None;
                    self.refresh_wheel(1.0);
                } else {
                    self.cycle_mode();
                }
            }
            HitResult::Segment(idx) => {
                let items = self.current_items();
                let Some(op) = items.get(idx).cloned() else {
                    return;
                };
                if let Some(gid) = op.group_header_id() {
                    self.active_group = Some(gid.to_string());
                    self.refresh_wheel(1.0);
                    return;
                }
                let active_files = self.files.clone();
                self.dismiss();
                self.run_operation(op, active_files, false);
            }
        }
    }

    pub fn on_drop(&mut self, files: FileSet, x: i32, y: i32, ctrl_held: bool, alt_held: bool) {
        self.pending_dismiss = None;
        let hit = self.wheel.hit_test_screen(x, y);
        let active_files = if files.is_empty() {
            self.files.clone()
        } else {
            files
        };

        let chosen = match hit {
            HitResult::Segment(idx) => {
                let items = self.current_items();
                items.get(idx).cloned().and_then(|op| {
                    if let Some(gid) = op.group_header_id() {
                        OperationMenu::default_for(&self.all_mode_ops[self.mode.index()], gid)
                    } else {
                        Some(op)
                    }
                })
            }
            _ => None,
        };

        // If locked via Caps Lock and no quality slice was dropped on, keep the Orbit open in click mode
        if self.orbit_locked && chosen.is_none() {
            self.click_mode = true;
            self.pending_dismiss = None;
            return;
        }

        self.dismiss();

        let Some(op) = chosen else {
            return;
        };

        let copy_to_clip = match self.settings.trigger_key {
            TriggerKey::Shift => ctrl_held,
            TriggerKey::Ctrl => alt_held,
        } && op.mode == OperationMode::Convert;

        self.run_operation(op, active_files, copy_to_clip);
    }

    fn run_operation(&mut self, op: OperationDescriptor, active_files: FileSet, copy_to_clip: bool) {
        if active_files.is_empty() {
            return;
        }

        // Collect interactive input for `NeedsInput` operations before enqueuing background work
        let gathered_input: Option<OperationInput> = match op.id.as_str() {
            "tool.meta.info" => {
                let Some(first) = active_files.first() else {
                    return;
                };
                // Open instantly (< 10ms) with basic filesystem facts, then stream slow inspection live
                let fast = build_file_info_fast(first);
                let can_strip = can_strip_metadata(first);
                let can_loc = can_strip_location(first);
                let video_file = is_video(first);
                let (tx, rx) = crossbeam_channel::unbounded::<InfoProgressEvent>();
                let bg_path = first.clone();
                let bg_base = fast.clone();
                std::thread::Builder::new()
                    .name("aetherdrop-file-info".into())
                    .spawn(move || {
                        inspect_file_info_progressive(
                            &bg_path,
                            &bg_base,
                            |progress, label| {
                                let _ = tx.send(InfoProgressEvent::Status {
                                    progress,
                                    label: label.to_string(),
                                });
                            },
                            |summary, kind_glyph, facts| {
                                let _ = tx.send(InfoProgressEvent::MediaOrMediaFacts {
                                    summary,
                                    kind_glyph,
                                    facts,
                                });
                            },
                            |k, v| {
                                let _ = tx.send(InfoProgressEvent::AddFact(k, v));
                            },
                            |tags| {
                                let _ = tx.send(InfoProgressEvent::ExifTags(tags));
                            },
                            |raw_report| {
                                let _ = tx.send(InfoProgressEvent::Finished { raw_report });
                            },
                        );
                    })
                    .ok();

                let model = FileInfoModel {
                    file_name: fast.file_name,
                    summary: fast.summary,
                    kind_glyph: fast.kind_glyph,
                    facts: fast.facts,
                    can_strip,
                    can_strip_location: can_loc,
                    is_video: video_file,
                    exif_tags: Vec::new(),
                    raw_report: fast.raw_report,
                    theme: self.settings.theme,
                    use_windows_accent: self.settings.use_windows_accent,
                };
                let (action, final_report) =
                    open_modern_file_info(self.owner_hwnd, model, Some(rx));
                match action {
                    FileInfoAction::Close => return,
                    FileInfoAction::CopyReport => {
                        let _ = self.shell.set_clipboard_text(&final_report);
                        if self.settings.show_completion_notifications {
                            show_toast_popup(
                                ToastKind::Success,
                                Loc::t("Copied file info"),
                                file_display_name(first),
                                None,
                                Vec::new(),
                                Arc::clone(&self.shell),
                                self.settings.theme,
                                self.settings.use_windows_accent,
                            );
                        }
                        return;
                    }
                    FileInfoAction::Reveal => {
                        let _ = self.shell.reveal(std::slice::from_ref(first));
                        return;
                    }
                    FileInfoAction::Metadata(edit) => Some(OperationInput::Metadata(edit)),
                }
            }
            "tool.image.resize.exact" => {
                let initial = ExactSize::parse(&self.settings.last_exact_size).unwrap_or_default();
                let Some(spec) = open_exact_size_dialog(self.owner_hwnd, &initial) else {
                    return;
                };
                self.settings.last_exact_size = spec.save();
                let _ = SettingsStore::save(&self.settings);
                Some(OperationInput::ExactSize(spec))
            }
            "tool.media.trim" => {
                let Some(first) = active_files.first() else {
                    return;
                };
                let dur = probe_media_info(first).and_then(|m| m.duration_secs);
                let Some(range) =
                    open_trim_dialog(self.owner_hwnd, &file_display_name(first), dur)
                else {
                    return;
                };
                Some(OperationInput::Trim(range))
            }
            "tool.image.edit" => {
                let Some(first) = active_files.first() else {
                    return;
                };
                let Some(params) =
                    open_photo_edit_dialog(self.owner_hwnd, &file_display_name(first))
                else {
                    return;
                };
                match apply_photo_edit(
                    first,
                    params.brightness,
                    params.contrast,
                    params.rotate_deg,
                    params.flip_h,
                    params.flip_v,
                    params.grayscale,
                    params.crop_percent,
                ) {
                    Ok((width, height, rgba)) => {
                        Some(OperationInput::EditedImageRgba { width, height, rgba })
                    }
                    Err(e) => {
                        show_info_box(self.owner_hwnd, "Edit Image", &e);
                        return;
                    }
                }
            }
            "action.copy-to.choose" | "action.move-to.choose" => {
                let title = if op.id.starts_with("action.move") {
                    "Move files to folder"
                } else {
                    "Copy files to folder"
                };
                let Some(dir) = pick_folder_dialog(self.owner_hwnd, title) else {
                    return;
                };
                let dir_str = dir.display().to_string();
                self.settings.record_recent_folder(&dir_str);
                *self.recent_folders.write() = self
                    .settings
                    .recent_folders
                    .iter()
                    .map(PathBuf::from)
                    .collect();
                let _ = SettingsStore::save(&self.settings);
                Some(OperationInput::TargetFolder(dir))
            }
            _ => None,
        };

        AppLog::info(&format!(
            "Executing '{}' on {} file(s)",
            op.id,
            active_files.len()
        ));

        let mut ctx = OperationContext::new(Arc::clone(&self.shell));
        ctx.jpeg_quality = self.settings.jpeg_quality;
        ctx.copy_result_to_clipboard = copy_to_clip;
        ctx.input = gathered_input;
        ctx.output = OutputOptions {
            location: self.settings.output_location,
            folder: self
                .settings
                .output_folder
                .as_ref()
                .map(PathBuf::from),
        };
        ctx.link_download_folder = self
            .settings
            .link_download_folder
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from);

        let toast_id = self.toasts.push(
            ToastKind::Running,
            op.progress_title.clone(),
            format!("{} file(s)", active_files.len()),
        );
        let toasts = Arc::clone(&self.toasts);
        let shell = Arc::clone(&self.shell);
        let reveal_when_done = self.settings.reveal_when_done;
        let show_notifs = self.settings.notifications && self.settings.show_completion_notifications;
        let offer_undo = self.settings.offer_undo;
        let toast_theme = self.settings.theme;
        let toast_accent = self.settings.use_windows_accent;
        let op_clone = op.clone();
        let sources_clone = active_files.clone();
        let initial_sub = if active_files.len() == 1 {
            active_files
                .first()
                .map(|p| {
                    if let Some(url) = WebLink::read(p) {
                        if let Some(info) = cached_ytdlp_info(&url) {
                            if let Some(title) = info.title {
                                return title;
                            }
                            return info.platform.to_string();
                        }
                        if let Some(plat) = WebLink::ytdlp_platform(&url) {
                            return plat.to_string();
                        }
                    }
                    file_display_name(p)
                })
                .unwrap_or_else(|| Loc::fmt("{0} {0|file|files}", &["1"]))
        } else {
            let total_s = active_files.len().to_string();
            Loc::fmt("{0} of {1}", &["0", &total_s])
        };
        let op_done = op.done_title.clone().unwrap_or_else(|| op.label.clone());
        let handle = self.jobs.enqueue(op.clone(), active_files, ctx);

        // Immediately show the live Running progress toast (with Cancel button)
        let live_toast_id = if show_notifs {
            let cancel_handle = handle.clone();
            Some(ToastService::start_job(
                op.progress_title.clone(),
                initial_sub.clone(),
                Arc::new(move || cancel_handle.cancel()),
                toast_theme,
                toast_accent,
            ))
        } else {
            None
        };

        let sub_display = initial_sub;
        handle.on_change(Arc::new(move |snap| {
            if !snap.is_finished() {
                if let Some(tid) = live_toast_id {
                    let progress = snap.overall_progress();
                    let sub = if snap.total <= 1 {
                        if op_clone.provider_id == "ytdlp" {
                            sub_display.clone()
                        } else {
                            snap.current_file
                                .as_ref()
                                .map(|p| file_display_name(p))
                                .unwrap_or_else(|| Loc::t("Working…"))
                        }
                    } else {
                        let p_s = snap.processed.to_string();
                        let t_s = snap.total.to_string();
                        Loc::fmt("{0} of {1}", &[&p_s, &t_s])
                    };
                    ToastService::update_progress(tid, progress, sub);
                }
                return;
            }

            let kind = if snap.state == aetherdrop_jobs::JobState::Canceled {
                ToastKind::Warning
            } else if snap.failed > 0 && snap.succeeded == 0 {
                ToastKind::Error
            } else if snap.failed > 0 {
                ToastKind::Warning
            } else {
                ToastKind::Success
            };

            let first_error = snap
                .outcomes
                .iter()
                .find(|o| o.status == OutcomeStatus::Failed)
                .and_then(|o| o.message.clone());
            let first_msg = snap
                .outcomes
                .iter()
                .find(|o| o.status == OutcomeStatus::Succeeded)
                .and_then(|o| o.message.clone());
            let outputs: Vec<PathBuf> = snap
                .outcomes
                .iter()
                .filter_map(|o| o.output.clone())
                .collect();

            let subtitle = if snap.state == aetherdrop_jobs::JobState::Canceled {
                Loc::t("Operation canceled.")
            } else if let Some(ref err) = first_error {
                AppLog::error(&format!("{} failed: {err}", op_clone.id));
                err.clone()
            } else if let Some(ref msg) = first_msg {
                msg.clone()
            } else if outputs.len() == 1 {
                file_display_name(&outputs[0])
            } else {
                Loc::fmt("{0} {0|file|files}", &[&snap.succeeded.to_string()])
            };

            AppLog::info(&format!("{op_done}: {subtitle}"));

            if reveal_when_done && !outputs.is_empty() {
                let _ = shell.reveal(&outputs);
            }

            let undo_targets = if offer_undo {
                Undo::targets(&op_clone, &sources_clone, &snap.outcomes, snap.created_utc)
            } else {
                Vec::new()
            };

            toasts.dismiss(toast_id);
            let _ = toasts.push(kind, op_done.clone(), subtitle.clone());

            let final_title = if snap.state == aetherdrop_jobs::JobState::Canceled {
                Loc::t("Canceled")
            } else if kind == ToastKind::Error {
                format!("{} — {}", op_clone.label, Loc::t("Error"))
            } else {
                op_done.clone()
            };

            if let Some(tid) = live_toast_id {
                ToastService::finish_job(
                    tid,
                    kind,
                    final_title,
                    subtitle,
                    outputs.first().cloned(),
                    undo_targets,
                    Arc::clone(&shell),
                );
            } else if kind == ToastKind::Error {
                ToastService::show_instant(
                    kind,
                    final_title,
                    subtitle,
                    outputs.first().cloned(),
                    undo_targets,
                    Arc::clone(&shell),
                    toast_theme,
                    toast_accent,
                );
            }
        }));
    }

    pub fn cycle_mode(&mut self) {
        if !self.open || self.ytdlp_probing_url.is_some() {
            return;
        }
        self.active_group = None;
        self.dwell_target = None;
        let mut next = self.mode.next();
        for _ in 0..3 {
            if !self.all_mode_ops[next.index()].is_empty() {
                self.mode = next;
                break;
            }
            next = next.next();
        }
        self.refresh_wheel(1.0);
    }

    /// Evaluates the missing-DragEnter timeout, live yt-dlp quality probe updates,
    /// the 85ms deferred-dismiss timer, and the 380ms subgroup dwell timer.
    /// Returns `true` if a non-file drag timed out.
    pub fn tick(&mut self) -> bool {
        if !self.open {
            return false;
        }
        // Apply live yt-dlp probed qualities as soon as the background probe returns
        let probe_result = self
            .ytdlp_probe_rx
            .as_ref()
            .and_then(|rx| rx.try_recv().ok());
        if let Some((probed_url, res)) = probe_result {
            self.ytdlp_probe_rx = None;
            self.ytdlp_probing_url = None;
            self.ytdlp_probe_started = None;
            self.last_busy_redraw = None;
            let same_url = self
                .files
                .first()
                .and_then(|p| WebLink::read(p))
                .map(|u| u == probed_url)
                .unwrap_or(false);
            if same_url {
                match res {
                    Ok(info) => {
                        AppLog::info(&format!(
                            "yt-dlp probed {} ({} qualities)",
                            info.platform,
                            info.qualities.len()
                        ));
                        self.ytdlp_probed_info = Some(info);
                        self.requery_modes();
                        let busiest = OperationMenu::busiest(&self.all_mode_ops);
                        let (cx, cy) = self.anchor;
                        let (mx, my) = MonitorInfo::cursor_position();
                        let mut st = self.build_state(1.0);
                        st.hovered = self.wheel.hit_test_screen(mx, my);
                        if let HitResult::Segment(idx) = st.hovered {
                            if let Some(op) = st.items.get(idx) {
                                st.hub_value = op.label.clone();
                                st.hub_detail = op.drop_text.clone();
                            }
                        }
                        self.wheel
                            .show_at(cx, cy, self.settings.wheel_size, busiest, st);
                    }
                    Err(e) => {
                        AppLog::info(&format!("yt-dlp format probe fallback: {e}"));
                        let busiest = OperationMenu::busiest(&self.all_mode_ops);
                        let (cx, cy) = self.anchor;
                        let (mx, my) = MonitorInfo::cursor_position();
                        let mut st = self.build_state(1.0);
                        st.hovered = self.wheel.hit_test_screen(mx, my);
                        if let HitResult::Segment(idx) = st.hovered {
                            if let Some(op) = st.items.get(idx) {
                                st.hub_value = op.label.clone();
                                st.hub_detail = op.drop_text.clone();
                            }
                        }
                        self.wheel
                            .show_at(cx, cy, self.settings.wheel_size, busiest, st);
                    }
                }
            }
        } else if self.ytdlp_probing_url.is_some() && self.awaiting_drag_enter.is_none() {
            // Animate the outer orbital progress bar around the central circle while analyzing link qualities
            let frame_interval = if self.settings.reduce_motion {
                Duration::from_millis(120)
            } else {
                Duration::from_millis(24)
            };
            if self
                .last_busy_redraw
                .map_or(true, |last| last.elapsed() >= frame_interval)
            {
                let now = Instant::now();
                self.last_busy_redraw = Some(now);
                let elapsed = self
                    .ytdlp_probe_started
                    .map(|t| t.elapsed().as_secs_f32())
                    .unwrap_or(0.0);
                let speed = if self.settings.reduce_motion { 0.35 } else { 1.0 };
                self.wheel.set_hub_busy(true, elapsed * speed);
            }
        }
        if let Some(opened_at) = self.awaiting_drag_enter {
            let limit = if self.source_is_explorer {
                Duration::from_millis(650)
            } else {
                Duration::from_millis(450)
            };
            if opened_at.elapsed() >= limit {
                self.dismiss();
                return true;
            }
        }
        if let Some(since) = self.pending_dismiss {
            if since.elapsed() >= Duration::from_millis(85) {
                self.dismiss();
                return false;
            }
        }
        let Some((hit, since)) = self.dwell_target else {
            return false;
        };
        if since.elapsed() < Duration::from_millis(DWELL_MS) {
            return false;
        }
        self.dwell_target = None;
        match hit {
            HitResult::Segment(idx) => {
                let items = self.current_items();
                if let Some(op) = items.get(idx) {
                    if let Some(gid) = op.group_header_id() {
                        self.active_group = Some(gid.to_string());
                        self.refresh_wheel(1.0);
                    }
                }
            }
            HitResult::Hub if self.active_group.is_some() => {
                self.active_group = None;
                self.refresh_wheel(1.0);
            }
            _ => {}
        }
        false
    }

    pub fn dismiss(&mut self) {
        self.open = false;
        self.click_mode = false;
        self.awaiting_drag_enter = None;
        self.active_group = None;
        self.dwell_target = None;
        self.pending_dismiss = None;
        self.ytdlp_probe_rx = None;
        self.ytdlp_probing_url = None;
        self.ytdlp_probed_info = None;
        self.ytdlp_probe_started = None;
        self.last_busy_redraw = None;
        self.orbit_locked = false;
        self.wheel.hide();
    }

    fn accepts_web_link_shortcuts(&self, files: &FileSet) -> bool {
        if !files.all(WebLink::is_temp_shortcut) {
            return true;
        }
        self.settings.link_support
            && files.all(|p| WebLink::read(p).is_some_and(|u| WebLink::is_ytdlp_supported(&u)))
    }

    fn populate_files(&mut self, files: FileSet) {
        self.files = files;
        self.start_ytdlp_probe_if_needed();
        self.requery_modes();
        if self.ytdlp_probing_url.is_some() {
            self.mode = OperationMode::Convert;
            return;
        }
        // Select first non-empty mode
        for m in OperationMode::ALL {
            if !self.all_mode_ops[m.index()].is_empty() {
                self.mode = m;
                break;
            }
        }
    }

    fn requery_modes(&mut self) {
        for m in OperationMode::ALL {
            let raw = self.registry.query(&self.files, m);
            let filtered = WheelFilter::apply(raw, &self.settings.hidden_options);
            let ordered = WheelOrder::apply(filtered, &self.settings.option_order);
            let final_ops = if self.settings.last_used_first {
                let key = WheelMemory::key_for(m, &self.files);
                WheelMemory::apply(ordered, self.settings.last_used.get(&key).map(String::as_str))
            } else {
                ordered
            };
            self.all_mode_ops[m.index()] = final_ops;
        }
    }

    fn start_ytdlp_probe_if_needed(&mut self) {
        self.ytdlp_probe_rx = None;
        self.ytdlp_probing_url = None;
        self.ytdlp_probed_info = None;
        self.ytdlp_probe_started = None;
        self.last_busy_redraw = None;

        if self.files.len() != 1 {
            return;
        }
        let Some(first) = self.files.first() else {
            return;
        };
        let Some(url) = WebLink::read(first) else {
            return;
        };
        if !WebLink::is_ytdlp_supported(&url) {
            return;
        }
        if let Some(cached) = cached_ytdlp_info(&url) {
            self.ytdlp_probed_info = Some(cached);
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        let now = Instant::now();
        self.ytdlp_probe_rx = Some(rx);
        self.ytdlp_probing_url = Some(url.clone());
        self.ytdlp_probe_started = Some(now);
        self.last_busy_redraw = Some(now);
        std::thread::Builder::new()
            .name("aetherdrop-ytdlp-probe".into())
            .spawn(move || {
                let res = probe_ytdlp_formats(&url);
                let _ = tx.send((url, res));
            })
            .ok();
    }

    fn active_ytdlp_platform(&self) -> Option<&'static str> {
        if self.files.len() != 1 {
            return None;
        }
        let url = WebLink::read(self.files.first()?)?;
        WebLink::ytdlp_platform(&url)
    }

    fn current_items(&self) -> Vec<OperationDescriptor> {
        if self.ytdlp_probing_url.is_some() {
            return Vec::new();
        }
        let all = &self.all_mode_ops[self.mode.index()];
        match &self.active_group {
            Some(gid) => OperationMenu::members(all, gid),
            None => OperationMenu::top_level(all),
        }
    }

    fn default_hub_value(&self) -> String {
        if let Some(ref info) = self.ytdlp_probed_info {
            if let Some(ref title) = info.title {
                let mut chars = title.chars();
                let short: String = chars.by_ref().take(14).collect();
                return if chars.next().is_some() {
                    format!("{}…", short.trim_end())
                } else {
                    short
                };
            }
            return info.platform.to_string();
        }
        if let Some(platform) = self.active_ytdlp_platform() {
            return platform.to_string();
        }
        if self.files.len() == 1 {
            self.files
                .first()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .unwrap_or("1 file")
                .to_string()
        } else {
            format!("{} files", self.files.len())
        }
    }

    fn default_hub_detail(&self) -> String {
        if self.active_group.is_some() {
            Loc::t("Rest to go back")
        } else if self.ytdlp_probing_url.is_some() {
            Loc::t("Checking qualities…")
        } else {
            String::new()
        }
    }

    fn build_state(&self, opacity: f32) -> WheelState {
        let mut st = WheelState::empty(self.palette);
        st.mode = self.mode;
        st.mode_title = if self.mode == OperationMode::Convert {
            if let Some(platform) = self.active_ytdlp_platform() {
                platform.to_uppercase()
            } else {
                Loc::t(self.mode.title())
            }
        } else {
            Loc::t(self.mode.title())
        };
        st.hub_value = self.default_hub_value();
        st.hub_detail = self.default_hub_detail();
        st.items = self.current_items();
        st.in_subgroup = self.active_group.is_some();
        st.hub_busy = self.ytdlp_probing_url.is_some();
        st.hub_busy_phase = self
            .ytdlp_probe_started
            .map(|t| {
                let speed = if self.settings.reduce_motion { 0.35 } else { 1.0 };
                t.elapsed().as_secs_f32() * speed
            })
            .unwrap_or(0.0);
        st.hub_locked = self.orbit_locked;
        st.opacity = opacity;
        st.placement = self.wheel.state().placement;
        st
    }

    fn refresh_wheel(&mut self, opacity: f32) {
        let st = self.build_state(opacity);
        self.wheel.update_state(st);
    }
}
