use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::file_set::FileSet;
use crate::operations::{OperationDescriptor, OperationMode};

/// Kind of user-defined custom Orbit wheel element.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum CustomActionKind {
    /// Run a Windows batch script (`.bat` or `.cmd`), passing dropped file(s).
    #[default]
    BatScript,
    /// Run a console command template (e.g. `certutil -hashfile {file} SHA256`).
    ConsoleCommand,
    /// Open or share dropped file(s) with a specific application (`.exe`, `.lnk`, or command).
    OpenWithApp,
}

impl CustomActionKind {
    pub fn short_badge(self) -> &'static str {
        match self {
            Self::BatScript => "BAT",
            Self::ConsoleCommand => "CMD",
            Self::OpenWithApp => "APP",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::BatScript => "Batch script (.bat / .cmd)",
            Self::ConsoleCommand => "Console command",
            Self::OpenWithApp => "Open / share with app",
        }
    }

    pub fn glyph(self) -> &'static str {
        match self {
            Self::BatScript => "\u{E756}",
            Self::ConsoleCommand => "\u{E756}",
            Self::OpenWithApp => "\u{E7AC}",
        }
    }
}

fn default_custom_mode() -> OperationMode {
    OperationMode::Actions
}

fn default_true() -> bool {
    true
}

/// A user-defined custom slice added to the Orbit wheel from Settings -> Wheel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomWheelAction {
    /// Stable unique slug identifier; wheel operation id is `custom.<id>`.
    #[serde(default)]
    pub id: String,
    /// Short label displayed on the wheel slice.
    pub name: String,
    /// Action execution kind: `.bat` script, console command, or app launcher.
    #[serde(default)]
    pub kind: CustomActionKind,
    /// Script path (`.bat`/`.cmd`), console command, or app executable/shortcut path.
    pub target: String,
    /// Optional argument template supporting `{file}`, `{files}`, `{dir}`, `{name}`, `{stem}`, `{ext}`.
    #[serde(default)]
    pub arguments: String,
    /// Wheel mode where this slice appears (`Convert`, `Tools`, or `Actions`).
    #[serde(default = "default_custom_mode")]
    pub mode: OperationMode,
    /// Optional comma/semicolon/space separated extensions (e.g. `.png, .jpg`). Empty = any file.
    #[serde(default)]
    pub extensions: String,
    /// When `true`, invoke once per dropped file instead of passing all files in one invocation.
    #[serde(default)]
    pub run_per_file: bool,
    /// When `true`, show a visible console window for batch scripts and console commands.
    #[serde(default = "default_true")]
    pub show_console: bool,
    /// Master on/off toggle for this custom element.
    #[serde(default = "default_true")]
    pub enabled: bool,
}

impl Default for CustomWheelAction {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            kind: CustomActionKind::BatScript,
            target: String::new(),
            arguments: String::new(),
            mode: OperationMode::Actions,
            extensions: String::new(),
            run_per_file: false,
            show_console: true,
            enabled: true,
        }
    }
}

impl CustomWheelAction {
    pub const PROVIDER_ID: &'static str = "custom.actions";
    pub const OP_PREFIX: &'static str = "custom.";
    pub const MAX_ACTIONS: usize = 40;

    /// Operation descriptor ID for this custom action (`custom.<id>`).
    pub fn op_id(&self) -> String {
        format!("{}{}", Self::OP_PREFIX, self.id)
    }

    /// Parses the optional extensions filter into normalized lowercase `.ext` strings.
    pub fn parsed_extensions(&self) -> Vec<String> {
        self.extensions
            .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
            .filter_map(|raw| {
                let t = raw.trim().trim_start_matches('*');
                if t.is_empty() {
                    return None;
                }
                let lower = t.to_ascii_lowercase();
                if lower.starts_with('.') {
                    Some(lower)
                } else {
                    Some(format!(".{lower}"))
                }
            })
            .collect()
    }

    /// Returns `true` if this custom action is enabled, valid, and matches all files in `files`.
    pub fn matches_files(&self, files: &FileSet) -> bool {
        if !self.enabled || files.is_empty() {
            return false;
        }
        if self.name.trim().is_empty() || self.target.trim().is_empty() {
            return false;
        }
        let exts = self.parsed_extensions();
        if exts.is_empty() {
            return true;
        }
        files.all(|p| {
            FileSet::ext_of(p)
                .map(|e| exts.iter().any(|allowed| allowed == &e))
                .unwrap_or(false)
        })
    }

