use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aetherdrop_conversion::{
    is_audio, is_media, is_pdf, is_supported_image, is_video, load_image_any, pdf_page_count,
    probe_media_info, run_ffmpeg_with_progress, CREATE_NO_WINDOW,
};
use aetherdrop_core::{
    CancellationToken, ExifToolResult, ExifToolTag, FileOutcome, FileSet, OperationContext,
    OperationDescriptor, OperationGroup, OperationInput, OperationMode, OperationProvider,
    PlainError, SafeOutput, WebLink,
};

const STRIP_EXTS: &[&str] = &[".jpg", ".jpeg", ".jpe", ".jfif", ".png", ".mp3", ".flac"];
const LOCATION_EXTS: &[&str] = &[
    ".jpg", ".jpeg", ".jpe", ".jfif", ".png", ".heic", ".heif", ".avif", ".webp", ".tif", ".tiff",
];

/// Returns `true` if AetherDrop can strip all metadata from `path` (images, audio, and all video formats).
pub fn can_strip_metadata(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    if is_video(path) || is_audio(path) {
        return true;
    }
    FileSet::ext_of(path)
        .map(|e| STRIP_EXTS.contains(&e.as_str()) || LOCATION_EXTS.contains(&e.as_str()))
        .unwrap_or(false)
}

/// Returns `true` if AetherDrop offers targeted GPS-only removal for `path`.
pub fn can_strip_location(path: &Path) -> bool {
    path.is_file()
        && FileSet::ext_of(path)
            .map(|e| LOCATION_EXTS.contains(&e.as_str()))
            .unwrap_or(false)
}

/// Pure-byte lossless metadata & GPS location stripper matching AetherDrop's `MetadataStripper`.
pub struct MetadataStripper;

impl MetadataStripper {
    /// Losslessly strips metadata segments from JPEG, PNG, MP3, or FLAC bytes.
    pub fn strip_all(ext: &str, data: &[u8]) -> Result<Vec<u8>, String> {
        match ext {
            ".jpg" | ".jpeg" | ".jpe" | ".jfif" => Self::strip_jpeg(data),
            ".png" => Self::strip_png(data),
            ".mp3" => Ok(Self::strip_mp3(data)),
            ".flac" => Self::strip_flac(data),
            _ => Err(format!("Metadata stripping is not supported for {ext}")),
        }
    }

    /// Strips JPEG APP1 (EXIF/XMP), APP13 (IPTC), and COM segments while keeping ICC (APP2) and image data intact.
    pub fn strip_jpeg(data: &[u8]) -> Result<Vec<u8>, String> {
        if data.len() < 4 || data[0] != 0xFF || data[1] != 0xD8 {
            return Err("Not a valid JPEG file.".to_string());
        }
        let mut out = Vec::with_capacity(data.len());
        out.extend_from_slice(&[0xFF, 0xD8]);
        let mut i = 2usize;
        while i + 1 < data.len() {
            if data[i] != 0xFF {
                out.extend_from_slice(&data[i..]);
                break;
            }
            let marker = data[i + 1];
            // SOS (0xDA) starts entropy-coded image data until EOI
            if marker == 0xDA {
                out.extend_from_slice(&data[i..]);
                break;
            }
            if marker == 0xD9 {
                out.extend_from_slice(&[0xFF, 0xD9]);
                break;
            }
            if marker == 0x00 || (0xD0..=0xD7).contains(&marker) || marker == 0x01 {
                out.extend_from_slice(&data[i..i + 2]);
                i += 2;
                continue;
            }
            if i + 4 > data.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([data[i + 2], data[i + 3]]) as usize;
            if seg_len < 2 || i + 2 + seg_len > data.len() {
                return Err("Truncated JPEG segment.".to_string());
            }
            let drop_segment = matches!(marker, 0xE1 | 0xED | 0xFE)
                || ((0xE3..=0xEF).contains(&marker) && marker != 0xEE);
            if !drop_segment {
                out.extend_from_slice(&data[i..i + 2 + seg_len]);
            }
            i += 2 + seg_len;
        }
        Ok(out)
    }

