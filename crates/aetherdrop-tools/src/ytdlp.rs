use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use aetherdrop_conversion::{find_ffmpeg, CREATE_NO_WINDOW};
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, Loc, OperationContext, OperationDescriptor,
    OperationMode, OperationProvider, OutputLocation, PlainError, WebLink,
};
use aetherdrop_windows::WinShellIntegration;
use parking_lot::RwLock;

const CACHE_TTL: Duration = Duration::from_secs(300);

/// A single downloadable video quality tier probed from `yt-dlp`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct YtDlpQuality {
    pub height: u32,
    pub fps: Option<u32>,
    pub approx_bytes: Option<u64>,
    pub label: String,
}

/// Probed metadata & available qualities for a supported video URL.
#[derive(Debug, Clone)]
pub struct YtDlpMediaInfo {
    pub url: String,
    pub platform: &'static str,
    pub title: Option<String>,
    pub duration_secs: Option<u64>,
    pub qualities: Vec<YtDlpQuality>,
    pub has_audio: bool,
}

static PROBE_CACHE: OnceLock<RwLock<HashMap<String, (Instant, YtDlpMediaInfo)>>> = OnceLock::new();

fn cache() -> &'static RwLock<HashMap<String, (Instant, YtDlpMediaInfo)>> {
    PROBE_CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn cache_key(url: &str) -> String {
    url.trim().to_string()
}

/// Returns cached `yt-dlp` format info for `url` if probed within the last 5 minutes.
pub fn cached_ytdlp_info(url: &str) -> Option<YtDlpMediaInfo> {
    let key = cache_key(url);
    let guard = cache().read();
    let (ts, info) = guard.get(&key)?;
    if ts.elapsed() <= CACHE_TTL {
        Some(info.clone())
    } else {
        None
    }
}

/// Locates `yt-dlp.exe` across bundled `tools\`, `%LOCALAPPDATA%\AetherDrop\tools\`,
/// `PATH`, WinGet Links/Packages, Scoop, Chocolatey, and standard folders.
pub fn find_ytdlp() -> Option<PathBuf> {
    const NAME: &str = "yt-dlp.exe";

    // 1. Beside current executable or in bundled `tools\` subfolder
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join("tools").join(NAME), dir.join(NAME)] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    // 2. AetherDrop user tools directory (`%LOCALAPPDATA%\AetherDrop\tools\yt-dlp.exe`)
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let user_tool = local.join("AetherDrop").join("tools").join(NAME);
        if user_tool.is_file() {
            return Some(user_tool);
        }
    }

    // 3. Process PATH
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join(NAME);
            if p.is_file() {
                return Some(p);
            }
        }
    }

    // 4. WinGet Links & Packages (handles stale PATH inherited by background processes)
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let link = local.join("Microsoft").join("WinGet").join("Links").join(NAME);
        if link.is_file() {
            return Some(link);
        }
        let pkgs = local.join("Microsoft").join("WinGet").join("Packages");
        if let Some(found) = search_dir_depth(&pkgs, NAME, 4) {
            return Some(found);
        }
    }

    // 5. Scoop, Chocolatey, and manual install locations
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let scoop = profile.join("scoop").join("shims").join(NAME);
        if scoop.is_file() {
            return Some(scoop);
        }
    }
    for dir in [r"C:\ProgramData\chocolatey\bin", r"C:\Tools", r"C:\yt-dlp"] {
        let p = Path::new(dir).join(NAME);
        if p.is_file() {
            return Some(p);
        }
    }

    None
}

