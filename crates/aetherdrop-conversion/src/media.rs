use std::io::{self, BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor,
    OperationGroup, OperationInput, OperationMode, OperationProvider, PlainError, SafeOutput,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Converts any path into a clean absolute Windows path without the `\\?\` verbatim prefix
/// and with native backslashes so WinRT (`StorageFile::GetFileFromPathAsync`) and Office COM
/// always accept it, even with spaces, parentheses, quotes, or Unicode characters.
pub fn clean_abs_win_path(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if let Ok(canon) = std::fs::canonicalize(path) {
        canon
    } else if let Ok(cwd) = std::env::current_dir() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    };
    let s = abs.to_string_lossy().replace('/', "\\");
    let stripped = if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(plain) = s.strip_prefix(r"\\?\") {
        plain.to_string()
    } else {
        s
    };
    PathBuf::from(stripped)
}

/// Runs a Windows PowerShell script silently (`CREATE_NO_WINDOW`) using `-EncodedCommand`
/// (UTF-16LE Base64) and environment variables for arguments/paths so spaces, quotes, `$`,
/// parentheses, and Unicode in filenames can NEVER cause PowerShell parser errors.
pub fn run_powershell_script(
    script: &str,
    envs: &[(&str, &std::ffi::OsStr)],
) -> io::Result<std::process::Output> {
    use base64::Engine as _;
    let utf16le: Vec<u8> = script
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let encoded = base64::engine::general_purpose::STANDARD.encode(utf16le);

    let mut cmd = Command::new("powershell.exe");
    cmd.creation_flags(CREATE_NO_WINDOW)
        .args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded])
        .stdin(Stdio::null());
    for &(k, v) in envs {
        cmd.env(k, v);
    }
    cmd.output()
}

const VIDEO_EXTS: &[&str] = &[
    ".mp4", ".m4v", ".mov", ".wmv", ".avi", ".mkv", ".webm", ".3gp", ".mts", ".m2ts", ".ts",
    ".flv", ".mpg", ".mpeg", ".ogv",
];
const AUDIO_EXTS: &[&str] = &[
    ".mp3", ".wav", ".m4a", ".aac", ".wma", ".flac", ".ogg", ".opus", ".oga", ".aiff", ".aif",
];

pub fn is_video(path: &Path) -> bool {
    path.is_file()
        && FileSet::ext_of(path)
            .map(|e| VIDEO_EXTS.contains(&e.as_str()))
            .unwrap_or(false)
}

pub fn is_audio(path: &Path) -> bool {
    path.is_file()
        && FileSet::ext_of(path)
            .map(|e| AUDIO_EXTS.contains(&e.as_str()))
            .unwrap_or(false)
}

pub fn is_media(path: &Path) -> bool {
    is_video(path) || is_audio(path)
}

#[derive(Debug, Clone, Default)]
pub struct MediaProbeInfo {
    pub duration_secs: Option<f64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub video_codec: Option<String>,
    pub audio_codec: Option<String>,
    pub bitrate_kbps: Option<u64>,
}

/// Locates `ffmpeg.exe` robustly across PATH, beside the app, WinGet Links/Packages, and standard folders.
pub fn find_ffmpeg() -> Option<PathBuf> {
    find_binary("ffmpeg.exe")
}

/// Locates `ffprobe.exe` robustly across PATH, beside the app, WinGet Links/Packages, and standard folders.
pub fn find_ffprobe() -> Option<PathBuf> {
    find_binary("ffprobe.exe")
}

fn find_binary(name: &str) -> Option<PathBuf> {
    // 1. Beside current executable (or in bundled `tools\` subfolder for portable releases)
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [dir.join(name), dir.join("tools").join(name)] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    // 2. Current process PATH
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    // 3. WinGet Links & WinGet Packages (works even if process inherited a stale PATH!)
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        let link = local.join("Microsoft").join("WinGet").join("Links").join(name);
        if link.is_file() {
            return Some(link);
        }
        let pkgs = local.join("Microsoft").join("WinGet").join("Packages");
        if let Some(found) = search_dir_depth(&pkgs, name, 4) {
            return Some(found);
        }
    }
    // 4. Common manual install locations
    for dir in [
        r"C:\ffmpeg\bin",
        r"C:\Program Files\ffmpeg\bin",
        r"C:\ProgramData\chocolatey\bin",
        r"C:\Tools",
    ] {
        let p = Path::new(dir).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn search_dir_depth(dir: &Path, target_lower: &str, depth: usize) -> Option<PathBuf> {
    if depth == 0 || !dir.is_dir() {
        return None;
    }
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(n) = path.file_name().and_then(|s| s.to_str()) {
                if n.eq_ignore_ascii_case(target_lower) {
                    return Some(path);
                }
            }
        } else if path.is_dir() {
            if let Some(found) = search_dir_depth(&path, target_lower, depth - 1) {
                return Some(found);
            }
        }
    }
    None
}

/// Probes duration, resolution, codecs, and bitrate of a media file using `ffprobe`.
pub fn probe_media_info(path: &Path) -> Option<MediaProbeInfo> {
    let ffprobe = find_ffprobe()?;
    let output = Command::new(ffprobe)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration,bit_rate:stream=codec_type,codec_name,width,height",
            "-of",
            "default=noprint_wrappers=1",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut info = MediaProbeInfo::default();
    let mut current_stream_type = String::new();
    for line in stdout.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        if v.is_empty() || v == "N/A" {
            continue;
        }
        match k.trim() {
            "duration" => info.duration_secs = v.parse::<f64>().ok(),
            "bit_rate" => info.bitrate_kbps = v.parse::<u64>().ok().map(|b| b / 1000),
            "codec_type" => current_stream_type = v.to_string(),
            "codec_name" => {
                if current_stream_type == "video" && info.video_codec.is_none() {
                    info.video_codec = Some(v.to_string());
                } else if current_stream_type == "audio" && info.audio_codec.is_none() {
                    info.audio_codec = Some(v.to_string());
                }
            }
            "width" => {
                if current_stream_type == "video" && info.width.is_none() {
                    info.width = v.parse::<u32>().ok();
                }
            }
            "height" => {
                if current_stream_type == "video" && info.height.is_none() {
                    info.height = v.parse::<u32>().ok();
                }
            }
            _ => {}
        }
    }
    Some(info)
}

/// Runs `ffmpeg` hidden (`CREATE_NO_WINDOW`) and returns a readable error message from `stderr` on failure.
pub fn run_ffmpeg(args: &[std::ffi::OsString]) -> io::Result<()> {
    run_ffmpeg_with_progress(args, None, &|_| {}, &CancellationToken::new())
}

/// Runs `ffmpeg` hidden while streaming `-progress pipe:1` (`out_time_us`) to `on_progress` (0.0..=1.0)
/// and killing the process immediately if `cancel` is triggered.
pub fn run_ffmpeg_with_progress(
    args: &[std::ffi::OsString],
    total_duration_secs: Option<f64>,
    on_progress: &dyn Fn(f32),
    cancel: &CancellationToken,
) -> io::Result<()> {
    let ffmpeg = find_ffmpeg().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "FFmpeg was not found. Install FFmpeg (winget install Gyan.FFmpeg) to process video and audio.",
        )
    })?;

    let mut full_args: Vec<std::ffi::OsString> = vec![
        "-hide_banner".into(),
        "-nostats".into(),
        "-progress".into(),
        "pipe:1".into(),
    ];
    full_args.extend_from_slice(args);

    let mut child = Command::new(ffmpeg)
        .creation_flags(CREATE_NO_WINDOW)
        .args(&full_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;

    let total_us = total_duration_secs.filter(|&d| d > 0.05).map(|d| d * 1_000_000.0);

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if cancel.is_canceled() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(io::Error::new(io::ErrorKind::Interrupted, "Canceled"));
            }
            if let Some(val) = line
                .strip_prefix("out_time_us=")
                .or_else(|| line.strip_prefix("out_time_ms="))
            {
                if let (Ok(us), Some(tot)) = (val.trim().parse::<f64>(), total_us) {
                    if us >= 0.0 {
                        on_progress((us / tot).clamp(0.0, 0.99) as f32);
                    }
                }
            }
        }
    }

    let output = child.wait_with_output()?;
    if cancel.is_canceled() {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "Canceled"));
    }
    if output.status.success() {
        on_progress(1.0);
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let last_err = stderr
        .lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .unwrap_or("ffmpeg exited with an error");
    Err(io::Error::new(io::ErrorKind::Other, last_err.trim().to_string()))
}

/// Audio/Video conversion and processing provider (pure-Rust WAV DSP for
/// normalize/mono/stereo, plus silent `ffmpeg` pipeline for all codecs).
pub struct MediaFoundationProvider;

impl MediaFoundationProvider {
    pub const ID: &'static str = "media.mf";
}

impl OperationProvider for MediaFoundationProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        let all_video = files.all(is_video);
        let all_audio = files.all(is_audio);
        if !all_video && !all_audio {
            return Vec::new();
        }
        let exts = files.extensions();
        let single_ext = if exts.len() == 1 {
            exts.iter().next().cloned()
        } else {
            None
        };
        let mut ops = Vec::new();

        if mode == OperationMode::Convert {
            if all_video {
                for (id, label, ext, order) in [
                    ("convert.media.mp4", "MP4", ".mp4", 21),
                    ("convert.media.wmv", "WMV", ".wmv", 22),
                    ("convert.media.mp3", "MP3", ".mp3", 24),
                    ("convert.media.m4a", "M4A", ".m4a", 25),
                    ("convert.media.wav", "WAV", ".wav", 26),
                    ("convert.media.flac", "FLAC", ".flac", 27),
                    ("convert.media.ogg", "OGG", ".ogg", 28),
                ] {
                    if single_ext.as_deref() == Some(ext) {
                        continue;
                    }
                    ops.push(make_op(Self::ID, id, mode, label, order, None, false));
                }
            } else if all_audio {
                for (id, label, ext, order) in [
                    ("convert.media.mp3", "MP3", ".mp3", 21),
                    ("convert.media.m4a", "M4A", ".m4a", 22),
                    ("convert.media.wav", "WAV", ".wav", 23),
                    ("convert.media.wma", "WMA", ".wma", 24),
                    ("convert.media.flac", "FLAC", ".flac", 25),
                    ("convert.media.ogg", "OGG", ".ogg", 26),
                ] {
                    if single_ext.as_deref() == Some(ext) {
                        continue;
                    }
                    ops.push(make_op(Self::ID, id, mode, label, order, None, false));
                }
            }
        } else if mode == OperationMode::Tools {
            if files.len() == 1 {
                ops.push(make_op(Self::ID, "tool.media.trim", mode, "Trim…", 110, None, true));
            }
            if all_video {
                let g = OperationGroup::new("video.compress", "Compress");
                for (id, label, order) in [
                    ("tool.video.compress.720", "720p", 120),
                    ("tool.video.compress.1080", "1080p", 121),
                    ("tool.video.compress.480", "480p", 122),
                    ("tool.video.compress.half", "Half size", 123),
                ] {
                    ops.push(make_op(Self::ID, id, mode, label, order, Some(g.clone()), false));
                }
                ops.push(make_op(Self::ID, "tool.video.mute", mode, "Remove audio", 130, None, false));
            } else if all_audio {
                let g = OperationGroup::new("audio.compress", "Compress");
                for (id, label, order) in [
                    ("tool.audio.compress.128", "128 kbps", 120),
                    ("tool.audio.compress.96", "96 kbps", 121),
                    ("tool.audio.compress.64", "64 kbps", 122),
                ] {
                    ops.push(make_op(Self::ID, id, mode, label, order, Some(g.clone()), false));
                }
                ops.push(make_op(Self::ID, "tool.audio.normalize", mode, "Normalize", 125, None, false));
                let ch = OperationGroup::new("audio.channels", "Channels");
                ops.push(make_op(Self::ID, "tool.audio.mono", mode, "Mono", 130, Some(ch.clone()), false));
                ops.push(make_op(Self::ID, "tool.audio.stereo", mode, "Stereo", 131, Some(ch), false));
            }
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
            let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("media");
            let ext = FileSet::ext_of(f).unwrap_or_else(|| ".mp4".to_string());

            // Pure-Rust WAV fast path for normalize / mono / stereo
            if ext == ".wav"
                && matches!(
                    op.id.as_str(),
                    "tool.audio.normalize" | "tool.audio.mono" | "tool.audio.stereo"
                )
            {
                let suffix = match op.id.as_str() {
                    "tool.audio.normalize" => " normalized",
                    "tool.audio.mono" => " mono",
                    _ => " stereo",
                };
                let res = SafeOutput::write(&dir, &format!("{stem}{suffix}"), ".wav", |tmp| {
                    process_wav_pure(f, tmp, op.id.as_str())
                });
                match res {
                    Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                    Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                }
                continue;
            }

            let res = run_ffmpeg_op(op.id.as_str(), f, &dir, stem, &ext, ctx, cancel);
            match res {
                Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                Err(e) => report(FileOutcome::failed(f, e)),
            }
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec![
            "Video & Audio: MP4, WMV, MP3, M4A, WAV, WMA, FLAC, OGG, trim, compress, mute, normalize, mono/stereo".to_string(),
        ]
    }
}

/// Pure-Rust WAV peak normalizer (-1 dBFS = 0.891) and mono/stereo channel converter.
fn process_wav_pure(input: &Path, output: &Path, op_id: &str) -> io::Result<()> {
    let mut reader = hound::WavReader::open(input)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader.samples::<f32>().filter_map(Result::ok).collect(),
        hound::SampleFormat::Int => {
            let max_val = ((1i64 << (spec.bits_per_sample - 1)) - 1) as f32;
            reader
                .samples::<i32>()
                .filter_map(Result::ok)
                .map(|s| s as f32 / max_val)
                .collect()
        }
    };

    let (out_spec, out_samples) = match op_id {
        "tool.audio.normalize" => {
            let peak = samples.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            let gain = if peak > 1e-6 { 0.89125 / peak } else { 1.0 };
            let normed = samples.into_iter().map(|s| (s * gain).clamp(-1.0, 1.0)).collect();
            (spec, normed)
        }
        "tool.audio.mono" => {
            let ch = spec.channels.max(1) as usize;
            let mono: Vec<f32> = samples
                .chunks(ch)
                .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
                .collect();
            let mut s = spec;
            s.channels = 1;
            (s, mono)
        }
        "tool.audio.stereo" => {
            let stereo = if spec.channels == 1 {
                let mut v = Vec::with_capacity(samples.len() * 2);
                for s in samples {
                    v.push(s);
                    v.push(s);
                }
                v
            } else {
                samples
            };
            let mut s = spec;
            s.channels = 2;
            (s, stereo)
        }
        _ => (spec, samples),
    };

    let mut writer = hound::WavWriter::create(output, out_spec)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    match out_spec.sample_format {
        hound::SampleFormat::Float => {
            for s in out_samples {
                writer.write_sample(s).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            }
        }
        hound::SampleFormat::Int => {
            let max_val = ((1i64 << (out_spec.bits_per_sample - 1)) - 1) as f32;
            for s in out_samples {
                let v = (s * max_val).round() as i32;
                if out_spec.bits_per_sample <= 16 {
                    writer.write_sample(v as i16).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
                } else {
                    writer.write_sample(v).map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
                }
            }
        }
    }
    writer.finalize().map_err(|e| io::Error::new(io::ErrorKind::Other, e))
}

fn run_ffmpeg_op(
    op_id: &str,
    input: &Path,
    dir: &Path,
    stem: &str,
    orig_ext: &str,
    ctx: &OperationContext,
    cancel: &CancellationToken,
) -> Result<PathBuf, String> {
    let (out_stem, out_ext, extra_args): (String, String, Vec<String>) = match op_id {
        "convert.media.mp4" => (
            stem.to_string(),
            ".mp4".into(),
            vec![
                "-vf".into(), "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
                "-c:v".into(), "libx264".into(),
                "-pix_fmt".into(), "yuv420p".into(),
                "-c:a".into(), "aac".into(),
                "-b:a".into(), "192k".into(),
                "-movflags".into(), "+faststart".into(),
            ],
        ),
        "convert.media.wmv" => (
            stem.to_string(),
            ".wmv".into(),
            vec![
                "-c:v".into(), "wmv2".into(),
                "-b:v".into(), "2500k".into(),
                "-c:a".into(), "wmav2".into(),
            ],
        ),
        "convert.media.mp3" => (
            stem.to_string(),
            ".mp3".into(),
            vec!["-vn".into(), "-c:a".into(), "libmp3lame".into(), "-q:a".into(), "2".into()],
        ),
        "convert.media.m4a" => (
            stem.to_string(),
            ".m4a".into(),
            vec!["-vn".into(), "-c:a".into(), "aac".into(), "-b:a".into(), "192k".into()],
        ),
        "convert.media.wav" => (
            stem.to_string(),
            ".wav".into(),
            vec!["-vn".into(), "-c:a".into(), "pcm_s16le".into()],
        ),
        "convert.media.wma" => (
            stem.to_string(),
            ".wma".into(),
            vec!["-vn".into(), "-c:a".into(), "wmav2".into(), "-b:a".into(), "192k".into()],
        ),
        "convert.media.flac" => (
            stem.to_string(),
            ".flac".into(),
            vec!["-vn".into(), "-c:a".into(), "flac".into()],
        ),
        "convert.media.ogg" => (
            stem.to_string(),
            ".ogg".into(),
            vec!["-vn".into(), "-c:a".into(), "libvorbis".into(), "-q:a".into(), "5".into()],
        ),
        "tool.media.trim" => {
            let mut a = Vec::new();
            if let Some(OperationInput::Trim(range)) = &ctx.input {
                a.push("-ss".into());
                a.push(format!("{:.3}", range.start.as_secs_f64()));
                a.push("-to".into());
                a.push(format!("{:.3}", range.end.as_secs_f64()));
            }
            if is_video(input) {
                a.extend([
                    "-vf".into(), "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
                    "-c:v".into(), "libx264".into(),
                    "-pix_fmt".into(), "yuv420p".into(),
                    "-c:a".into(), "aac".into(),
                    "-movflags".into(), "+faststart".into(),
                ]);
                (format!("{stem} trimmed"), ".mp4".to_string(), a)
            } else {
                a.extend(["-c".into(), "copy".into()]);
                (format!("{stem} trimmed"), orig_ext.to_string(), a)
            }
        }
        "tool.video.compress.720" => (
            format!("{stem} 720p"),
            ".mp4".into(),
            vec![
                "-vf".into(), "scale='min(1280,iw)':-2".into(),
                "-c:v".into(), "libx264".into(),
                "-pix_fmt".into(), "yuv420p".into(),
                "-crf".into(), "24".into(),
                "-c:a".into(), "aac".into(),
                "-b:a".into(), "128k".into(),
                "-movflags".into(), "+faststart".into(),
            ],
        ),
        "tool.video.compress.1080" => (
            format!("{stem} 1080p"),
            ".mp4".into(),
            vec![
                "-vf".into(), "scale='min(1920,iw)':-2".into(),
                "-c:v".into(), "libx264".into(),
                "-pix_fmt".into(), "yuv420p".into(),
                "-crf".into(), "24".into(),
                "-c:a".into(), "aac".into(),
                "-b:a".into(), "128k".into(),
                "-movflags".into(), "+faststart".into(),
            ],
        ),
        "tool.video.compress.480" => (
            format!("{stem} 480p"),
            ".mp4".into(),
            vec![
                "-vf".into(), "scale='min(854,iw)':-2".into(),
                "-c:v".into(), "libx264".into(),
                "-pix_fmt".into(), "yuv420p".into(),
                "-crf".into(), "26".into(),
                "-c:a".into(), "aac".into(),
                "-b:a".into(), "96k".into(),
                "-movflags".into(), "+faststart".into(),
            ],
        ),
        "tool.video.compress.half" => (
            format!("{stem} half"),
            ".mp4".into(),
            vec![
                "-vf".into(), "scale=trunc(iw/4)*2:trunc(ih/4)*2".into(),
                "-c:v".into(), "libx264".into(),
                "-pix_fmt".into(), "yuv420p".into(),
                "-crf".into(), "24".into(),
                "-c:a".into(), "aac".into(),
                "-b:a".into(), "128k".into(),
                "-movflags".into(), "+faststart".into(),
            ],
        ),
        "tool.video.mute" => (
            format!("{stem} muted"),
            orig_ext.to_string(),
            vec!["-an".into(), "-c:v".into(), "copy".into()],
        ),
        "tool.audio.compress.128" => (
            format!("{stem} 128k"),
            ".mp3".into(),
            vec!["-vn".into(), "-c:a".into(), "libmp3lame".into(), "-b:a".into(), "128k".into()],
        ),
        "tool.audio.compress.96" => (
            format!("{stem} 96k"),
            ".mp3".into(),
            vec!["-vn".into(), "-c:a".into(), "libmp3lame".into(), "-b:a".into(), "96k".into()],
        ),
        "tool.audio.compress.64" => (
            format!("{stem} 64k"),
            ".mp3".into(),
            vec!["-vn".into(), "-c:a".into(), "libmp3lame".into(), "-b:a".into(), "64k".into()],
        ),
        "tool.audio.normalize" => (
            format!("{stem} normalized"),
            orig_ext.to_string(),
            vec!["-vn".into(), "-af".into(), "loudnorm".into()],
        ),
        "tool.audio.mono" => (
            format!("{stem} mono"),
            orig_ext.to_string(),
            vec!["-vn".into(), "-ac".into(), "1".into()],
        ),
        "tool.audio.stereo" => (
            format!("{stem} stereo"),
            orig_ext.to_string(),
            vec!["-vn".into(), "-ac".into(), "2".into()],
        ),
        _ => return Err("Unsupported media operation.".to_string()),
    };

    let total_secs = if op_id == "tool.media.trim" {
        if let Some(OperationInput::Trim(range)) = &ctx.input {
            Some(range.length().as_secs_f64())
        } else {
            probe_media_info(input).and_then(|m| m.duration_secs)
        }
    } else {
        probe_media_info(input).and_then(|m| m.duration_secs)
    };

    SafeOutput::write(dir, &out_stem, &out_ext, |tmp| {
        let mut args: Vec<std::ffi::OsString> = vec!["-y".into(), "-i".into(), input.into()];
        for a in &extra_args {
            args.push(a.into());
        }
        args.push(tmp.into());
        run_ffmpeg_with_progress(&args, total_secs, &|p| ctx.report_fraction(p), cancel)
    })
    .map_err(|e| e.to_string())
}

/// GIF <-> MP4, video snapshot, and multi-video join.
pub struct MediaEditingProvider;

impl MediaEditingProvider {
    pub const ID: &'static str = "media.editing";
}

impl OperationProvider for MediaEditingProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        let mut ops = Vec::new();
        if mode == OperationMode::Convert {
            if files.all(|p| p.is_file() && FileSet::ext_of(p).as_deref() == Some(".gif")) {
                ops.push(make_op(Self::ID, "convert.gif.mp4", mode, "MP4", 0, None, false));
            }
            if files.all(is_video) {
                ops.push(make_op(Self::ID, "convert.video.gif", mode, "GIF", 23, None, false));
            }
        } else if mode == OperationMode::Tools && files.all(is_video) {
            ops.push(make_op(Self::ID, "tool.video.snapshot", mode, "Snapshot", 135, None, false));
            if files.len() >= 2 {
                ops.push(make_op(Self::ID, "tool.video.join", mode, "Join videos", 136, None, false));
            }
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
        if op.id == "tool.video.join" {
            let Some(first) = files.first() else { return };
            let dir = ctx.output.directory_for(first);
            let stem = first.file_stem().and_then(|s| s.to_str()).unwrap_or("joined");
            let list_file = std::env::temp_dir().join(format!("od-join-{}.txt", std::process::id()));
            let body: String = files
                .iter()
                .map(|p| {
                    format!(
                        "file '{}'\n",
                        clean_abs_win_path(p)
                            .display()
                            .to_string()
                            .replace('\\', "/")
                            .replace('\'', "'\\''")
                    )
                })
                .collect();
            let _ = std::fs::write(&list_file, body);
            let res = SafeOutput::write(&dir, &format!("{stem} joined"), ".mp4", |tmp| {
                // Fast stream copy first; fall back to clean H.264/AAC re-encode if streams differ
                let copy_args: Vec<std::ffi::OsString> = vec![
                    "-y".into(), "-f".into(), "concat".into(), "-safe".into(), "0".into(),
                    "-i".into(), (&list_file).into(), "-c".into(), "copy".into(), tmp.into(),
                ];
                if run_ffmpeg(&copy_args).is_ok() {
                    return Ok(());
                }
                let reencode_args: Vec<std::ffi::OsString> = vec![
                    "-y".into(), "-f".into(), "concat".into(), "-safe".into(), "0".into(),
                    "-i".into(), (&list_file).into(),
                    "-c:v".into(), "libx264".into(), "-pix_fmt".into(), "yuv420p".into(),
                    "-c:a".into(), "aac".into(), "-movflags".into(), "+faststart".into(),
                    tmp.into(),
                ];
                run_ffmpeg(&reencode_args)
            });
            let _ = std::fs::remove_file(&list_file);
            match res {
                Ok(out) => {
                    for f in files.iter() {
                        report(FileOutcome::succeeded(f, Some(out.clone())));
                    }
                }
                Err(e) => {
                    for f in files.iter() {
                        report(FileOutcome::failed(f, e.to_string()));
                    }
                }
            }
            return;
        }

        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            let dir = ctx.output.directory_for(f);
            let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("video");
            let res = match op.id.as_str() {
                "convert.gif.mp4" => SafeOutput::write(&dir, stem, ".mp4", |tmp| {
                    let dur = probe_media_info(f).and_then(|m| m.duration_secs);
                    let args: Vec<std::ffi::OsString> = vec![
                        "-y".into(), "-i".into(), f.into(),
                        "-movflags".into(), "+faststart".into(),
                        "-pix_fmt".into(), "yuv420p".into(),
                        "-vf".into(), "scale=trunc(iw/2)*2:trunc(ih/2)*2".into(),
                        tmp.into(),
                    ];
                    run_ffmpeg_with_progress(&args, dur, &|p| ctx.report_fraction(p), cancel)
                }),
                "convert.video.gif" => SafeOutput::write(&dir, stem, ".gif", |tmp| {
                    let dur = probe_media_info(f)
                        .and_then(|m| m.duration_secs)
                        .map(|d| d.min(10.0));
                    let args: Vec<std::ffi::OsString> = vec![
                        "-y".into(), "-t".into(), "10".into(), "-i".into(), f.into(),
                        "-vf".into(),
                        "fps=10,scale=480:-1:flags=lanczos,split[s0][s1];[s0]palettegen[p];[s1][p]paletteuse".into(),
                        "-loop".into(), "0".into(),
                        tmp.into(),
                    ];
                    run_ffmpeg_with_progress(&args, dur, &|p| ctx.report_fraction(p), cancel)
                }),
                "tool.video.snapshot" => SafeOutput::write(&dir, &format!("{stem} snapshot"), ".png", |tmp| {
                    let mid = probe_media_info(f)
                        .and_then(|m| m.duration_secs)
                        .map(|d| (d * 0.5).max(0.0))
                        .unwrap_or(0.0);
                    let args: Vec<std::ffi::OsString> = vec![
                        "-y".into(), "-ss".into(), format!("{mid:.3}").into(),
                        "-i".into(), f.into(), "-frames:v".into(), "1".into(), tmp.into(),
                    ];
                    run_ffmpeg(&args)
                }),
                _ => Err(io::Error::new(io::ErrorKind::Unsupported, "Unsupported op")),
            };
            match res {
                Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                Err(e) => report(FileOutcome::failed(f, e.to_string())),
            }
        }
    }
}

fn make_op(
    provider_id: &str,
    id: &str,
    mode: OperationMode,
    label: &str,
    order: i32,
    group: Option<OperationGroup>,
    needs_input: bool,
) -> OperationDescriptor {
    OperationDescriptor {
        id: id.to_string(),
        provider_id: provider_id.to_string(),
        mode,
        label: label.to_string(),
        glyph: None,
        drop_text: label.to_string(),
        drop_insert: label.to_string(),
        progress_title: format!("Working on {label}"),
        order,
        mirror_glyph: false,
        group,
        needs_input,
        done_title: Some(format!("Finished {label}")),
    }
}