    /// Strips PNG text, EXIF, and timestamp chunks (`tEXt`, `zTXt`, `iTXt`, `eXIf`, `tIME`).
    pub fn strip_png(data: &[u8]) -> Result<Vec<u8>, String> {
        const SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
        if data.len() < 8 || &data[..8] != SIG {
            return Err("Not a valid PNG file.".to_string());
        }
        let mut out = Vec::with_capacity(data.len());
        out.extend_from_slice(SIG);
        let mut i = 8usize;
        while i + 12 <= data.len() {
            let len = u32::from_be_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]) as usize;
            let chunk_type = &data[i + 4..i + 8];
            let total = 12 + len;
            if i + total > data.len() {
                return Err("Truncated PNG chunk.".to_string());
            }
            let drop_chunk = matches!(
                chunk_type,
                b"tEXt" | b"zTXt" | b"iTXt" | b"eXIf" | b"tIME"
            );
            if !drop_chunk {
                out.extend_from_slice(&data[i..i + total]);
            }
            i += total;
            if chunk_type == b"IEND" {
                break;
            }
        }
        Ok(out)
    }

    /// Strips ID3v2 header and ID3v1 footer from MP3 bytes.
    pub fn strip_mp3(data: &[u8]) -> Vec<u8> {
        let mut start = 0usize;
        if data.len() >= 10 && &data[..3] == b"ID3" {
            let size = (((data[6] & 0x7F) as usize) << 21)
                | (((data[7] & 0x7F) as usize) << 14)
                | (((data[8] & 0x7F) as usize) << 7)
                | ((data[9] & 0x7F) as usize);
            let footer = if (data[5] & 0x10) != 0 { 10 } else { 0 };
            let header_total = 10 + size + footer;
            if header_total < data.len() {
                start = header_total;
            }
        }
        let mut end = data.len();
        if end >= start + 128 && &data[end - 128..end - 125] == b"TAG" {
            end -= 128;
        }
        data[start..end].to_vec()
    }

    /// Strips VORBIS_COMMENT and PICTURE metadata blocks from FLAC while preserving STREAMINFO/SEEKTABLE/CUESHEET.
    pub fn strip_flac(data: &[u8]) -> Result<Vec<u8>, String> {
        if data.len() < 4 || &data[..4] != b"fLaC" {
            return Err("Not a valid FLAC file.".to_string());
        }
        let mut kept_blocks: Vec<(u8, Vec<u8>)> = Vec::new();
        let mut i = 4usize;
        let mut is_last = false;
        while !is_last && i + 4 <= data.len() {
            let header = data[i];
            is_last = (header & 0x80) != 0;
            let block_type = header & 0x7F;
            let len = ((data[i + 1] as usize) << 16)
                | ((data[i + 2] as usize) << 8)
                | (data[i + 3] as usize);
            if i + 4 + len > data.len() {
                return Err("Truncated FLAC metadata block.".to_string());
            }
            // Keep STREAMINFO (0), SEEKTABLE (3), CUESHEET (5)
            if matches!(block_type, 0 | 3 | 5) {
                kept_blocks.push((block_type, data[i + 4..i + 4 + len].to_vec()));
            }
            i += 4 + len;
        }
        let mut out = Vec::with_capacity(data.len());
        out.extend_from_slice(b"fLaC");
        let last_idx = kept_blocks.len().saturating_sub(1);
        for (idx, (btype, payload)) in kept_blocks.into_iter().enumerate() {
            let flag = if idx == last_idx { 0x80 | btype } else { btype };
            let len = payload.len();
            out.push(flag);
            out.push(((len >> 16) & 0xFF) as u8);
            out.push(((len >> 8) & 0xFF) as u8);
            out.push((len & 0xFF) as u8);
            out.extend_from_slice(&payload);
        }
        out.extend_from_slice(&data[i..]);
        Ok(out)
    }
}

