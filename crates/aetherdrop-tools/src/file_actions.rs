use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aetherdrop_conversion::is_supported_image;
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, Loc, OperationContext, OperationDescriptor,
    OperationGroup, OperationInput, OperationMode, OperationProvider, PlainError, SafeOutput,
    WebLink,
};
use aetherdrop_windows::WinShellIntegration;
use parking_lot::RwLock;

/// File & folder shell actions: Reveal, Copy path/name, Terminal, Copy to, Move to, Float, Share.
pub struct FileActionsProvider {
    recent_folders: Arc<RwLock<Vec<PathBuf>>>,
}

impl FileActionsProvider {
    pub const ID: &'static str = "file.actions";

    pub fn new(recent_folders: Arc<RwLock<Vec<PathBuf>>>) -> Self {
        Self { recent_folders }
    }

    fn folder_targets(&self) -> Vec<(String, PathBuf)> {
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for p in self.recent_folders.read().iter() {
            if p.is_dir() {
                let key = p.to_string_lossy().to_lowercase();
                if seen.insert(key) {
                    let label = p
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Folder")
                        .to_string();
                    out.push((label, p.clone()));
                }
            }
        }
        for (label, p) in WinShellIntegration::known_folders() {
            let key = p.to_string_lossy().to_lowercase();
            if seen.insert(key) {
                out.push((label, p));
            }
        }
        out
    }
}