fn search_dir_depth(dir: &Path, target: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let p = entry.path();
        if p.is_file() {
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.eq_ignore_ascii_case(target) {
                    return Some(p);
                }
            }
        } else if p.is_dir() {
            if let Some(found) = search_dir_depth(&p, target, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// Probes available video/audio qualities for a supported URL using `yt-dlp --no-playlist -J`.
/// Results are cached in memory for 5 minutes so repeated drags of the same link are instant.
pub fn probe_ytdlp_formats(url: &str) -> Result<YtDlpMediaInfo, String> {
    let Some(platform) = WebLink::ytdlp_platform(url) else {
        return Err("Unsupported URL for yt-dlp.".to_string());
    };
    if let Some(hit) = cached_ytdlp_info(url) {
        return Ok(hit);
    }
    let Some(ytdlp) = find_ytdlp() else {
        return Err(Loc::t(
            "yt-dlp is not installed. Put yt-dlp.exe in the tools folder or install it via winget install yt-dlp.yt-dlp.",
        ));
    };

    let output = Command::new(&ytdlp)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "--no-playlist",
            "--no-warnings",
            "--skip-download",
            "--no-check-certificates",
            "-J",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| format!("Failed to run yt-dlp: {e}"))?;

    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "yt-dlp could not read formats for this link.".to_string()
        } else {
            err
        });
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let info = parse_ytdlp_json(url, platform, &stdout)?;
    {
        let mut guard = cache().write();
        // Bound cache size cleanly
        if guard.len() > 64 {
            guard.retain(|_, (ts, _)| ts.elapsed() <= CACHE_TTL);
        }
        guard.insert(cache_key(url), (Instant::now(), info.clone()));
    }
    Ok(info)
}

/// Parses `yt-dlp -J` JSON output into deduplicated quality tiers sorted descending.
pub fn parse_ytdlp_json(
    url: &str,
    platform: &'static str,
    json_text: &str,
) -> Result<YtDlpMediaInfo, String> {
    let root: serde_json::Value =
        serde_json::from_str(json_text).map_err(|e| format!("Invalid yt-dlp JSON: {e}"))?;

    // If yt-dlp returned a playlist/gallery wrapper, inspect the first entry.
    let entry = root
        .get("entries")
        .and_then(|e| e.as_array())
        .and_then(|arr| arr.first())
        .unwrap_or(&root);

    let title = entry
        .get("title")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);

    let duration_secs = entry
        .get("duration")
        .and_then(|v| v.as_f64())
        .filter(|&d| d > 0.0)
        .map(|d| d.round() as u64);

    let mut best_audio_bytes: Option<u64> = None;
    let mut has_audio = false;
    // Keyed by height -> (max_fps, best_bytes, is_combined)
    let mut by_height: BTreeMap<u32, (Option<u32>, Option<u64>, bool)> = BTreeMap::new();

    if let Some(formats) = entry.get("formats").and_then(|f| f.as_array()) {
        for f in formats {
            let vcodec = f.get("vcodec").and_then(|v| v.as_str()).unwrap_or("");
            let acodec = f.get("acodec").and_then(|v| v.as_str()).unwrap_or("");
            let ext = f.get("ext").and_then(|v| v.as_str()).unwrap_or("");
            // Skip storyboard / mhtml image grids
            if ext.eq_ignore_ascii_case("mhtml") {
                continue;
            }
            let has_v = !vcodec.is_empty() && vcodec != "none";
            let has_a = !acodec.is_empty() && acodec != "none";
            let size = f
                .get("filesize")
                .and_then(|v| v.as_u64())
                .or_else(|| f.get("filesize_approx").and_then(|v| v.as_u64()))
                .or_else(|| {
                    let tbr = f.get("tbr").and_then(|v| v.as_f64())?;
                    let dur = duration_secs? as f64;
                    if tbr > 0.0 && dur > 0.0 {
                        Some(((tbr * 1000.0 / 8.0) * dur) as u64)
                    } else {
                        None
                    }
                });

            if has_a {
                has_audio = true;
                if !has_v {
                    if let Some(sz) = size {
                        best_audio_bytes = Some(best_audio_bytes.map_or(sz, |cur| cur.max(sz)));
                    }
                }
            }

            let height = f
                .get("height")
                .and_then(|v| v.as_u64())
                .map(|h| h as u32)
                .unwrap_or(0);
            if height < 144 {
                continue;
            }
            // Some sites omit vcodec on combined MP4 formats (vcodec == ""); accept when height >= 144 and not audio-only
            if vcodec == "none" {
                continue;
            }

            let fps = f
                .get("fps")
                .and_then(|v| v.as_f64())
                .filter(|&x| x >= 24.0)
                .map(|x| x.round() as u32);
            let combined = has_a;

            let slot = by_height.entry(height).or_insert((None, None, false));
            if let Some(f_fps) = fps {
                slot.0 = Some(slot.0.map_or(f_fps, |cur| cur.max(f_fps)));
            }
            if let Some(sz) = size {
                // Prefer MP4/combined estimate when available
                let is_mp4 = ext.eq_ignore_ascii_case("mp4");
                if slot.1.is_none() || (is_mp4 && !slot.2) || combined {
                    slot.1 = Some(sz);
                    slot.2 = combined;
                }
            }
        }
    }

    // Fallback: top-level `height` when `formats` array is absent (some X/TikTok direct items)
    if by_height.is_empty() {
        if let Some(h) = entry.get("height").and_then(|v| v.as_u64()).map(|v| v as u32) {
            if h >= 144 {
                let sz = entry
                    .get("filesize")
                    .and_then(|v| v.as_u64())
                    .or_else(|| entry.get("filesize_approx").and_then(|v| v.as_u64()));
                by_height.insert(h, (None, sz, true));
                has_audio = true;
            }
        }
    }

    let mut qualities: Vec<YtDlpQuality> = by_height
        .into_iter()
        .rev()
        .map(|(height, (fps, video_bytes, combined))| {
            let approx_bytes = match (video_bytes, combined, best_audio_bytes) {
                (Some(vb), false, Some(ab)) => Some(vb.saturating_add(ab)),
                (Some(vb), _, _) => Some(vb),
                _ => None,
            };
            YtDlpQuality {
                height,
                fps,
                approx_bytes,
                label: quality_label(height),
            }
        })
        .collect();

    // Keep wheel uncluttered: if a site exposes > 6 heights (e.g. 2160, 1440, 1080, 720, 480, 360, 240, 144),
    // keep the top 6 most useful tiers (excluding tiny 144p when higher options exist).
    if qualities.len() > 6 {
        qualities.retain(|q| q.height >= 240);
    }
    if qualities.len() > 6 {
        qualities.truncate(6);
    }

    Ok(YtDlpMediaInfo {
        url: url.to_string(),
        platform,
        title,
        duration_secs,
        qualities,
        has_audio,
    })
}