/// Locates `exiftool.exe` across app dir, bundled `tools\`, PATH, `%LOCALAPPDATA%\Programs\ExifTool`, WinGet, and `C:\Tools`.
pub fn find_exiftool() -> Option<PathBuf> {
    let names = ["exiftool.exe", "ExifTool.exe", "exiftool(-k).exe"];
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for base in [
                dir.to_path_buf(),
                dir.join("tools"),
                dir.join("tools").join("exiftool"),
            ] {
                for n in names {
                    let p = base.join(n);
                    if p.is_file() {
                        return Some(p);
                    }
                }
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            for n in names {
                let p = dir.join(n);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        for sub in [
            local.join("Programs").join("ExifTool"),
            local.join("Microsoft").join("WinGet").join("Links"),
        ] {
            for n in names {
                let p = sub.join(n);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    for dir in [r"C:\Program Files\ExifTool", r"C:\Tools"] {
        for n in names {
            let p = Path::new(dir).join(n);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Runs `exiftool -j -G -charset utf8` silently and parses all metadata tags.
pub fn read_exiftool_tags(path: &Path) -> ExifToolResult {
    let Some(exe) = find_exiftool() else {
        return ExifToolResult {
            available: false,
            tags: Vec::new(),
            error: None,
        };
    };
    let output = match Command::new(exe)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-j", "-G", "-charset", "utf8", "-charset", "filename=utf8"])
        .arg(path)
        .stdin(Stdio::null())
        .output()
    {
        Ok(o) => o,
        Err(e) => {
            return ExifToolResult {
                available: true,
                tags: Vec::new(),
                error: Some(e.to_string()),
            };
        }
    };
    if !output.status.success() {
        return ExifToolResult {
            available: true,
            tags: Vec::new(),
            error: Some(String::from_utf8_lossy(&output.stderr).trim().to_string()),
        };
    }
    let parsed: Result<Vec<serde_json::Map<String, serde_json::Value>>, _> =
        serde_json::from_slice(&output.stdout);
    let Ok(mut arr) = parsed else {
        return ExifToolResult {
            available: true,
            tags: Vec::new(),
            error: Some("Could not parse ExifTool JSON output.".to_string()),
        };
    };
    let mut tags = Vec::new();
    if let Some(obj) = arr.pop() {
        for (k, v) in obj {
            if k == "SourceFile" || k == "ExifTool:ExifToolVersion" {
                continue;
            }
            let (group, name) = k.split_once(':').unwrap_or(("File", k.as_str()));
            let val = match v {
                serde_json::Value::String(s) => s,
                other => other.to_string(),
            };
            tags.push(ExifToolTag {
                group: group.to_string(),
                name: name.to_string(),
                value: val,
            });
        }
    }
    ExifToolResult {
        available: true,
        tags,
        error: None,
    }
}

/// Structured file information for the modern Direct2D File Info window.
#[derive(Debug, Clone)]
pub struct FileInfoDetails {
    pub file_name: String,
    pub summary: String,
    pub kind_glyph: &'static str,
    pub facts: Vec<(String, String)>,
    pub exif_tags: Vec<(String, String, String)>,
    pub raw_report: String,
}

/// Instant (< 1 ms) basic filesystem facts so the File Info window opens immediately.
pub fn build_file_info_fast(path: &Path) -> FileInfoDetails {
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("(unknown)")
        .to_string();
    let ext = FileSet::ext_of(path).unwrap_or_default();
    let ext_label = ext.trim_start_matches('.').to_uppercase();

    let mut facts: Vec<(String, String)> = Vec::new();
    let mut summary_parts: Vec<String> = Vec::new();
    if !ext_label.is_empty() {
        summary_parts.push(ext_label);
    }
    if let Some(parent) = path.parent() {
        facts.push(("Location".into(), parent.display().to_string()));
    }
    if let Ok(meta) = fs::metadata(path) {
        let human = format_bytes(meta.len());
        summary_parts.push(human.clone());
        facts.push(("Size".into(), format!("{human} ({} bytes)", meta.len())));
        if let Ok(modified) = meta.modified() {
            let dt: chrono::DateTime<chrono::Local> = modified.into();
            facts.push(("Modified".into(), dt.format("%Y-%m-%d %H:%M:%S").to_string()));
        }
        if let Ok(created) = meta.created() {
            let dt: chrono::DateTime<chrono::Local> = created.into();
            facts.push(("Created".into(), dt.format("%Y-%m-%d %H:%M:%S").to_string()));
        }
    }

    let kind_glyph = if is_supported_image(path) {
        "\u{EB9F}"
    } else if aetherdrop_conversion::is_video(path) {
        "\u{E714}"
    } else if is_media(path) {
        "\u{E8D6}"
    } else if is_pdf(path) {
        "\u{EA90}"
    } else {
        "\u{E8A5}"
    };

    let mut report_lines = vec![
        format!("File: {file_name}"),
        format!("Path: {}", path.display()),
    ];
    for (k, v) in &facts {
        report_lines.push(format!("{k}: {v}"));
    }

    FileInfoDetails {
        file_name,
        summary: summary_parts.join(" · "),
        kind_glyph,
        facts,
        exif_tags: Vec::new(),
        raw_report: report_lines.join("\r\n"),
    }
}

/// Runs the slower inspection steps (dimensions/ffprobe/PDF pages, SHA-256, ExifTool)
/// sequentially and invokes callbacks so the UI can stream live progress smoothly.
#[allow(clippy::too_many_arguments)]
pub fn inspect_file_info_progressive<FStatus, FMedia, FFact, FExif, FDone>(
    path: &Path,
    base: &FileInfoDetails,
    on_status: FStatus,
    on_media: FMedia,
    on_fact: FFact,
    on_exif: FExif,
    on_done: FDone,
) where
    FStatus: Fn(f32, &str),
    FMedia: Fn(String, &'static str, Vec<(String, String)>),
    FFact: Fn(String, String),
    FExif: Fn(Vec<(String, String, String)>),
    FDone: Fn(String),
{
    let mut all_facts = base.facts.clone();
    let mut summary = base.summary.clone();

    // Stage 1: Format-specific inspection (dimensions / ffprobe / PDF pages)
    on_status(0.20, "Reading media & format properties…");
    let mut extra_facts: Vec<(String, String)> = Vec::new();
    let mut extra_summary: Vec<String> = Vec::new();
    if is_supported_image(path) {
        if let Ok(img) = load_image_any(path) {
            let dim = format!("{} × {} px", img.width(), img.height());
            extra_summary.push(dim.clone());
            extra_facts.push(("Dimensions".into(), dim));
            extra_facts.push(("Color".into(), format!("{:?}", img.color())));
        }
    } else if aetherdrop_conversion::is_video(path) {
        if let Some(m) = probe_media_info(path) {
            if let (Some(w), Some(h)) = (m.width, m.height) {
                let res = format!("{w} × {h} px");
                extra_summary.push(res.clone());
                extra_facts.push(("Resolution".into(), res));
            }
            if let Some(d) = m.duration_secs {
                let mins = (d / 60.0).floor() as u64;
                let secs = d - (mins as f64 * 60.0);
                let dur = format!("{mins:02}:{secs:04.1}");
                extra_summary.push(dur.clone());
                extra_facts.push(("Duration".into(), dur));
            }
            if let Some(vc) = m.video_codec {
                extra_facts.push(("Video codec".into(), vc));
            }
            if let Some(ac) = m.audio_codec {
                extra_facts.push(("Audio codec".into(), ac));
            }
            if let Some(br) = m.bitrate_kbps {
                extra_facts.push(("Bitrate".into(), format!("{br} kbps")));
            }
        }
    } else if is_media(path) {
        if let Some(m) = probe_media_info(path) {
            if let Some(d) = m.duration_secs {
                let mins = (d / 60.0).floor() as u64;
                let secs = d - (mins as f64 * 60.0);
                let dur = format!("{mins:02}:{secs:04.1}");
                extra_summary.push(dur.clone());
                extra_facts.push(("Duration".into(), dur));
            }
            if let Some(ac) = m.audio_codec {
                extra_facts.push(("Audio codec".into(), ac));
            }
            if let Some(br) = m.bitrate_kbps {
                extra_facts.push(("Bitrate".into(), format!("{br} kbps")));
            }
        }
    } else if is_pdf(path) {
        if let Some(pages) = pdf_page_count(path) {
            let p = format!("{pages} page(s)");
            extra_summary.push(p.clone());
            extra_facts.push(("Pages".into(), p));
        }
    }

    if !extra_summary.is_empty() {
        if summary.is_empty() {
            summary = extra_summary.join(" · ");
        } else {
            summary = format!("{summary} · {}", extra_summary.join(" · "));
        }
    }
    if !extra_facts.is_empty() {
        all_facts.extend(extra_facts.clone());
        on_media(summary, base.kind_glyph, extra_facts);
    }

    // Stage 2: SHA-256 checksum
    on_status(0.55, "Computing SHA-256 checksum…");
    if path.is_file() {
        if let Ok(hash) = SafeOutput::sha256(path) {
            all_facts.push(("SHA-256".into(), hash.clone()));
            on_fact("SHA-256".into(), hash);
        }
    }

    // Stage 3: ExifTool embedded metadata tags
    on_status(0.82, "Reading embedded ExifTool metadata…");
    let exif = read_exiftool_tags(path);
    let exif_tags: Vec<(String, String, String)> = exif
        .tags
        .into_iter()
        .map(|t| (t.group, t.name, t.value))
        .collect();
    if !exif_tags.is_empty() {
        on_exif(exif_tags.clone());
    }

    on_status(1.0, "Done");
    let mut report_lines = vec![
        format!("File: {}", base.file_name),
        format!("Path: {}", path.display()),
    ];
    for (k, v) in &all_facts {
        report_lines.push(format!("{k}: {v}"));
    }
    if !exif_tags.is_empty() {
        report_lines.push(String::new());
        report_lines.push(format!("--- ExifTool ({} tags) ---", exif_tags.len()));
        for (g, n, v) in &exif_tags {
            report_lines.push(format!("[{g}] {n}: {v}"));
        }
    }
    on_done(report_lines.join("\r\n"));
}

/// Builds structured facts + ExifTool tags + formatted text report for ANY file type.
pub fn build_file_info_details(path: &Path) -> FileInfoDetails {
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("(unknown)")
        .to_string();
    let ext = FileSet::ext_of(path).unwrap_or_default();
    let ext_label = ext.trim_start_matches('.').to_uppercase();

    let mut facts: Vec<(String, String)> = Vec::new();
    let mut summary_parts: Vec<String> = Vec::new();
    if !ext_label.is_empty() {
        summary_parts.push(ext_label.clone());
    }

    if let Some(parent) = path.parent() {
        facts.push(("Location".into(), parent.display().to_string()));
    }

    if let Ok(meta) = fs::metadata(path) {
        let human = format_bytes(meta.len());
        summary_parts.push(human.clone());
        facts.push(("Size".into(), format!("{human} ({} bytes)", meta.len())));
        if let Ok(modified) = meta.modified() {
            let dt: chrono::DateTime<chrono::Local> = modified.into();
            facts.push(("Modified".into(), dt.format("%Y-%m-%d %H:%M:%S").to_string()));
        }
        if let Ok(created) = meta.created() {
            let dt: chrono::DateTime<chrono::Local> = created.into();
            facts.push(("Created".into(), dt.format("%Y-%m-%d %H:%M:%S").to_string()));
        }
    }

    let kind_glyph = if is_supported_image(path) {
        if let Ok(img) = load_image_any(path) {
            let dim = format!("{} × {} px", img.width(), img.height());
            summary_parts.push(dim.clone());
            facts.push(("Dimensions".into(), dim));
            facts.push(("Color".into(), format!("{:?}", img.color())));
        }
        "\u{EB9F}" // Photo icon
    } else if aetherdrop_conversion::is_video(path) {
        if let Some(m) = probe_media_info(path) {
            if let (Some(w), Some(h)) = (m.width, m.height) {
                let res = format!("{w} × {h} px");
                summary_parts.push(res.clone());
                facts.push(("Resolution".into(), res));
            }
            if let Some(d) = m.duration_secs {
                let mins = (d / 60.0).floor() as u64;
                let secs = d - (mins as f64 * 60.0);
                let dur = format!("{mins:02}:{secs:04.1}");
                summary_parts.push(dur.clone());
                facts.push(("Duration".into(), dur));
            }
            if let Some(vc) = m.video_codec {
                facts.push(("Video codec".into(), vc));
            }
            if let Some(ac) = m.audio_codec {
                facts.push(("Audio codec".into(), ac));
            }
            if let Some(br) = m.bitrate_kbps {
                facts.push(("Bitrate".into(), format!("{br} kbps")));
            }
        }
        "\u{E714}" // Video icon
    } else if is_media(path) {
        if let Some(m) = probe_media_info(path) {
            if let Some(d) = m.duration_secs {
                let mins = (d / 60.0).floor() as u64;
                let secs = d - (mins as f64 * 60.0);
                let dur = format!("{mins:02}:{secs:04.1}");
                summary_parts.push(dur.clone());
                facts.push(("Duration".into(), dur));
            }
            if let Some(ac) = m.audio_codec {
                facts.push(("Audio codec".into(), ac));
            }
            if let Some(br) = m.bitrate_kbps {
                facts.push(("Bitrate".into(), format!("{br} kbps")));
            }
        }
        "\u{E8D6}" // Music icon
    } else if is_pdf(path) {
        if let Some(pages) = pdf_page_count(path) {
            let p = format!("{pages} page(s)");
            summary_parts.push(p.clone());
            facts.push(("Pages".into(), p));
        }
        "\u{EA90}" // PDF / Document icon
    } else {
        "\u{E8A5}" // Generic document icon
    };

    if path.is_file() {
        if let Ok(hash) = SafeOutput::sha256(path) {
            facts.push(("SHA-256".into(), hash));
        }
    }

    let exif = read_exiftool_tags(path);
    let exif_tags: Vec<(String, String, String)> = exif
        .tags
        .into_iter()
        .map(|t| (t.group, t.name, t.value))
        .collect();

    let mut report_lines = vec![
        format!("File: {file_name}"),
        format!("Path: {}", path.display()),
    ];
    for (k, v) in &facts {
        report_lines.push(format!("{k}: {v}"));
    }
    if !exif_tags.is_empty() {
        report_lines.push(String::new());
        report_lines.push(format!("--- ExifTool ({} tags) ---", exif_tags.len()));
        for (g, n, v) in &exif_tags {
            report_lines.push(format!("[{g}] {n}: {v}"));
        }
    }

    FileInfoDetails {
        file_name,
        summary: summary_parts.join(" · "),
        kind_glyph,
        facts,
        exif_tags,
        raw_report: report_lines.join("\r\n"),
    }
}

/// Formats a rich human-readable file information & metadata report for ANY file type.
pub fn build_file_info_report(path: &Path) -> String {
    build_file_info_details(path).raw_report
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub struct MetadataProvider;

impl MetadataProvider {
    pub const ID: &'static str = "metadata";
}

impl OperationProvider for MetadataProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Tools
            || !files.all_files()
            || files.any(WebLink::is_temp_shortcut)
        {
            return Vec::new();
        }
        let group = OperationGroup::new("metadata", "Metadata");
        let mut ops = Vec::new();
        if files.len() == 1 {
            ops.push(OperationDescriptor {
                id: "tool.meta.info".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Info & details".into(),
                glyph: None,
                drop_text: "Inspect or edit file metadata".into(),
                drop_insert: "Info".into(),
                progress_title: "Reading metadata".into(),
                order: 150,
                mirror_glyph: false,
                group: Some(group.clone()),
                needs_input: true,
                done_title: Some("Updated details".into()),
            });
        }
        if files.all(can_strip_metadata) {
            ops.push(OperationDescriptor {
                id: "tool.meta.strip".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Remove metadata".into(),
                glyph: None,
                drop_text: "Save a copy without metadata".into(),
                drop_insert: "Clean".into(),
                progress_title: "Removing metadata".into(),
                order: 151,
                mirror_glyph: false,
                group: Some(group.clone()),
                needs_input: false,
                done_title: Some("Removed metadata".into()),
            });
        }
        if files.all(can_strip_location) {
            ops.push(OperationDescriptor {
                id: "tool.meta.location".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Remove location".into(),
                glyph: None,
                drop_text: "Save a copy without GPS location".into(),
                drop_insert: "No GPS".into(),
                progress_title: "Removing location".into(),
                order: 152,
                mirror_glyph: false,
                group: Some(group),
                needs_input: false,
                done_title: Some("Removed location".into()),
            });
        }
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
        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            let dir = ctx.output.directory_for(f);
            let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("file");
            let ext = FileSet::ext_of(f).unwrap_or_default();

            let res = match op.id.as_str() {
                "tool.meta.strip" | "tool.meta.location" => {
                    let only_location = op.id == "tool.meta.location";
                    let suffix = if only_location {
                        " no location"
                    } else {
                        " clean"
                    };
                    strip_file_metadata(f, &dir, stem, &ext, suffix, only_location, ctx, cancel)
                }
                "tool.meta.info" => {
                    if let Some(OperationInput::Metadata(edit)) = &ctx.input {
                        if edit.strip_all {
                            strip_file_metadata(f, &dir, stem, &ext, " clean", false, ctx, cancel)
                        } else if edit.remove_location {
                            strip_file_metadata(
                                f,
                                &dir,
                                stem,
                                &ext,
                                " no location",
                                true,
                                ctx,
                                cancel,
                            )
                        } else {
                            report(FileOutcome::succeeded_with_message(f, None, "Inspected file info"));
                            continue;
                        }
                    } else {
                        report(FileOutcome::succeeded_with_message(f, None, "Inspected file info"));
                        continue;
                    }
                }
                _ => Err(io::Error::new(io::ErrorKind::Unsupported, "Unsupported metadata op")),
            };

            match res {
                Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
            }
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec!["Metadata: file info & ExifTool viewer, lossless metadata removal for images, videos, and audio, plus GPS location removal".to_string()]
    }
}

#[allow(clippy::too_many_arguments)]
fn strip_file_metadata(
    src: &Path,
    dir: &Path,
    stem: &str,
    ext: &str,
    suffix: &str,
    only_location: bool,
    ctx: &OperationContext,
    cancel: &CancellationToken,
) -> io::Result<PathBuf> {
    // 1. Video and non-MP3/FLAC audio: lossless stream copy via FFmpeg stripping all container,
    // stream, chapter, and hidden data/GPS/telemetry tracks without re-encoding.
    if is_video(src) || (is_audio(src) && !STRIP_EXTS.contains(&ext)) {
        return strip_media_metadata_ffmpeg(src, dir, stem, ext, suffix, ctx, cancel);
    }

    // 2. If ExifTool is installed and we only want GPS removal (or format is HEIC/AVIF/WebP/TIFF), use ExifTool
    if let Some(exiftool) = find_exiftool() {
        if only_location || !STRIP_EXTS.contains(&ext) {
            let flag = if only_location { "-GPS:all=" } else { "-all=" };
            let res = SafeOutput::write(dir, &format!("{stem}{suffix}"), ext, |tmp| {
                // ExifTool -o refuses if target already exists; SafeOutput passes non-existent temp path
                let out = Command::new(&exiftool)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args(["-charset", "filename=utf8", flag, "-o"])
                    .arg(tmp)
                    .arg(src)
                    .stdin(Stdio::null())
                    .output()?;
                if !out.status.success() {
                    let err = String::from_utf8_lossy(&out.stderr);
                    return Err(io::Error::new(io::ErrorKind::Other, err.trim().to_string()));
                }
                Ok(())
            });
            if res.is_ok() {
                return res;
            }
        }
    }
    // 3. Pure-Rust lossless byte-level stripper for JPEG / PNG / MP3 / FLAC
    SafeOutput::write(dir, &format!("{stem}{suffix}"), ext, |tmp| {
        let data = fs::read(src)?;
        let stripped = MetadataStripper::strip_all(ext, &data)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(tmp, stripped)
    })
}

/// Losslessly strips container metadata, per-stream tags, chapters, and hidden telemetry/GPS
/// data tracks from video or audio files using FFmpeg (`-c copy`, no re-encoding).
fn strip_media_metadata_ffmpeg(
    src: &Path,
    dir: &Path,
    stem: &str,
    ext: &str,
    suffix: &str,
    ctx: &OperationContext,
    cancel: &CancellationToken,
) -> io::Result<PathBuf> {
    let total_secs = probe_media_info(src).and_then(|m| m.duration_secs);
    let is_mp4_family = matches!(ext, ".mp4" | ".m4v" | ".mov" | ".m4a" | ".3gp");

    let build_args = |include_subs: bool, tmp: &Path| -> Vec<std::ffi::OsString> {
        let mut args: Vec<std::ffi::OsString> = vec![
            "-y".into(),
            "-i".into(),
            src.into(),
            "-map".into(),
            "0:v?".into(),
            "-map".into(),
            "0:a?".into(),
        ];
        if include_subs {
            args.push("-map".into());
            args.push("0:s?".into());
        }
        args.extend([
            "-map_metadata".into(),
            "-1".into(),
            "-map_metadata:s".into(),
            "-1".into(),
            "-map_chapters".into(),
            "-1".into(),
            "-fflags".into(),
            "+bitexact".into(),
            "-c".into(),
            "copy".into(),
        ]);
        if is_mp4_family {
            args.push("-movflags".into());
            args.push("+faststart".into());
        }
        args.push(tmp.into());
        args
    };

    SafeOutput::write(dir, &format!("{stem}{suffix}"), ext, |tmp| {
        let args = build_args(true, tmp);
        match run_ffmpeg_with_progress(&args, total_secs, &|p| ctx.report_fraction(p), cancel) {
            Ok(()) => Ok(()),
            Err(first_err) => {
                if cancel.is_canceled() {
                    return Err(first_err);
                }
                // Fallback without subtitle stream mapping in case container rejects subtitle copy
                let fallback = build_args(false, tmp);
                run_ffmpeg_with_progress(&fallback, total_secs, &|p| ctx.report_fraction(p), cancel)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_png_text_chunks_losslessly() {
        let mut png = Vec::new();
        png.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        // Fake tEXt chunk (len=4, type=tEXt, data=abcd, crc=0000)
        png.extend_from_slice(&4u32.to_be_bytes());
        png.extend_from_slice(b"tEXt");
        png.extend_from_slice(b"abcd");
        png.extend_from_slice(&[0, 0, 0, 0]);
        // Fake IEND chunk (len=0)
        png.extend_from_slice(&0u32.to_be_bytes());
        png.extend_from_slice(b"IEND");
        png.extend_from_slice(&[0, 0, 0, 0]);

        let cleaned = MetadataStripper::strip_png(&png).unwrap();
        assert_eq!(cleaned.len(), 8 + 12);
        assert_eq!(&cleaned[12..16], b"IEND");
    }

    #[test]
    fn strips_mp3_id3v1_and_id3v2() {
        let mut mp3 = Vec::new();
        mp3.extend_from_slice(b"ID3\x03\x00\x00\x00\x00\x00\x04");
        mp3.extend_from_slice(b"meta");
        mp3.extend_from_slice(b"\xFF\xFB\x90\x00AUDIO");
        mp3.extend_from_slice(b"TAG");
        mp3.resize(mp3.len() + 125, 0);

        let cleaned = MetadataStripper::strip_mp3(&mp3);
        assert_eq!(cleaned, b"\xFF\xFB\x90\x00AUDIO");
    }
}