impl OperationProvider for FileActionsProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Actions || files.is_empty() {
            return Vec::new();
        }

        // For dragged/clipboard web links, only show meaningful link actions —
        // never filesystem operations targeting the temporary .url shortcut in %TEMP%.
        if files.all(WebLink::is_temp_shortcut) {
            return vec![
                OperationDescriptor {
                    id: "action.link.copy".into(),
                    provider_id: Self::ID.into(),
                    mode: OperationMode::Actions,
                    label: Loc::t("Copy link"),
                    glyph: None,
                    drop_text: Loc::t("Copy URL to clipboard"),
                    drop_insert: Loc::t("Copy link"),
                    progress_title: Loc::t("Copy link"),
                    order: 200,
                    mirror_glyph: false,
                    group: None,
                    needs_input: false,
                    done_title: Some(Loc::t("Copied link")),
                },
                OperationDescriptor {
                    id: "action.link.open".into(),
                    provider_id: Self::ID.into(),
                    mode: OperationMode::Actions,
                    label: Loc::t("Open in browser"),
                    glyph: None,
                    drop_text: Loc::t("Open link in default browser"),
                    drop_insert: Loc::t("Open in browser"),
                    progress_title: Loc::t("Open in browser"),
                    order: 201,
                    mirror_glyph: false,
                    group: None,
                    needs_input: false,
                    done_title: Some(Loc::t("Opened link")),
                },
            ];
        }

        let mut ops = Vec::new();

        let open_group = OperationGroup::new("actions.open", "Open & copy");
        ops.push(action_op("action.reveal", "Show in folder", 200, Some(open_group.clone()), false));
        ops.push(action_op("action.copy-path", "Copy path", 201, Some(open_group.clone()), false));
        ops.push(action_op("action.copy-name", "Copy name", 202, Some(open_group.clone()), false));
        ops.push(action_op("action.terminal", "Terminal", 203, Some(open_group), false));

        let targets = self.folder_targets();

        let copy_group = OperationGroup::new("actions.copy-to", "Copy to");
        ops.push(action_op("action.copy-to.choose", "Choose folder…", 210, Some(copy_group.clone()), true));
        for (idx, (label, path)) in targets.iter().enumerate() {
            ops.push(action_op(
                &format!("action.copy-to|{}", path.display()),
                label,
                211 + idx as i32,
                Some(copy_group.clone()),
                false,
            ));
        }

        let move_group = OperationGroup::new("actions.move-to", "Move to");
        ops.push(action_op("action.move-to.choose", "Choose folder…", 220, Some(move_group.clone()), true));
        for (idx, (label, path)) in targets.iter().enumerate() {
            ops.push(action_op(
                &format!("action.move-to|{}", path.display()),
                label,
                221 + idx as i32,
                Some(move_group.clone()),
                false,
            ));
        }

        ops.push(action_op("action.float", "Float", 225, None, false));

        let share_group = OperationGroup::new("actions.share", "Share");
        ops.push(action_op("action.share", "Share", 230, Some(share_group), false));

        ops
    }

    fn execute(
        &self,
        op: &OperationDescriptor,
        files: &FileSet,
        ctx: &OperationContext,
        report: &dyn Fn(FileOutcome),
        cancel: &CancellationToken,
    ) {
        match op.id.as_str() {
            "action.link.copy" => {
                let urls: Vec<String> = files.iter().filter_map(|p| WebLink::read(p)).collect();
                if urls.is_empty() {
                    for f in files.iter() {
                        report(FileOutcome::failed(f, "Could not read URL from link."));
                    }
                    return;
                }
                let joined = urls.join("\r\n");
                let res = ctx.shell.set_clipboard_text(&joined);
                let msg = Loc::t("Copied link");
                report_batch(files, res, Some(&msg), report);
            }
            "action.link.open" => {
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let Some(url) = WebLink::read(f) else {
                        report(FileOutcome::failed(f, "Could not read URL from link."));
                        continue;
                    };
                    match ctx.shell.open_url(&url) {
                        Ok(()) => report(FileOutcome::succeeded_with_message(f, None, url)),
                        Err(e) => report(FileOutcome::failed(f, e)),
                    }
                }
            }
            "action.reveal" => {
                let res = ctx.shell.reveal(files.paths());
                report_batch(files, res, None, report);
            }
            "action.copy-path" => {
                let joined = files
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\r\n");
                let res = ctx.shell.set_clipboard_text(&joined);
                report_batch(files, res, Some("Copied path"), report);
            }
            "action.copy-name" => {
                let joined = files
                    .iter()
                    .filter_map(|p| p.file_name().and_then(|s| s.to_str()))
                    .collect::<Vec<_>>()
                    .join("\r\n");
                let res = ctx.shell.set_clipboard_text(&joined);
                report_batch(files, res, Some("Copied name"), report);
            }
            "action.terminal" => {
                if let Some(first) = files.first() {
                    let res = WinShellIntegration::launch_terminal(first);
                    report_batch(files, res, None, report);
                }
            }
            "action.float" => {
                let res = ctx.shell.float_files(files.paths());
                report_batch(files, res, Some("Pinned to shelf"), report);
            }
            "action.share" => {
                let res = ctx.shell.share(files.paths());
                report_batch(files, res, None, report);
            }
            id if id.starts_with("action.copy-to") || id.starts_with("action.move-to") => {
                let is_move = id.starts_with("action.move-to");
                let target_dir = if let Some((_, raw)) = id.split_once('|') {
                    PathBuf::from(raw)
                } else if let Some(OperationInput::TargetFolder(dir)) = &ctx.input {
                    dir.clone()
                } else {
                    for f in files.iter() {
                        report(FileOutcome::skipped(f, "No folder chosen."));
                    }
                    return;
                };

                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let res = if is_move {
                        move_into(f, &target_dir)
                    } else {
                        copy_into(f, &target_dir)
                    };
                    match res {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                    }
                }
            }
            _ => {}
        }
    }
}