fn quality_label(height: u32) -> String {
    match height {
        4320.. => "8K".to_string(),
        2160..=4319 => "4K".to_string(),
        _ => format!("{height}p"),
    }
}

fn format_approx_size(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = MB * 1024.0;
    if bytes as f64 >= GB {
        format!("~{:.1} GB", bytes as f64 / GB)
    } else if bytes as f64 >= MB {
        format!("~{:.0} MB", bytes as f64 / MB)
    } else {
        format!("~{} KB", (bytes / 1024).max(1))
    }
}

fn build_quality_op(q: &YtDlpQuality, order: i32) -> OperationDescriptor {
    let mut detail_parts = Vec::new();
    if q.height >= 2160 {
        detail_parts.push(format!("{}p", q.height));
    } else {
        detail_parts.push("MP4".to_string());
    }
    if let Some(fps) = q.fps {
        if fps >= 50 {
            detail_parts.push(format!("{fps}fps"));
        }
    }
    if let Some(bytes) = q.approx_bytes {
        detail_parts.push(format_approx_size(bytes));
    }
    let drop_text = detail_parts.join(" · ");
    OperationDescriptor {
        id: format!("ytdlp.h.{}", q.height),
        provider_id: YtDlpProvider::ID.into(),
        mode: OperationMode::Convert,
        label: q.label.clone(),
        glyph: None,
        drop_text,
        drop_insert: q.label.clone(),
        progress_title: Loc::fmt("Downloading {0}", &[&q.label]),
        order,
        mirror_glyph: false,
        group: None,
        needs_input: false,
        done_title: Some(Loc::fmt("Downloaded {0}", &[&q.label])),
    }
}

