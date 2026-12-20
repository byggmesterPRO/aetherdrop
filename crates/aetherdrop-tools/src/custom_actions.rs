use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use aetherdrop_core::{
    expand_template, quote_win_arg, CancellationToken, CustomActionKind, CustomWheelAction,
    FileOutcome, FileSet, OperationContext, OperationDescriptor, OperationMode, OperationProvider,
    WebLink,
};
use aetherdrop_windows::WinShellIntegration;
use parking_lot::RwLock;

const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Executes user-defined custom Orbit wheel elements:
/// `.bat`/`.cmd` scripts, console commands, and opening/sharing files with specific apps.
pub struct CustomActionsProvider {
    actions: Arc<RwLock<Vec<CustomWheelAction>>>,
}

impl CustomActionsProvider {
    pub fn new(actions: Arc<RwLock<Vec<CustomWheelAction>>>) -> Self {
        Self { actions }
    }
}

impl OperationProvider for CustomActionsProvider {
    fn id(&self) -> &str {
        CustomWheelAction::PROVIDER_ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if files.is_empty() {
            return Vec::new();
        }
        let is_temp_link = files.any(WebLink::is_temp_shortcut);
        let guard = self.actions.read();
        guard
            .iter()
            .enumerate()
            .filter(|(_, a)| {
                if a.mode != mode || !a.matches_files(files) {
                    return false;
                }
                // Don't clutter dragged web links with generic local-file scripts/commands
                // unless the user explicitly targeted `.url` extensions.
                if is_temp_link && a.extensions.trim().is_empty() {
                    return false;
                }
                true
            })
            .map(|(idx, a)| a.to_descriptor(idx))
            .collect()
    }

