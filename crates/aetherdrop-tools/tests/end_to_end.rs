use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use image::{Rgb, RgbImage};
use aetherdrop_conversion::{
    find_ffmpeg, probe_media_info, run_ffmpeg, run_powershell_script, BpmProvider,
    ImageConversionProvider, MediaEditingProvider, MediaFoundationProvider, PdfProvider,
    PdfToolsProvider,
};
use aetherdrop_core::operations::NullShellIntegration;
use aetherdrop_core::{
    ExactSize, FileSet, MetadataEdit, OperationContext, OperationInput, OperationMode,
    OperationProvider, OperationRegistry, OutcomeStatus, OutputOptions, ShellIntegration,
    TrimRange,
};
use aetherdrop_jobs::JobQueue;
use aetherdrop_tools::{
    apply_photo_edit, build_file_info_report, ArchiveProvider, FileActionsProvider,
    FileUsersProvider, ImageTextProvider, ImageToolsProvider, MetadataProvider, QrReadProvider,
};
use parking_lot::RwLock;

fn temp_test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aetherdrop-e2e-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_test_registry() -> Arc<OperationRegistry> {
    let recent = Arc::new(RwLock::new(Vec::new()));
    let providers: Vec<Arc<dyn OperationProvider>> = vec![
        Arc::new(ImageConversionProvider),
        Arc::new(PdfProvider),
        Arc::new(PdfToolsProvider),
        Arc::new(MediaFoundationProvider),
        Arc::new(MediaEditingProvider),
        Arc::new(BpmProvider),
        Arc::new(ImageToolsProvider),
        Arc::new(ArchiveProvider),
        Arc::new(FileActionsProvider::new(recent)),
        Arc::new(FileUsersProvider),
        Arc::new(MetadataProvider),
        Arc::new(ImageTextProvider),
        Arc::new(QrReadProvider),
    ];
    Arc::new(OperationRegistry::new(providers))
}

fn run_op(
    registry: &Arc<OperationRegistry>,
    queue: &JobQueue,
    files: &[PathBuf],
    mode: OperationMode,
    op_id: &str,
    out_dir: &Path,
    input: Option<OperationInput>,
) -> Vec<PathBuf> {
    let fs_in = FileSet::from_paths(files.iter().cloned());
    let ops = registry.query(&fs_in, mode);
    let op = ops
        .into_iter()
        .find(|o| o.id == op_id)
        .unwrap_or_else(|| panic!("Operation '{op_id}' not offered for {:?}", files));
    let mut ctx = OperationContext::new(Arc::new(NullShellIntegration));
    ctx.output = OutputOptions::in_folder(out_dir);
    ctx.input = input;
    let snap = queue.enqueue(op, fs_in, ctx).wait();
    assert_eq!(
        snap.failed, 0,
        "Operation '{op_id}' failed: {:?}",
        snap.outcomes
    );
    assert!(
        snap.succeeded >= 1,
        "Operation '{op_id}' did not succeed: {:?}",
        snap.outcomes
    );
    snap.outcomes
        .into_iter()
        .filter(|o| o.status == OutcomeStatus::Succeeded)
        .filter_map(|o| o.output)
        .collect()
}