/// Downloads videos and audio from YouTube, Instagram, Facebook, X/Twitter, and TikTok links using `yt-dlp`.
pub struct YtDlpProvider;

impl YtDlpProvider {
    pub const ID: &'static str = "ytdlp";
}

impl OperationProvider for YtDlpProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Convert || files.is_empty() || files.len() > 20 {
            return Vec::new();
        }
        let mut urls = Vec::with_capacity(files.len());
        for p in files.iter() {
            let Some(url) = WebLink::read(p) else {
                return Vec::new();
            };
            if !WebLink::is_ytdlp_supported(&url) {
                return Vec::new();
            }
            urls.push(url);
        }

        let mut ops = Vec::new();
        let mut order = 1;

        if urls.len() == 1 {
            if let Some(info) = cached_ytdlp_info(&urls[0]) {
                if !info.qualities.is_empty() {
                    for q in &info.qualities {
                        ops.push(build_quality_op(q, order));
                        order += 1;
                    }
                } else {
                    ops.push(best_quality_op(order));
                    order += 1;
                }
                if info.has_audio || info.qualities.is_empty() {
                    ops.push(audio_mp3_op(order));
                }
                return ops;
            }
        }

        // Instant fallback slices shown immediately while background `yt-dlp -J` probes exact formats
        ops.push(best_quality_op(order));
        order += 1;
        for h in [1080u32, 720, 480] {
            let label = format!("{h}p");
            ops.push(OperationDescriptor {
                id: format!("ytdlp.h.{h}"),
                provider_id: Self::ID.into(),
                mode: OperationMode::Convert,
                label: label.clone(),
                glyph: None,
                drop_text: Loc::fmt("Download video in {0}", &[&label]),
                drop_insert: label.clone(),
                progress_title: Loc::fmt("Downloading {0}", &[&label]),
                order,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some(Loc::fmt("Downloaded {0}", &[&label])),
            });
            order += 1;
        }
        ops.push(audio_mp3_op(order));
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
        let Some(ytdlp) = find_ytdlp() else {
            let msg = Loc::t(
                "yt-dlp is not installed. Put yt-dlp.exe in the tools folder or install it via winget install yt-dlp.yt-dlp.",
            );
            for f in files.iter() {
                report(FileOutcome::failed(f, msg.clone()));
            }
            return;
        };

        let ffmpeg_dir = find_ffmpeg().and_then(|p| p.parent().map(Path::to_path_buf));

        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            let Some(url) = WebLink::read(f) else {
                report(FileOutcome::failed(f, "Could not read URL from shortcut."));
                continue;
            };
            if !WebLink::is_ytdlp_supported(&url) {
                report(FileOutcome::skipped(f, "Unsupported link for yt-dlp."));
                continue;
            }

            let out_dir = resolve_download_dir(f, ctx);
            if let Err(e) = std::fs::create_dir_all(&out_dir) {
                report(FileOutcome::failed(
                    f,
                    PlainError::for_message(&format!("Could not create output folder: {e}")),
                ));
                continue;
            }

            match run_ytdlp_download(
                &ytdlp,
                ffmpeg_dir.as_deref(),
                &op.id,
                &url,
                &out_dir,
                ctx,
                cancel,
            ) {
                Ok(out_path) => report(FileOutcome::succeeded(f, out_path)),
                Err(DownloadErr::Canceled) => report(FileOutcome::canceled(f)),
                Err(DownloadErr::Failed(msg)) => {
                    report(FileOutcome::failed(f, PlainError::for_message(&msg)))
                }
            }
        }
    }
}

fn best_quality_op(order: i32) -> OperationDescriptor {
    let lbl = Loc::t("Best");
    OperationDescriptor {
        id: "ytdlp.best".into(),
        provider_id: YtDlpProvider::ID.into(),
        mode: OperationMode::Convert,
        label: lbl.clone(),
        glyph: None,
        drop_text: Loc::t("Download best available quality"),
        drop_insert: lbl.clone(),
        progress_title: Loc::fmt("Downloading {0}", &[&lbl]),
        order,
        mirror_glyph: false,
        group: None,
        needs_input: false,
        done_title: Some(Loc::fmt("Downloaded {0}", &[&lbl])),
    }
}

