use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::settings::AppSettings;

/// Portable settings envelope matching AetherDrop's `ODS1.` sync format.
#[derive(Debug, Serialize, Deserialize)]
struct SyncEnvelope {
    app: String,
    kind: String,
    version: u32,
    settings: Map<String, Value>,
}

/// 38 portable settings fields shared across machines via code or sync folder.
const SHARED_FIELDS: &[&str] = &[
    "showCompletionNotifications",
    "notifications",
    "revealWhenDone",
    "theme",
    "language",
    "useWindowsAccent",
    "wheelSize",
    "reduceMotion",
    "glassLook",
    "christmasLook",
    "triggerKey",
    "keyboardShortcut",
    "wheelShortcut",
    "keepOpenOnCentre",
    "pointAtFile",
    "useClipboard",
    "pasteAsFile",
    "contextMenu",
    "resortAfterRename",
    "lastUsedFirst",
    "showSizeEstimates",
    "hiddenOptions",
    "optionOrder",
    "customActions",
    "offerUndo",
    "arrowHeadAtStart",
    "outputLocation",
    "jpegQuality",
    "workOnlyInExplorer",
    "safeDrag",
    "extendedDragDetection",
    "checkForUpdates",
    "autoInstallUpdates",
    "showWhatsNew",
    "screenTextOn",
    "screenTextShortcut",
    "sleepApps",
    "inputLockOn",
    "inputLockShortcut",
    "inputLockMouse",
    "focusFollowsMouse",
    "focusRaise",
    "focusDelayMs",
    "mouseToNewWindows",
];

pub struct SettingsSync;

impl SettingsSync {
    pub const CODE_PREFIX: &'static str = "ODS1.";
    pub const SYNC_FILE_NAME: &'static str = "AetherDrop settings.json";

    /// Encodes portable settings fields into a compact `ODS1.<base64url>` code.
    pub fn export_code(settings: &AppSettings) -> Result<String, String> {
        let envelope = Self::build_envelope(settings)?;
        let json = serde_json::to_vec(&envelope).map_err(|e| e.to_string())?;
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&json).map_err(|e| e.to_string())?;
        let compressed = encoder.finish().map_err(|e| e.to_string())?;
        Ok(format!("{}{}", Self::CODE_PREFIX, URL_SAFE_NO_PAD.encode(compressed)))
    }

    /// Decodes an `ODS1.` code and merges portable fields into `target`.
    pub fn import_code(code: &str, target: &mut AppSettings) -> Result<usize, String> {
        let trimmed = code.trim();
        let payload = trimmed
            .strip_prefix(Self::CODE_PREFIX)
            .ok_or_else(|| "Not a valid AetherDrop settings code.".to_string())?;
        let compressed = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| "Settings code could not be decoded.".to_string())?;
        let mut decoder = DeflateDecoder::new(&compressed[..]);
        let mut raw = Vec::new();
        decoder
            .read_to_end(&mut raw)
            .map_err(|_| "Settings code is corrupted.".to_string())?;
        let envelope: SyncEnvelope =
            serde_json::from_slice(&raw).map_err(|_| "Settings code format is invalid.".to_string())?;
        Self::apply_envelope(&envelope, target)
    }

    pub fn write_sync_file(folder: &Path, settings: &AppSettings) -> Result<(), String> {
        fs::create_dir_all(folder).map_err(|e| e.to_string())?;
        let envelope = Self::build_envelope(settings)?;
        let json = serde_json::to_string_pretty(&envelope).map_err(|e| e.to_string())?;
        let target = folder.join(Self::SYNC_FILE_NAME);
        let tmp = folder.join(".aetherdrop-sync.tmp");
        fs::write(&tmp, json).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &target).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn read_sync_file(folder: &Path, target: &mut AppSettings) -> Result<usize, String> {
        let file = folder.join(Self::SYNC_FILE_NAME);
        let raw = fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let envelope: SyncEnvelope = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
        Self::apply_envelope(&envelope, target)
    }

    fn build_envelope(settings: &AppSettings) -> Result<SyncEnvelope, String> {
        let full = serde_json::to_value(settings).map_err(|e| e.to_string())?;
        let obj = full.as_object().ok_or("settings serialization failed")?;
        let mut shared = Map::new();
        for &key in SHARED_FIELDS {
            if let Some(val) = obj.get(key) {
                shared.insert(key.to_string(), val.clone());
            }
        }
        Ok(SyncEnvelope {
            app: "AetherDrop".to_string(),
            kind: "settings".to_string(),
            version: 1,
            settings: shared,
        })
    }

    fn apply_envelope(envelope: &SyncEnvelope, target: &mut AppSettings) -> Result<usize, String> {
        if (envelope.app != "AetherDrop" && envelope.app != "OrbitDrop")
            || envelope.kind != "settings"
        {
            return Err("This is not an AetherDrop settings export.".to_string());
        }
        let mut current = serde_json::to_value(&*target).map_err(|e| e.to_string())?;
        let obj = current.as_object_mut().ok_or("settings object error")?;
        let mut applied = 0usize;
        for &key in SHARED_FIELDS {
            if let Some(val) = envelope.settings.get(key) {
                obj.insert(key.to_string(), val.clone());
                applied += 1;
            }
        }
        let mut merged: AppSettings = serde_json::from_value(current).map_err(|e| e.to_string())?;
        merged.normalize();
        *target = merged;
        Ok(applied)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AppTheme, WheelSize};

    #[test]
    fn roundtrips_ods1_code() {
        let mut src = AppSettings::default();
        src.theme = AppTheme::Dark;
        src.wheel_size = WheelSize::Large;
        src.jpeg_quality = 85;
        src.hidden_options = vec!["image.convert.bmp".to_string(), "group:actions.share".to_string()];
        src.custom_actions = vec![aetherdrop_core::CustomWheelAction {
            id: "send-app".to_string(),
            name: "Notepad".to_string(),
            kind: aetherdrop_core::CustomActionKind::OpenWithApp,
            target: "notepad.exe".to_string(),
            ..Default::default()
        }];
        let code = SettingsSync::export_code(&src).unwrap();
        assert!(code.starts_with("ODS1."));

        let mut dst = AppSettings::default();
        let count = SettingsSync::import_code(&code, &mut dst).unwrap();
        assert!(count > 30);
        assert_eq!(dst.theme, AppTheme::Dark);
        assert_eq!(dst.wheel_size, WheelSize::Large);
        assert_eq!(dst.jpeg_quality, 85);
        assert_eq!(dst.hidden_options, src.hidden_options);
        assert_eq!(dst.custom_actions.len(), 1);
        assert_eq!(dst.custom_actions[0].name, "Notepad");
    }
}