fn copy_into(src: &Path, dest_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dest_dir)?;
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("item");
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let dst = SafeOutput::free_path(dest_dir, stem, &ext);
    if src.is_file() {
        fs::copy(src, &dst)?;
        Ok(dst)
    } else if src.is_dir() {
        copy_dir_recursive(src, &dst)?;
        Ok(dst)
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, "Source path not found"))
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            continue;
        }
        let target = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if ty.is_file() {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn move_into(src: &Path, dest_dir: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(dest_dir)?;
    let stem = src.file_stem().and_then(|s| s.to_str()).unwrap_or("item");
    let ext = src
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    let dst = SafeOutput::free_path(dest_dir, stem, &ext);
    match fs::rename(src, &dst) {
        Ok(()) => Ok(dst),
        Err(_) => {
            // Cross-volume fallback: copy then remove original
            let copied = copy_into(src, dest_dir)?;
            if src.is_dir() {
                fs::remove_dir_all(src)?;
            } else {
                fs::remove_file(src)?;
            }
            Ok(copied)
        }
    }
}

fn report_batch(
    files: &FileSet,
    res: Result<(), String>,
    ok_msg: Option<&str>,
    report: &dyn Fn(FileOutcome),
) {
    match res {
        Ok(()) => {
            for f in files.iter() {
                if let Some(m) = ok_msg {
                    report(FileOutcome::succeeded_with_message(f, None, m));
                } else {
                    report(FileOutcome::succeeded(f, None));
                }
            }
        }
        Err(e) => {
            for f in files.iter() {
                report(FileOutcome::failed(f, e.clone()));
            }
        }
    }
}

fn action_op(
    id: &str,
    label: &str,
    order: i32,
    group: Option<OperationGroup>,
    needs_input: bool,
) -> OperationDescriptor {
    OperationDescriptor {
        id: id.to_string(),
        provider_id: FileActionsProvider::ID.to_string(),
        mode: OperationMode::Actions,
        label: label.to_string(),
        glyph: None,
        drop_text: label.to_string(),
        drop_insert: label.to_string(),
        progress_title: label.to_string(),
        order,
        mirror_glyph: false,
        group,
        needs_input,
        done_title: Some(label.to_string()),
    }
}

/// "Who's using it?" action using Windows Restart Manager.
pub struct FileUsersProvider;

impl FileUsersProvider {
    pub const ID: &'static str = "file-users";
}

impl OperationProvider for FileUsersProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Actions
            || files.is_empty()
            || files.any(WebLink::is_temp_shortcut)
        {
            return Vec::new();
        }
        vec![OperationDescriptor {
            id: "action.who-is-using".into(),
            provider_id: Self::ID.into(),
            mode: OperationMode::Actions,
            label: "Who's using it?".into(),
            glyph: None,
            drop_text: "Check which app has this file locked".into(),
            drop_insert: "Locks".into(),
            progress_title: "Checking open locks".into(),
            order: 292,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some("Checked file locks".into()),
        }]
    }

    fn execute(
        &self,
        _op: &OperationDescriptor,
        files: &FileSet,
        _ctx: &OperationContext,
        report: &dyn Fn(FileOutcome),
        _cancel: &CancellationToken,
    ) {
        match WinShellIntegration::who_is_using(files.paths()) {
            Ok(procs) if procs.is_empty() => {
                for f in files.iter() {
                    report(FileOutcome::succeeded_with_message(f, None, "No app is locking this file."));
                }
            }
            Ok(procs) => {
                let summary = procs
                    .iter()
                    .map(|p| format!("{} (PID {})", p.app_name, p.pid))
                    .collect::<Vec<_>>()
                    .join(", ");
                for f in files.iter() {
                    report(FileOutcome::succeeded_with_message(f, None, format!("Used by: {summary}")));
                }
            }
            Err(e) => {
                for f in files.iter() {
                    report(FileOutcome::failed(f, e.clone()));
                }
            }
        }
    }
}

/// Sends images or PDFs to the default Windows printer.
pub struct PrintProvider;

impl PrintProvider {
    pub const ID: &'static str = "print";

    fn is_printable(path: &Path) -> bool {
        is_supported_image(path) || FileSet::ext_of(path).as_deref() == Some(".pdf")
    }
}

impl OperationProvider for PrintProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Actions || !files.all(Self::is_printable) {
            return Vec::new();
        }
        vec![OperationDescriptor {
            id: "action.print".into(),
            provider_id: Self::ID.into(),
            mode: OperationMode::Actions,
            label: "Print".into(),
            glyph: None,
            drop_text: "Print file".into(),
            drop_insert: "Print".into(),
            progress_title: "Sending to printer".into(),
            order: 236,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some("Sent to printer".into()),
        }]
    }

    fn execute(
        &self,
        _op: &OperationDescriptor,
        files: &FileSet,
        _ctx: &OperationContext,
        report: &dyn Fn(FileOutcome),
        cancel: &CancellationToken,
    ) {
        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            match WinShellIntegration::print_file(f) {
                Ok(()) => report(FileOutcome::succeeded(f, None)),
                Err(e) => report(FileOutcome::failed(f, e)),
            }
        }
    }
}