    fn execute(
        &self,
        op: &OperationDescriptor,
        files: &FileSet,
        _ctx: &OperationContext,
        report: &dyn Fn(FileOutcome),
        cancel: &CancellationToken,
    ) {
        let action = {
            let guard = self.actions.read();
            guard.iter().find(|a| a.op_id() == op.id).cloned()
        };

        let Some(action) = action else {
            for f in files.iter() {
                report(FileOutcome::failed(
                    f,
                    "This custom Orbit element no longer exists.",
                ));
            }
            return;
        };

        if action.run_per_file {
            for f in files.iter() {
                if cancel.is_canceled() {
                    report(FileOutcome::canceled(f));
                    continue;
                }
                let batch = std::slice::from_ref(f);
                match run_action_for_batch(&action, batch, Some(f)) {
                    Ok(msg) => report(FileOutcome::succeeded_with_message(f, None, msg)),
                    Err(e) => report(FileOutcome::failed(f, e)),
                }
            }
        } else {
            if cancel.is_canceled() {
                for f in files.iter() {
                    report(FileOutcome::canceled(f));
                }
                return;
            }
            match run_action_for_batch(&action, files.paths(), None) {
                Ok(msg) => {
                    for f in files.iter() {
                        report(FileOutcome::succeeded_with_message(f, None, msg.clone()));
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
}

fn working_dir_for(files: &[PathBuf], fallback_target: &str) -> PathBuf {
    if let Some(first) = files.first() {
        if first.is_dir() {
            return first.clone();
        }
        if let Some(parent) = first.parent().filter(|p| !p.as_os_str().is_empty()) {
            if parent.exists() {
                return parent.to_path_buf();
            }
        }
    }
    let tp = Path::new(fallback_target);
    if let Some(parent) = tp.parent().filter(|p| p.exists()) {
        return parent.to_path_buf();
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn run_action_for_batch(
    action: &CustomWheelAction,
    files: &[PathBuf],
    single: Option<&Path>,
) -> Result<String, String> {
    let workdir = working_dir_for(files, &action.target);

    match action.kind {
        CustomActionKind::BatScript => run_bat_script(action, files, single, &workdir),
        CustomActionKind::ConsoleCommand => run_console_command(action, files, single, &workdir),
        CustomActionKind::OpenWithApp => run_open_with_app(action, files, single, &workdir),
    }
}

fn run_bat_script(
    action: &CustomWheelAction,
    files: &[PathBuf],
    single: Option<&Path>,
    workdir: &Path,
) -> Result<String, String> {
    let script_path = Path::new(action.target.trim().trim_matches('"'));
    if !script_path.exists() {
        return Err(format!(
            "Batch script not found: {}",
            script_path.display()
        ));
    }

    let args_str = if action.arguments.trim().is_empty() {
        files
            .iter()
            .map(|p| quote_win_arg(&p.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        expand_template(&action.arguments, files, single)
    };

    let quoted_script = format!("\"{}\"", script_path.to_string_lossy());
    let inner_cmd = if args_str.is_empty() {
        format!("call {quoted_script}")
    } else {
        format!("call {quoted_script} {args_str}")
    };

    if action.show_console {
        Command::new("cmd.exe")
            .raw_arg(format!("/C \"{inner_cmd}\""))
            .current_dir(workdir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|e| format!("Failed to start batch script: {e}"))?;
        Ok(format!("Started {}", action.name))
    } else {
        let output = Command::new("cmd.exe")
            .raw_arg(format!("/C \"{inner_cmd}\""))
            .current_dir(workdir)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to run batch script: {e}"))?;
        summarize_command_output(&action.name, output)
    }
}

fn run_console_command(
    action: &CustomWheelAction,
    files: &[PathBuf],
    single: Option<&Path>,
    workdir: &Path,
) -> Result<String, String> {
    let expanded_target = expand_template(&action.target, files, single);
    let expanded_args = if action.arguments.trim().is_empty() {
        String::new()
    } else {
        expand_template(&action.arguments, files, single)
    };
    let full_cmd = if expanded_args.is_empty() {
        expanded_target
    } else {
        format!("{expanded_target} {expanded_args}")
    };

    if action.show_console {
        Command::new("cmd.exe")
            .raw_arg(format!("/K \"{full_cmd}\""))
            .current_dir(workdir)
            .creation_flags(CREATE_NEW_CONSOLE)
            .spawn()
            .map_err(|e| format!("Failed to open console command: {e}"))?;
        Ok(format!("Started {}", action.name))
    } else {
        let output = Command::new("cmd.exe")
            .raw_arg(format!("/C \"{full_cmd}\""))
            .current_dir(workdir)
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("Failed to run command: {e}"))?;
        summarize_command_output(&action.name, output)
    }
}

fn run_open_with_app(
    action: &CustomWheelAction,
    files: &[PathBuf],
    single: Option<&Path>,
    workdir: &Path,
) -> Result<String, String> {
    let target = action.target.trim().trim_matches('"');
    let lower = target.to_ascii_lowercase();
    let is_shortcut_or_uri = lower.ends_with(".lnk") || target.contains("://") || lower.starts_with("mailto:");

    let has_custom_args = !action.arguments.trim().is_empty();
    let expanded_args = if has_custom_args {
        expand_template(&action.arguments, files, single)
    } else {
        files
            .iter()
            .map(|p| quote_win_arg(&p.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    };

    if is_shortcut_or_uri {
        let expanded_target = expand_template(target, files, single);
        let params = if expanded_target != target && !has_custom_args {
            None
        } else {
            Some(expanded_args.as_str())
        };
        WinShellIntegration::shell_open(&expanded_target, params, Some(workdir))?;
        return Ok(format!("Sent to {}", action.name));
    }

    let mut cmd = Command::new(target);
    cmd.current_dir(workdir);
    if has_custom_args {
        cmd.raw_arg(&expanded_args);
    } else {
        for f in files {
            cmd.arg(f);
        }
    }

    match cmd.spawn() {
        Ok(_) => Ok(format!("Sent to {}", action.name)),
        Err(spawn_err) => {
            // Fallback to ShellExecuteW for registered App Paths / shortcuts / UAC apps.
            WinShellIntegration::shell_open(target, Some(&expanded_args), Some(workdir))
                .map(|()| format!("Sent to {}", action.name))
                .map_err(|_| format!("Could not launch '{}': {spawn_err}", action.name))
        }
    }
}

fn summarize_command_output(
    name: &str,
    output: std::process::Output,
) -> Result<String, String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.success() {
        let last_line = stdout
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(|l| l.trim().chars().take(90).collect::<String>());
        Ok(last_line.unwrap_or_else(|| format!("Completed {name}")))
    } else {
        let err_line = stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .or_else(|| stdout.lines().rev().find(|l| !l.trim().is_empty()))
            .map(|l| l.trim().chars().take(120).collect::<String>());
        let code = output.status.code().unwrap_or(-1);
        Err(err_line.unwrap_or_else(|| format!("{name} exited with code {code}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aetherdrop_core::operations::NullShellIntegration;
    use aetherdrop_core::OutcomeStatus;

    #[test]
    fn executes_bat_script_and_console_command_silently() {
        let dir = std::env::temp_dir().join("aetherdrop-custom-actions-test");
        let _ = std::fs::create_dir_all(&dir);

        let sample = dir.join("hello world.txt");
        std::fs::write(&sample, "payload").unwrap();

        let marker = dir.join("bat-ran.txt");
        let _ = std::fs::remove_file(&marker);

        let bat = dir.join("test script.bat");
        std::fs::write(
            &bat,
            format!("@echo off\r\necho %~1 > \"{}\"\r\necho OK_BAT\r\n", marker.display()),
        )
        .unwrap();

        let actions = Arc::new(RwLock::new(vec![
            CustomWheelAction {
                id: "my-bat".into(),
                name: "My Bat".into(),
                kind: CustomActionKind::BatScript,
                target: bat.to_string_lossy().to_string(),
                arguments: String::new(),
                mode: OperationMode::Actions,
                extensions: ".txt".into(),
                run_per_file: false,
                show_console: false,
                enabled: true,
            },
            CustomWheelAction {
                id: "my-cmd".into(),
                name: "Echo Name".into(),
                kind: CustomActionKind::ConsoleCommand,
                target: "echo NAME={name}".into(),
                arguments: String::new(),
                mode: OperationMode::Tools,
                extensions: String::new(),
                run_per_file: false,
                show_console: false,
                enabled: true,
            },
        ]));

        let provider = CustomActionsProvider::new(actions);
        let fs_set = FileSet::from_paths([sample.clone()]);

        let ops_actions = provider.get_operations(&fs_set, OperationMode::Actions);
        assert_eq!(ops_actions.len(), 1);
        assert_eq!(ops_actions[0].id, "custom.my-bat");

        let ctx = OperationContext::new(Arc::new(NullShellIntegration));
        let cancel = CancellationToken::new();
        let outcomes = parking_lot::Mutex::new(Vec::new());
        provider.execute(&ops_actions[0], &fs_set, &ctx, &|o| outcomes.lock().push(o), &cancel);

        let res = outcomes.lock().clone();
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].status, OutcomeStatus::Succeeded);
        assert_eq!(res[0].message.as_deref(), Some("OK_BAT"));
        let marker_text = std::fs::read_to_string(&marker).unwrap();
        assert!(marker_text.contains("hello world.txt"));

        // Now test ConsoleCommand
        let ops_tools = provider.get_operations(&fs_set, OperationMode::Tools);
        assert_eq!(ops_tools.len(), 1);
        outcomes.lock().clear();
        provider.execute(&ops_tools[0], &fs_set, &ctx, &|o| outcomes.lock().push(o), &cancel);
        let res2 = outcomes.lock().clone();
        assert_eq!(res2.len(), 1);
        assert_eq!(res2[0].status, OutcomeStatus::Succeeded);
        assert!(res2[0].message.as_deref().unwrap_or("").contains("hello world.txt"));
    }
}