fn audio_mp3_op(order: i32) -> OperationDescriptor {
    let lbl = Loc::t("Audio MP3");
    OperationDescriptor {
        id: "ytdlp.mp3".into(),
        provider_id: YtDlpProvider::ID.into(),
        mode: OperationMode::Convert,
        label: lbl.clone(),
        glyph: None,
        drop_text: Loc::t("Download audio as MP3"),
        drop_insert: "MP3".into(),
        progress_title: Loc::fmt("Downloading {0}", &["MP3"]),
        order,
        mirror_glyph: false,
        group: None,
        needs_input: false,
        done_title: Some(Loc::fmt("Downloaded {0}", &["MP3"])),
    }
}

/// Resolves where downloaded media should be saved:
/// 1. Explicit video download folder configured under Wheel -> Web link support.
/// 2. Explicit custom output folder (when configured in Conversions).
/// 3. User's Downloads folder if the `.url` shortcut is a temporary browser drag/clipboard file.
/// 4. Beside the `.url` file if the user dragged a real `.url` file from Desktop/Explorer.
fn resolve_download_dir(source_url_file: &Path, ctx: &OperationContext) -> PathBuf {
    if let Some(ref custom_dl) = ctx.link_download_folder {
        if !custom_dl.as_os_str().is_empty() {
            return custom_dl.clone();
        }
    }
    if ctx.output.location == OutputLocation::Folder {
        if let Some(ref custom) = ctx.output.folder {
            if !custom.as_os_str().is_empty() {
                return custom.clone();
            }
        }
    }
    let temp_links = WebLink::folder().to_string_lossy().to_lowercase();
    let src_lower = source_url_file.to_string_lossy().to_lowercase();
    if !src_lower.starts_with(&temp_links) {
        if let Some(parent) = source_url_file.parent() {
            if parent.is_dir() {
                return parent.to_path_buf();
            }
        }
    }
    // Prefer user's Windows Downloads folder
    for (name, path) in WinShellIntegration::known_folders() {
        if name.eq_ignore_ascii_case("Downloads") && path.is_dir() {
            return path;
        }
    }
    if let Some(profile) = std::env::var_os("USERPROFILE").map(PathBuf::from) {
        let dl = profile.join("Downloads");
        if dl.is_dir() {
            return dl;
        }
        return profile;
    }
    std::env::temp_dir()
}

enum DownloadErr {
    Canceled,
    Failed(String),
}

static NEXT_MANIFEST_ID: AtomicU64 = AtomicU64::new(1);

