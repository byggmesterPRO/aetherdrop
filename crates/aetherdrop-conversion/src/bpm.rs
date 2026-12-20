use std::f32::consts::PI;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};

use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor, OperationMode,
    OperationProvider,
};
use rustfft::num_complex::Complex;
use rustfft::FftPlanner;

use crate::media::{find_ffmpeg, is_media, CREATE_NO_WINDOW};

/// Pure-Rust FFT spectral-flux + autocorrelation tempo estimator (70–180 BPM).
/// Decodes WAV directly via `hound`, and any other audio/video format (MP3, MP4, M4A, FLAC, OGG, MKV...) via `ffmpeg`.
pub struct BpmProvider;

impl BpmProvider {
    pub const ID: &'static str = "media.bpm";

    /// Estimates tempo (BPM) of a mono float PCM buffer at `sample_rate` Hz.
    pub fn estimate_bpm(samples: &[f32], sample_rate: u32) -> Option<f32> {
        let win = 1024usize;
        let hop = 512usize;
        if samples.len() < win * 16 || sample_rate == 0 {
            return None;
        }

        let mut planner = FftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(win);
        let hann: Vec<f32> = (0..win)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f32 / (win - 1) as f32).cos()))
            .collect();

        let mut prev_mag = vec![0.0f32; win / 2];
        let mut flux = Vec::new();
        let mut buf = vec![Complex::new(0.0, 0.0); win];

        let mut pos = 0;
        while pos + win <= samples.len() {
            for i in 0..win {
                buf[i] = Complex::new(samples[pos + i] * hann[i], 0.0);
            }
            fft.process(&mut buf);
            let mut sum = 0.0f32;
            for k in 1..win / 2 {
                let mag = buf[k].norm();
                let diff = mag - prev_mag[k];
                if diff > 0.0 {
                    sum += diff;
                }
                prev_mag[k] = mag;
            }
            flux.push(sum);
            pos += hop;
        }

        if flux.len() < 32 {
            return None;
        }

        let mean = flux.iter().sum::<f32>() / flux.len() as f32;
        for v in &mut flux {
            *v = (*v - mean).max(0.0);
        }

        let fps = sample_rate as f32 / hop as f32;
        let min_lag = ((60.0 / 180.0) * fps).floor().max(1.0) as usize;
        let max_lag = ((60.0 / 70.0) * fps).ceil().min((flux.len() / 2) as f32) as usize;

        let mut best_lag = min_lag;
        let mut best_score = -1.0f32;
        for lag in min_lag..=max_lag {
            let mut score = 0.0f32;
            for i in 0..(flux.len() - lag) {
                score += flux[i] * flux[i + lag];
            }
            if score > best_score {
                best_score = score;
                best_lag = lag;
            }
        }

        if best_score <= 0.0 {
            return None;
        }
        Some((60.0 * fps) / best_lag as f32)
    }

    fn read_audio_mono(path: &Path) -> Result<(Vec<f32>, u32), String> {
        if FileSet::ext_of(path).as_deref() == Some(".wav") {
            if let Ok(res) = Self::read_wav_mono(path) {
                return Ok(res);
            }
        }
        Self::read_via_ffmpeg(path)
    }

    fn read_wav_mono(path: &Path) -> Result<(Vec<f32>, u32), String> {
        let mut reader = hound::WavReader::open(path).map_err(|e| e.to_string())?;
        let spec = reader.spec();
        let ch = spec.channels.max(1) as usize;
        let raw: Vec<f32> = match spec.sample_format {
            hound::SampleFormat::Float => reader.samples::<f32>().filter_map(Result::ok).collect(),
            hound::SampleFormat::Int => {
                let scale = ((1i64 << (spec.bits_per_sample - 1)) - 1) as f32;
                reader
                    .samples::<i32>()
                    .filter_map(Result::ok)
                    .map(|s| s as f32 / scale)
                    .collect()
            }
        };
        let mono: Vec<f32> = raw
            .chunks(ch)
            .map(|c| c.iter().sum::<f32>() / c.len() as f32)
            .collect();
        Ok((mono, spec.sample_rate))
    }

    fn read_via_ffmpeg(path: &Path) -> Result<(Vec<f32>, u32), String> {
        let ffmpeg = find_ffmpeg().ok_or_else(|| {
            "FFmpeg was not found to decode audio for BPM detection.".to_string()
        })?;
        // Decode up to first 90 seconds as mono 22050 Hz f32le PCM
        let output = Command::new(ffmpeg)
            .creation_flags(CREATE_NO_WINDOW)
            .args(["-v", "error", "-t", "90", "-i"])
            .arg(path)
            .args(["-vn", "-ac", "1", "-ar", "22050", "-f", "f32le", "pipe:1"])
            .stdin(Stdio::null())
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() || output.stdout.len() < 4096 {
            return Err("Could not decode audio stream (this file may have no audio track).".to_string());
        }
        let samples: Vec<f32> = output
            .stdout
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        Ok((samples, 22050))
    }
}

impl OperationProvider for BpmProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Tools || files.len() > 10 || !files.all(is_media) {
            return Vec::new();
        }
        vec![OperationDescriptor {
            id: "tool.audio.bpm".into(),
            provider_id: Self::ID.into(),
            mode: OperationMode::Tools,
            label: "Find BPM".into(),
            glyph: None,
            drop_text: "Detect tempo (BPM)".into(),
            drop_insert: "BPM".into(),
            progress_title: "Analyzing tempo".into(),
            order: 138,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some("Copied BPM".into()),
        }]
    }

    fn execute(
        &self,
        _op: &OperationDescriptor,
        files: &FileSet,
        ctx: &OperationContext,
        report: &dyn Fn(FileOutcome),
        cancel: &CancellationToken,
    ) {
        let mut results = Vec::new();
        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            match Self::read_audio_mono(f) {
                Ok((mono, sr)) => match Self::estimate_bpm(&mono, sr) {
                    Some(bpm) => {
                        let rounded = bpm.round() as u32;
                        let label = format!("{rounded} BPM");
                        results.push(label.clone());
                        report(FileOutcome::succeeded_with_message(f, None, label));
                    }
                    None => report(FileOutcome::failed(f, "Could not detect a steady beat.")),
                },
                Err(e) => report(FileOutcome::failed(f, e)),
            }
        }
        if !results.is_empty() {
            let _ = ctx.shell.set_clipboard_text(&results.join("\n"));
        }
    }
}