    /// Converts this custom action into an `OperationDescriptor` for the radial wheel.
    pub fn to_descriptor(&self, index: usize) -> OperationDescriptor {
        let drop_text = match self.kind {
            CustomActionKind::BatScript => format!("Run {}", self.name),
            CustomActionKind::ConsoleCommand => format!("Run {}", self.name),
            CustomActionKind::OpenWithApp => format!("Open with {}", self.name),
        };
        OperationDescriptor {
            id: self.op_id(),
            provider_id: Self::PROVIDER_ID.to_string(),
            mode: self.mode,
            label: self.name.clone(),
            glyph: Some(self.kind.glyph().to_string()),
            drop_text,
            drop_insert: self.name.clone(),
            progress_title: self.name.clone(),
            order: 900 + index as i32,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some(self.name.clone()),
        }
    }

    /// Sanitizes and deduplicates a list of custom actions, assigning stable unique slug IDs.
    pub fn sanitize_list(actions: Vec<CustomWheelAction>) -> Vec<CustomWheelAction> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for mut action in actions {
            action.name = action.name.trim().to_string();
            action.target = action.target.trim().to_string();
            action.arguments = action.arguments.trim().to_string();
            action.extensions = action.extensions.trim().to_string();
            if action.name.is_empty() || action.target.is_empty() {
                continue;
            }
            let base = slugify(if action.id.trim().is_empty() {
                &action.name
            } else {
                &action.id
            });
            let mut candidate = base.clone();
            let mut n = 2usize;
            while !seen.insert(candidate.clone()) {
                candidate = format!("{base}-{n}");
                n += 1;
            }
            action.id = candidate;
            out.push(action);
            if out.len() >= Self::MAX_ACTIONS {
                break;
            }
        }
        out
    }
}

/// Checks whether a template string contains any AetherDrop file placeholder.
pub fn has_file_placeholder(template: &str) -> bool {
    ["{files}", "{file}", "{dir}", "{name}", "{stem}", "{ext}"]
        .iter()
        .any(|p| template.contains(p))
}

/// Quotes a path/token for Windows command lines when needed, guarding against
/// spaces and `cmd.exe` shell metacharacters.
pub fn quote_win_arg(value: &str) -> String {
    if value.is_empty() {
        return "\"\"".to_string();
    }
    if value.starts_with('"') && value.ends_with('"') && value.len() >= 2 {
        return value.to_string();
    }
    let needs_quoting = value.chars().any(|c| {
        matches!(
            c,
            ' ' | '\t' | '&' | '|' | '<' | '>' | '^' | '(' | ')' | '%' | '!' | ';' | ',' | '=' | '"'
        )
    });
    if needs_quoting {
        format!("\"{}\"", value.replace('"', "\\\""))
    } else {
        value.to_string()
    }
}