fn run_ytdlp_download(
    ytdlp: &Path,
    ffmpeg_dir: Option<&Path>,
    op_id: &str,
    url: &str,
    out_dir: &Path,
    ctx: &OperationContext,
    cancel: &CancellationToken,
) -> Result<Option<PathBuf>, DownloadErr> {
    let started_at = SystemTime::now();
    let manifest_id = NEXT_MANIFEST_ID.fetch_add(1, Ordering::Relaxed);
    let manifest_path = std::env::temp_dir().join(format!(
        "aetherdrop-ytdlp-{}-{manifest_id}.txt",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&manifest_path);

    let mut cmd = Command::new(ytdlp);
    cmd.creation_flags(CREATE_NO_WINDOW)
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .args([
            "--no-playlist",
            "--no-quiet",
            "--newline",
            "--progress",
            "--windows-filenames",
            "--no-check-certificates",
            "--print-to-file",
            "after_move:%(filepath)s",
        ])
        .arg(&manifest_path)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    if let Some(ff_dir) = ffmpeg_dir {
        cmd.arg("--ffmpeg-location").arg(ff_dir);
    }

    if op_id == "ytdlp.mp3" {
        cmd.args(["-x", "--audio-format", "mp3", "--audio-quality", "0"]);
    } else if op_id == "ytdlp.m4a" {
        cmd.args(["-f", "bestaudio[ext=m4a]/bestaudio", "-x", "--audio-format", "m4a"]);
    } else if let Some(h_str) = op_id.strip_prefix("ytdlp.h.") {
        if let Ok(h) = h_str.parse::<u32>() {
            let fmt = format!(
                "bestvideo[height<={h}][ext=mp4]+bestaudio[ext=m4a]/bestvideo[height<={h}]+bestaudio/best[height<={h}]/best"
            );
            cmd.args(["-f", &fmt, "--merge-output-format", "mp4"]);
        } else {
            cmd.args([
                "-f",
                "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best",
                "--merge-output-format",
                "mp4",
            ]);
        }
    } else {
        cmd.args([
            "-f",
            "bestvideo[ext=mp4]+bestaudio[ext=m4a]/bestvideo+bestaudio/best",
            "--merge-output-format",
            "mp4",
        ]);
    }

    let template = out_dir.join("%(title).120B [%(id)s].%(ext)s");
    cmd.arg("-o").arg(&template).arg(url);

    let mut child = cmd
        .spawn()
        .map_err(|e| DownloadErr::Failed(format!("Could not start yt-dlp: {e}")))?;

    let stderr_handle = child.stderr.take().map(|err_pipe| {
        std::thread::spawn(move || {
            let mut text = String::new();
            let reader = BufReader::new(err_pipe);
            for line in reader.lines().map_while(Result::ok) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&line);
            }
            text
        })
    });

    let mut parsed_file: Option<PathBuf> = None;

    if let Some(stdout_pipe) = child.stdout.take() {
        let reader = BufReader::new(stdout_pipe);
        for line in reader.lines().map_while(Result::ok) {
            if cancel.is_canceled() {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&manifest_path);
                return Err(DownloadErr::Canceled);
            }
            if let Some(p) = parse_output_path_line(&line) {
                parsed_file = Some(p);
            }
            if let Some(frac) = parse_progress_fraction(&line) {
                ctx.report_fraction(frac);
            }
        }
    }

    if cancel.is_canceled() {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&manifest_path);
        return Err(DownloadErr::Canceled);
    }

    let status = child
        .wait()
        .map_err(|e| DownloadErr::Failed(format!("yt-dlp process error: {e}")))?;
    let stderr_text = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    // Read exact UTF-8 final filepath written by `--print-to-file after_move:%(filepath)s`
    let manifest_file = std::fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|raw| {
            raw.lines()
                .rev()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(PathBuf::from)
        });
    let _ = std::fs::remove_file(&manifest_path);

    if !status.success() {
        let last_err = stderr_text
            .lines()
            .rev()
            .find(|l| l.contains("ERROR:") || !l.trim().is_empty())
            .unwrap_or("yt-dlp download failed.")
            .trim()
            .to_string();
        return Err(DownloadErr::Failed(last_err));
    }

    ctx.report_fraction(1.0);

    // Resolve final output path with 3 layers of reliability so the toast "Show" & "Undo" buttons ALWAYS work:
    // 1. UTF-8 manifest file from `--print-to-file after_move:%(filepath)s`
    // 2. Output path parsed from stdout (`[Merger]`, `[ExtractAudio]`, `[download] Destination:`)
    // 3. Newest non-temp file created in `out_dir` since `started_at`
    let resolved = manifest_file
        .filter(|p| p.is_file())
        .or_else(|| parsed_file.filter(|p| p.is_file()))
        .or_else(|| find_newest_downloaded_file(out_dir, started_at));

    Ok(resolved)
}