#[test]
fn end_to_end_images_pdf_archives_and_metadata() {
    let dir = temp_test_dir("img-pdf-zip");
    let reg = build_test_registry();
    let queue = JobQueue::new(Arc::clone(&reg), 2);

    // 1. Generate a 200x120 PNG test image
    let png_path = dir.join("sample.png");
    let mut img = RgbImage::new(200, 120);
    for (x, y, px) in img.enumerate_pixels_mut() {
        *px = Rgb([(x % 255) as u8, (y % 255) as u8, 120]);
    }
    img.save(&png_path).unwrap();

    // 2. Image conversions (JPG, WebP, PDF)
    let jpgs = run_op(&reg, &queue, &[png_path.clone()], OperationMode::Convert, "convert.image.jpg", &dir, None);
    assert!(jpgs[0].is_file() && fs::metadata(&jpgs[0]).unwrap().len() > 100);

    let webps = run_op(&reg, &queue, &[png_path.clone()], OperationMode::Convert, "convert.image.webp", &dir, None);
    assert!(webps[0].is_file());

    let pdfs = run_op(&reg, &queue, &[png_path.clone()], OperationMode::Convert, "convert.image.pdf", &dir, None);
    assert!(pdfs[0].is_file());

    // 3. Image tools (Compress, Resize exact, Rotate, Grayscale, Edit)
    let _ = run_op(&reg, &queue, &[png_path.clone()], OperationMode::Tools, "tool.image.compress.200kb", &dir, None);
    let exact = run_op(
        &reg,
        &queue,
        &[png_path.clone()],
        OperationMode::Tools,
        "tool.image.resize.exact",
        &dir,
        Some(OperationInput::ExactSize(ExactSize {
            width: Some(100),
            height: Some(100),
            crop: true,
            min_kb: Some(10),
            max_kb: Some(80),
        })),
    );
    let exact_len = fs::metadata(&exact[0]).unwrap().len();
    assert!(exact_len >= 10 * 1024 && exact_len <= 80 * 1024);

    let (w, h, rgba) = apply_photo_edit(&png_path, 15, 10, 90, false, false, true, 5).unwrap();
    let edited = run_op(
        &reg,
        &queue,
        &[png_path.clone()],
        OperationMode::Tools,
        "tool.image.edit",
        &dir,
        Some(OperationInput::EditedImageRgba { width: w, height: h, rgba }),
    );
    assert!(edited[0].is_file());

    // 4. Info & Metadata report + Strip metadata
    let report = build_file_info_report(&png_path);
    assert!(report.contains("200 × 120 px"));
    assert!(report.contains("SHA-256:"));

    let clean_jpg = run_op(&reg, &queue, &[jpgs[0].clone()], OperationMode::Tools, "tool.meta.strip", &dir, None);
    assert!(clean_jpg[0].is_file());

    // 5. PDF Tools (Merge, Rotate, Split, Compress)
    let pdf2 = run_op(&reg, &queue, &[jpgs[0].clone()], OperationMode::Convert, "convert.image.pdf", &dir, None);
    let merged = run_op(
        &reg,
        &queue,
        &[pdfs[0].clone(), pdf2[0].clone()],
        OperationMode::Tools,
        "tool.pdf.merge",
        &dir,
        None,
    );
    assert!(merged[0].is_file());
    let rotated = run_op(&reg, &queue, &[merged[0].clone()], OperationMode::Tools, "tool.pdf.rotate.right", &dir, None);
    assert!(rotated[0].is_file());
    let split_dir = run_op(&reg, &queue, &[merged[0].clone()], OperationMode::Tools, "tool.pdf.split", &dir, None);
    assert!(split_dir[0].is_dir());
    let compressed_pdf = run_op(&reg, &queue, &[merged[0].clone()], OperationMode::Tools, "tool.pdf.compress", &dir, None);
    assert!(compressed_pdf[0].is_file());

    // 6. Archives (Zip + Extract)
    let zips = run_op(&reg, &queue, &[png_path.clone(), jpgs[0].clone()], OperationMode::Actions, "action.zip", &dir, None);
    assert!(zips[0].is_file());
    let extracted = run_op(&reg, &queue, &[zips[0].clone()], OperationMode::Tools, "tool.archive.extract", &dir, None);
    assert!(extracted[0].is_dir());
    assert!(extracted[0].join("sample.png").is_file());

    // 7. File Users (Restart Manager)
    let _ = run_op(&reg, &queue, &[png_path.clone()], OperationMode::Actions, "action.who-is-using", &dir, None);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn end_to_end_video_and_audio_with_ffmpeg() {
    if find_ffmpeg().is_none() {
        eprintln!("Skipping video/audio E2E test: ffmpeg not installed.");
        return;
    }
    let dir = temp_test_dir("video-audio");
    let reg = build_test_registry();
    let queue = JobQueue::new(Arc::clone(&reg), 2);

    // Generate a 2-second 320x240 MP4 video with a 440Hz audio sine tone + embedded metadata tags
    let mp4_path = dir.join("clip with meta.mp4");
    let gen_args: Vec<std::ffi::OsString> = vec![
        "-y".into(),
        "-f".into(), "lavfi".into(), "-i".into(), "testsrc=duration=2:size=320x240:rate=24".into(),
        "-f".into(), "lavfi".into(), "-i".into(), "sine=frequency=440:duration=2".into(),
        "-metadata".into(), "title=SecretCameraTitle".into(),
        "-metadata".into(), "comment=PrivateLocationTag".into(),
        "-c:v".into(), "libx264".into(), "-pix_fmt".into(), "yuv420p".into(),
        "-c:a".into(), "aac".into(),
        (&mp4_path).into(),
    ];
    run_ffmpeg(&gen_args).expect("failed to generate test mp4");

    // Verify lossless video metadata removal via both Info window action and direct tool.meta.strip
    assert!(aetherdrop_tools::can_strip_metadata(&mp4_path));
    let cleaned_via_info = run_op(
        &reg,
        &queue,
        &[mp4_path.clone()],
        OperationMode::Tools,
        "tool.meta.info",
        &dir,
        Some(OperationInput::Metadata(MetadataEdit {
            strip_all: true,
            remove_location: false,
            ..Default::default()
        })),
    );
    assert!(cleaned_via_info[0].is_file());
    let cleaned_bytes = fs::read(&cleaned_via_info[0]).unwrap();
    assert!(
        !cleaned_bytes
            .windows(b"SecretCameraTitle".len())
            .any(|w| w == b"SecretCameraTitle"),
        "Video metadata title was not stripped!"
    );
    assert!(
        !cleaned_bytes
            .windows(b"PrivateLocationTag".len())
            .any(|w| w == b"PrivateLocationTag"),
        "Video metadata comment was not stripped!"
    );
    let cleaned_probe = probe_media_info(&cleaned_via_info[0]).expect("cleaned video invalid");
    assert_eq!(cleaned_probe.width, Some(320));
    assert_eq!(cleaned_probe.height, Some(240));

    let cleaned_direct = run_op(
        &reg,
        &queue,
        &[mp4_path.clone()],
        OperationMode::Tools,
        "tool.meta.strip",
        &dir,
        None,
    );
    assert!(cleaned_direct[0].is_file());

    // Verify ffprobe + File Info report on video
    let probe = probe_media_info(&mp4_path).expect("ffprobe failed");
    assert_eq!(probe.width, Some(320));
    assert_eq!(probe.height, Some(240));
    let info = build_file_info_report(&mp4_path);
    assert!(info.contains("320 × 240 px"));
    assert!(info.contains("Duration:"));

    // Video Convert: MP3, WAV, M4A, GIF
    let mp3s = run_op(&reg, &queue, &[mp4_path.clone()], OperationMode::Convert, "convert.media.mp3", &dir, None);
    assert!(mp3s[0].is_file() && fs::metadata(&mp3s[0]).unwrap().len() > 1000);

    let wavs = run_op(&reg, &queue, &[mp4_path.clone()], OperationMode::Convert, "convert.media.wav", &dir, None);
    assert!(wavs[0].is_file() && fs::metadata(&wavs[0]).unwrap().len() > 10000);

    let gifs = run_op(&reg, &queue, &[mp4_path.clone()], OperationMode::Convert, "convert.video.gif", &dir, None);
    assert!(gifs[0].is_file() && fs::metadata(&gifs[0]).unwrap().len() > 1000);

    // Video Tools: Trim, Compress 480p, Remove audio, Snapshot
    let trimmed = run_op(
        &reg,
        &queue,
        &[mp4_path.clone()],
        OperationMode::Tools,
        "tool.media.trim",
        &dir,
        Some(OperationInput::Trim(TrimRange::new(
            Duration::from_millis(200),
            Duration::from_millis(1200),
        ))),
    );
    assert!(trimmed[0].is_file());

    let muted = run_op(&reg, &queue, &[mp4_path.clone()], OperationMode::Tools, "tool.video.mute", &dir, None);
    assert!(muted[0].is_file());

    let snap = run_op(&reg, &queue, &[mp4_path.clone()], OperationMode::Tools, "tool.video.snapshot", &dir, None);
    assert!(snap[0].is_file());

    let comp = run_op(&reg, &queue, &[mp4_path.clone()], OperationMode::Tools, "tool.video.compress.480", &dir, None);
    assert!(comp[0].is_file());

    // Audio Tools: Normalize WAV (pure Rust), Mono WAV (pure Rust), Compress MP3
    let norm = run_op(&reg, &queue, &[wavs[0].clone()], OperationMode::Tools, "tool.audio.normalize", &dir, None);
    assert!(norm[0].is_file());

    let mono = run_op(&reg, &queue, &[wavs[0].clone()], OperationMode::Tools, "tool.audio.mono", &dir, None);
    assert!(mono[0].is_file());

    let mp3_comp = run_op(&reg, &queue, &[mp3s[0].clone()], OperationMode::Tools, "tool.audio.compress.96", &dir, None);
    assert!(mp3_comp[0].is_file());

    let _ = fs::remove_dir_all(&dir);
}

#[derive(Default)]
struct CaptureShell {
    clipboard: RwLock<Option<String>>,
}

impl ShellIntegration for CaptureShell {
    fn set_clipboard_text(&self, text: &str) -> Result<(), String> {
        *self.clipboard.write() = Some(text.to_string());
        Ok(())
    }
    fn reveal(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn share(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn float_files(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn recycle(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn copy_image(&self, _path: &Path) -> Result<(), String> {
        Ok(())
    }
    fn copy_files(&self, _paths: &[PathBuf]) -> Result<(), String> {
        Ok(())
    }
    fn open_url(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn end_to_end_pdf_rendering_and_ocr_with_spaces() {
    let dir = temp_test_dir("pdf-ocr spaces");
    let reg = build_test_registry();
    let queue = JobQueue::new(Arc::clone(&reg), 2);

    // 1. Render a clean high-contrast image with clear text and spaces in its filename
    let text_png = dir.join("03 snapshot text.png");
    let draw_script = r#"
Add-Type -AssemblyName System.Drawing
$bmp = New-Object System.Drawing.Bitmap 640, 180
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.Clear([System.Drawing.Color]::White)
$font = New-Object System.Drawing.Font("Segoe UI", 36, [System.Drawing.FontStyle]::Bold)
$g.DrawString("AETHERDROP 2026", $font, [System.Drawing.Brushes]::Black, 30, 50)
$g.Dispose(); $font.Dispose()
$bmp.Save($env:AETHERDROP_OUT, [System.Drawing.Imaging.ImageFormat]::Png)
$bmp.Dispose()
"#;
    let out = run_powershell_script(draw_script, &[("AETHERDROP_OUT", text_png.as_os_str())])
        .expect("failed to render OCR test image");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(text_png.is_file());

    // 2. Test OCR ("Copy text") directly on PNG with spaces
    let shell = Arc::new(CaptureShell::default());
    let fs_in = FileSet::from_paths([text_png.clone()]);
    let ocr_op = reg
        .query(&fs_in, OperationMode::Tools)
        .into_iter()
        .find(|o| o.id == "tool.image.ocr")
        .expect("OCR op missing");
    let ctx = OperationContext::new(shell.clone());
    let snap = queue.enqueue(ocr_op.clone(), fs_in, ctx).wait();
    assert_eq!(snap.failed, 0, "OCR on PNG failed: {:?}", snap.outcomes);
    let copied = shell.clipboard.read().clone().unwrap_or_default();
    assert!(
        copied.to_uppercase().contains("AETHERDROP") || copied.contains("2026"),
        "Unexpected OCR output: {copied:?}"
    );

    // 3. Test OCR on a WebP image (non-native WIC -> auto PNG transcode path!)
    let webps = run_op(&reg, &queue, &[text_png.clone()], OperationMode::Convert, "convert.image.webp", &dir, None);
    let shell_webp = Arc::new(CaptureShell::default());
    let fs_webp = FileSet::from_paths([webps[0].clone()]);
    let snap_w = queue
        .enqueue(ocr_op, fs_webp, OperationContext::new(shell_webp.clone()))
        .wait();
    assert_eq!(snap_w.failed, 0, "OCR on WebP failed: {:?}", snap_w.outcomes);
    let copied_w = shell_webp.clipboard.read().clone().unwrap_or_default();
    assert!(
        copied_w.to_uppercase().contains("AETHERDROP") || copied_w.contains("2026"),
        "Unexpected WebP OCR output: {copied_w:?}"
    );

    // 4. Test single-page PDF -> PNG & JPG with spaces in filename (`03 snapshot text.pdf`)
    let pdfs = run_op(&reg, &queue, &[text_png.clone()], OperationMode::Convert, "convert.image.pdf", &dir, None);
    assert!(pdfs[0].is_file());

    let rendered_png = run_op(&reg, &queue, &[pdfs[0].clone()], OperationMode::Convert, "convert.pdf.png", &dir, None);
    assert!(rendered_png[0].is_file(), "1-page PDF->PNG should produce a PNG file");
    assert_eq!(rendered_png[0].extension().and_then(|e| e.to_str()), Some("png"));
    assert!(fs::metadata(&rendered_png[0]).unwrap().len() > 500);

    let rendered_jpg = run_op(&reg, &queue, &[pdfs[0].clone()], OperationMode::Convert, "convert.pdf.jpg", &dir, None);
    assert!(rendered_jpg[0].is_file(), "1-page PDF->JPG should produce a JPG file");
    assert_eq!(rendered_jpg[0].extension().and_then(|e| e.to_str()), Some("jpg"));
    assert!(fs::metadata(&rendered_jpg[0]).unwrap().len() > 500);

    // 5. Test multi-page PDF -> PNG folder with spaces in filename
    let multi_pdf = run_op(
        &reg,
        &queue,
        &[text_png.clone(), rendered_png[0].clone()],
        OperationMode::Tools,
        "tool.image.pdf-combine",
        &dir,
        None,
    );
    let rendered_dir = run_op(&reg, &queue, &[multi_pdf[0].clone()], OperationMode::Convert, "convert.pdf.png", &dir, None);
    assert!(rendered_dir[0].is_dir(), "Multi-page PDF->PNG should produce a folder");
    assert!(rendered_dir[0].join("Page 01.png").is_file());
    assert!(rendered_dir[0].join("Page 02.png").is_file());

    let _ = fs::remove_dir_all(&dir);
}