/// Expands AetherDrop placeholders (`{files}`, `{file}`, `{dir}`, `{name}`, `{stem}`, `{ext}`)
/// in `template` using either a specific `single_file` or the full `files` batch.
///
/// Quote-aware: when a placeholder is already wrapped inside `"..."` (for example
/// `rar a "{stem}.rar" {files}` or `"{dir}\{stem}.rar"`), the raw unquoted value is
/// substituted so double quotes are never nested. Outside quotes, values containing
/// spaces or shell metacharacters are automatically quoted.
pub fn expand_template(template: &str, files: &[PathBuf], single_file: Option<&Path>) -> String {
    let primary = single_file.or_else(|| files.first().map(PathBuf::as_path));
    let raw_file = primary
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    let quoted_file = if raw_file.is_empty() {
        String::new()
    } else {
        quote_win_arg(&raw_file)
    };

    let raw_files = if let Some(single) = single_file {
        single.to_string_lossy().to_string()
    } else {
        files
            .iter()
            .map(|p| p.to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let quoted_files = if let Some(single) = single_file {
        quote_win_arg(&single.to_string_lossy())
    } else {
        files
            .iter()
            .map(|p| quote_win_arg(&p.to_string_lossy()))
            .collect::<Vec<_>>()
            .join(" ")
    };

    let raw_dir = primary
        .and_then(|p| if p.is_dir() { Some(p) } else { p.parent() })
        .map(|d| d.to_string_lossy().to_string())
        .unwrap_or_default();
    let quoted_dir = if raw_dir.is_empty() {
        String::new()
    } else {
        quote_win_arg(&raw_dir)
    };

    let raw_name = primary
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let quoted_name = if raw_name.is_empty() {
        String::new()
    } else {
        quote_win_arg(&raw_name)
    };

    let raw_stem = primary
        .and_then(|p| p.file_stem())
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let quoted_stem = if raw_stem.is_empty() {
        String::new()
    } else {
        quote_win_arg(&raw_stem)
    };

    let raw_ext = primary
        .and_then(|p| p.extension())
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();

    let tokens: [(&str, &str, &str); 6] = [
        ("{files}", &raw_files, &quoted_files),
        ("{file}", &raw_file, &quoted_file),
        ("{dir}", &raw_dir, &quoted_dir),
        ("{name}", &raw_name, &quoted_name),
        ("{stem}", &raw_stem, &quoted_stem),
        ("{ext}", &raw_ext, &raw_ext),
    ];

    let mut out = String::with_capacity(template.len() + 64);
    let mut in_quotes = false;
    let mut i = 0usize;
    let bytes = template.as_bytes();

    while i < bytes.len() {
        if bytes[i] == b'"' {
            in_quotes = !in_quotes;
            out.push('"');
            i += 1;
            continue;
        }
        if bytes[i] == b'{' {
            let rest = &template[i..];
            let mut matched = false;
            for &(pat, raw_val, quoted_val) in &tokens {
                if rest.starts_with(pat) {
                    out.push_str(if in_quotes { raw_val } else { quoted_val });
                    i += pat.len();
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
        }
        let ch = template[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }

    out
}

fn slugify(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "action".to_string()
    } else {
        trimmed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_and_deduplicates_custom_actions() {
        let raw = vec![
            CustomWheelAction {
                name: "Optimize Image".into(),
                target: r"C:\scripts\opt.bat".into(),
                ..Default::default()
            },
            CustomWheelAction {
                name: "Optimize Image".into(),
                target: r"C:\scripts\opt2.bat".into(),
                ..Default::default()
            },
            CustomWheelAction {
                name: "   ".into(),
                target: "invalid".into(),
                ..Default::default()
            },
        ];
        let clean = CustomWheelAction::sanitize_list(raw);
        assert_eq!(clean.len(), 2);
        assert_eq!(clean[0].id, "optimize-image");
        assert_eq!(clean[1].id, "optimize-image-2");
        assert_eq!(clean[0].op_id(), "custom.optimize-image");
    }

    #[test]
    fn matches_extensions_case_insensitively() {
        let action = CustomWheelAction {
            id: "img".into(),
            name: "Photoshop".into(),
            kind: CustomActionKind::OpenWithApp,
            target: r"C:\Program Files\Photoshop.exe".into(),
            extensions: "png, .JPG; webp".into(),
            ..Default::default()
        };
        assert!(action.matches_files(&FileSet::from_paths(["a.PNG", "b.jpg"])));
        assert!(!action.matches_files(&FileSet::from_paths(["a.png", "doc.pdf"])));
    }

    #[test]
    fn expands_file_placeholders_with_quoting() {
        let files = vec![
            PathBuf::from(r"C:\My Photos\cat pic.png"),
            PathBuf::from(r"C:\My Photos\dog.png"),
        ];
        let out = expand_template("--in {file} --all {files} --dir {dir} --ext {ext}", &files, None);
        assert!(out.contains("\"C:\\My Photos\\cat pic.png\""));
        assert!(out.contains("C:\\My Photos\\dog.png") || out.contains("\"C:\\My Photos\\dog.png\""));
        assert!(out.contains("--ext .png"));

        // Quote-aware expansion for user commands like WinRAR: rar a "{stem}.rar" {files}
        let rar = expand_template("rar a \"{stem}.rar\" {files}", &files, None);
        assert_eq!(
            rar,
            "rar a \"cat pic.rar\" \"C:\\My Photos\\cat pic.png\" \"C:\\My Photos\\dog.png\""
        );
        let full_out = expand_template("rar a \"{dir}\\{stem}.rar\" \"{file}\"", &files, None);
        assert_eq!(
            full_out,
            "rar a \"C:\\My Photos\\cat pic.rar\" \"C:\\My Photos\\cat pic.png\""
        );
    }

    #[test]
    fn quotes_windows_shell_metacharacters() {
        assert_eq!(quote_win_arg("simple.txt"), "simple.txt");
        assert_eq!(quote_win_arg("a|b.txt"), "\"a|b.txt\"");
        assert_eq!(quote_win_arg("a&b^c.txt"), "\"a&b^c.txt\"");
        assert_eq!(quote_win_arg("100%done.txt"), "\"100%done.txt\"");
        assert_eq!(quote_win_arg("a;b<c>d.txt"), "\"a;b<c>d.txt\"");
    }
}