/// Extracts output file paths from `yt-dlp` stdout lines (merger, audio extract, destination, or already-downloaded).
pub fn parse_output_path_line(line: &str) -> Option<PathBuf> {
    let trimmed = line.trim();
    if let Some(rest) = trimmed.strip_prefix("[Merger] Merging formats into \"") {
        let p = rest.trim_end_matches('"').trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("[ExtractAudio] Destination:") {
        let p = rest.trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("[download] Destination:") {
        let p = rest.trim();
        if !p.is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    if let Some(rest) = trimmed.strip_prefix("[download]") {
        let rest = rest.trim();
        if let Some(p) = rest.strip_suffix("has already been downloaded") {
            let p = p.trim();
            if !p.is_empty() {
                return Some(PathBuf::from(p));
            }
        }
    }
    None
}

fn find_newest_downloaded_file(out_dir: &Path, started_at: SystemTime) -> Option<PathBuf> {
    let threshold = started_at
        .checked_sub(Duration::from_secs(3))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in std::fs::read_dir(out_dir).ok()?.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if lower.ends_with(".part") || lower.ends_with(".ytdl") || lower.ends_with(".tmp") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            if let Ok(mtime) = meta.modified() {
                if mtime >= threshold && best.as_ref().map_or(true, |(b_t, _)| mtime > *b_t) {
                    best = Some((mtime, path));
                }
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Parses a `yt-dlp --newline --progress` line like `[download]  42.3% of   15.20MiB ...`
/// into a fractional progress `0.0..=1.0`.
pub fn parse_progress_fraction(line: &str) -> Option<f32> {
    let rest = line.trim().strip_prefix("[download]")?.trim_start();
    let pct_token = rest.split_whitespace().next()?;
    let num_str = pct_token.strip_suffix('%')?;
    let pct = num_str.parse::<f32>().ok()?;
    Some((pct / 100.0).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ytdlp_json_qualities_and_deduplicates() {
        let sample = r#"{
            "title": "Demo Video",
            "duration": 120,
            "formats": [
                { "format_id": "251", "vcodec": "none", "acodec": "opus", "ext": "webm", "filesize": 2000000 },
                { "format_id": "sb0", "vcodec": "none", "acodec": "none", "ext": "mhtml", "height": 90 },
                { "format_id": "137", "vcodec": "avc1", "acodec": "none", "ext": "mp4", "height": 1080, "fps": 60, "filesize": 40000000 },
                { "format_id": "248", "vcodec": "vp9", "acodec": "none", "ext": "webm", "height": 1080, "fps": 30, "filesize": 35000000 },
                { "format_id": "313", "vcodec": "vp9", "acodec": "none", "ext": "webm", "height": 2160, "fps": 60, "filesize": 120000000 },
                { "format_id": "22",  "vcodec": "avc1", "acodec": "mp4a", "ext": "mp4", "height": 720, "fps": 30, "filesize": 20000000 },
                { "format_id": "18",  "vcodec": "avc1", "acodec": "mp4a", "ext": "mp4", "height": 360, "fps": 30, "filesize": 8000000 }
            ]
        }"#;

        let info = parse_ytdlp_json("https://www.youtube.com/watch?v=abc", "YouTube", sample)
            .expect("valid json");
        assert_eq!(info.title.as_deref(), Some("Demo Video"));
        assert!(info.has_audio);
        let heights: Vec<u32> = info.qualities.iter().map(|q| q.height).collect();
        assert_eq!(heights, vec![2160, 1080, 720, 360]);
        assert_eq!(info.qualities[0].label, "4K");
        assert_eq!(info.qualities[1].label, "1080p");
        assert_eq!(info.qualities[1].fps, Some(60));
        // Video-only 1080p adds best audio bytes (40M + 2M = 42M)
        assert_eq!(info.qualities[1].approx_bytes, Some(42_000_000));
        // Combined 720p keeps its own size (20M)
        assert_eq!(info.qualities[2].approx_bytes, Some(20_000_000));
    }

    #[test]
    fn parses_ytdlp_download_progress_lines() {
        assert!((parse_progress_fraction("[download]  42.3% of   15.20MiB at  4.12MiB/s ETA 00:02").unwrap() - 0.423).abs() < 0.001);
        assert_eq!(parse_progress_fraction("[download] 100% of 10.00MiB"), Some(1.0));
        assert_eq!(parse_progress_fraction("[Merger] Merging formats into \"out.mp4\""), None);
        assert_eq!(
            parse_output_path_line("[Merger] Merging formats into \"C:\\Users\\demo\\Downloads\\Video [abc].mp4\""),
            Some(PathBuf::from(r"C:\Users\demo\Downloads\Video [abc].mp4"))
        );
        assert_eq!(
            parse_output_path_line("[ExtractAudio] Destination: C:\\Users\\demo\\Downloads\\Song [abc].mp3"),
            Some(PathBuf::from(r"C:\Users\demo\Downloads\Song [abc].mp3"))
        );
        assert_eq!(
            parse_output_path_line("[download] C:\\Users\\demo\\Downloads\\Clip [abc].mp4 has already been downloaded"),
            Some(PathBuf::from(r"C:\Users\demo\Downloads\Clip [abc].mp4"))
        );
    }

    #[test]
    fn offers_operations_only_for_supported_video_domains() {
        let dir = std::env::temp_dir().join("aetherdrop_ytdlp_test");
        let _ = std::fs::create_dir_all(&dir);
        let yt = dir.join("yt.url");
        let fb = dir.join("fb.url");
        let yt_home = dir.join("yt_home.url");
        let other = dir.join("other.url");
        std::fs::write(&yt, "[InternetShortcut]\r\nURL=https://www.youtube.com/watch?v=OQ3tKHVUmm0\r\n").unwrap();
        std::fs::write(&fb, "[InternetShortcut]\r\nURL=https://www.facebook.com/watch/?v=10153231379946729\r\n").unwrap();
        std::fs::write(&yt_home, "[InternetShortcut]\r\nURL=https://www.youtube.com/\r\n").unwrap();
        std::fs::write(&other, "[InternetShortcut]\r\nURL=https://example.com/page\r\n").unwrap();

        let provider = YtDlpProvider;
        let yt_ops = provider.get_operations(&FileSet::from_paths([yt.clone()]), OperationMode::Convert);
        assert!(!yt_ops.is_empty());
        assert!(yt_ops.iter().any(|o| o.id == "ytdlp.mp3"));

        let fb_ops = provider.get_operations(&FileSet::from_paths([fb.clone()]), OperationMode::Convert);
        assert!(!fb_ops.is_empty());
        assert!(fb_ops.iter().any(|o| o.id == "ytdlp.mp3"));

        let home_ops = provider.get_operations(&FileSet::from_paths([yt_home.clone()]), OperationMode::Convert);
        assert!(home_ops.is_empty());

        let other_ops = provider.get_operations(&FileSet::from_paths([other.clone()]), OperationMode::Convert);
        assert!(other_ops.is_empty());

        let _ = std::fs::remove_file(&yt);
        let _ = std::fs::remove_file(&fb);
        let _ = std::fs::remove_file(&yt_home);
        let _ = std::fs::remove_file(&other);
    }

    #[test]
    fn hides_irrelevant_file_operations_for_dragged_web_links() {
        let shortcut = WebLink::shortcut("https://www.youtube.com/watch?v=OQ3tKHVUmm0", None)
            .expect("create temp web link");
        let files = FileSet::from_paths([shortcut.clone()]);
        assert!(WebLink::is_temp_shortcut(&shortcut));

        // Zip, Metadata, and Who's using it must NOT appear for dragged links
        assert!(crate::ArchiveProvider
            .get_operations(&files, OperationMode::Actions)
            .is_empty());
        assert!(crate::MetadataProvider
            .get_operations(&files, OperationMode::Tools)
            .is_empty());
        assert!(crate::FileUsersProvider
            .get_operations(&files, OperationMode::Actions)
            .is_empty());

        // FileActionsProvider should ONLY show link-specific actions
        let actions = crate::FileActionsProvider::new(std::sync::Arc::new(RwLock::new(Vec::new())))
            .get_operations(&files, OperationMode::Actions);
        let ids: Vec<&str> = actions.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, vec!["action.link.copy", "action.link.open"]);

        let _ = std::fs::remove_file(&shortcut);
    }
}
