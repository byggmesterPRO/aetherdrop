use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aetherdrop_conversion::{
    clean_abs_win_path, is_supported_image, load_image_any, run_powershell_script,
    save_image_format, CREATE_NO_WINDOW,
};
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor,
    OperationGroup, OperationMode, OperationProvider, PlainError, SafeOutput, WebLink,
};
use aetherdrop_windows::WinShellIntegration;

/// Offline pure-Rust QR code reader powered by `rqrr`.
pub struct QrReadProvider;

impl QrReadProvider {
    pub const ID: &'static str = "image.qr-read";

    pub fn decode_qr(path: &Path) -> Result<Vec<String>, String> {
        let img = load_image_any(path)?;
        let gray = img.to_luma8();
        let mut prepared = rqrr::PreparedImage::prepare(gray);
        let grids = prepared.detect_grids();
        let mut decoded = Vec::new();
        for grid in grids {
            if let Ok((_meta, content)) = grid.decode() {
                if !content.is_empty() {
                    decoded.push(content);
                }
            }
        }
        Ok(decoded)
    }
}

impl OperationProvider for QrReadProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Tools || files.len() > 20 || !files.all(is_supported_image) {
            return Vec::new();
        }
        vec![OperationDescriptor {
            id: "tool.image.read-qr".into(),
            provider_id: Self::ID.into(),
            mode: OperationMode::Tools,
            label: "Read QR code".into(),
            glyph: None,
            drop_text: "Read QR code and copy text".into(),
            drop_insert: "QR".into(),
            progress_title: "Reading QR code".into(),
            order: 99,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some("Copied QR text".into()),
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
        let mut all_text = Vec::new();
        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            match Self::decode_qr(f) {
                Ok(found) if !found.is_empty() => {
                    let joined = found.join("\n");
                    all_text.push(joined.clone());
                    report(FileOutcome::succeeded_with_message(f, None, joined));
                }
                Ok(_) => report(FileOutcome::failed(f, "No QR code found in this image.")),
                Err(e) => report(FileOutcome::failed(f, e)),
            }
        }
        if !all_text.is_empty() {
            let _ = ctx.shell.set_clipboard_text(&all_text.join("\n"));
        }
    }
}

/// Image text extraction (OCR) + Set as Desktop Wallpaper.
pub struct ImageTextProvider;

impl ImageTextProvider {
    pub const ID: &'static str = "image.text";
}

impl OperationProvider for ImageTextProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if !files.all(is_supported_image) {
            return Vec::new();
        }
        let mut ops = Vec::new();
        if mode == OperationMode::Tools {
            ops.push(OperationDescriptor {
                id: "tool.image.ocr".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Copy text".into(),
                glyph: None,
                drop_text: "Copy text from image (OCR)".into(),
                drop_insert: "OCR".into(),
                progress_title: "Reading text".into(),
                order: 146,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Copied text".into()),
            });
        } else if mode == OperationMode::Actions && files.len() == 1 {
            let share = OperationGroup::new("actions.share", "Share");
            ops.push(OperationDescriptor {
                id: "action.wallpaper".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Actions,
                label: "Set as wallpaper".into(),
                glyph: None,
                drop_text: "Set as desktop wallpaper".into(),
                drop_insert: "Wallpaper".into(),
                progress_title: "Setting wallpaper".into(),
                order: 234,
                mirror_glyph: false,
                group: Some(share),
                needs_input: false,
                done_title: Some("Wallpaper updated".into()),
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
        if op.id == "action.wallpaper" {
            if let Some(first) = files.first() {
                match WinShellIntegration::set_wallpaper(first) {
                    Ok(()) => report(FileOutcome::succeeded(first, None)),
                    Err(e) => report(FileOutcome::failed(first, e)),
                }
            }
            return;
        }

        let mut texts = Vec::new();
        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            match run_ocr(f) {
                Ok(text) if !text.trim().is_empty() => {
                    texts.push(text.clone());
                    report(FileOutcome::succeeded_with_message(f, None, text));
                }
                Ok(_) => report(FileOutcome::failed(f, "No text found in this image.")),
                Err(e) => report(FileOutcome::failed(f, e)),
            }
        }
        if !texts.is_empty() {
            let _ = ctx.shell.set_clipboard_text(&texts.join("\n\n"));
        }
    }
}

fn run_ocr(path: &Path) -> Result<String, String> {
    // Convert formats that Windows WIC BitmapDecoder doesn't decode natively (e.g. WebP/SVG/AVIF/TGA/QOI)
    // into a temporary PNG so Windows.Media.Ocr works on every supported image format.
    let ext = FileSet::ext_of(path).unwrap_or_default();
    let native_wic = matches!(
        ext.as_str(),
        ".png" | ".jpg" | ".jpeg" | ".jpe" | ".jfif" | ".bmp" | ".tif" | ".tiff" | ".gif"
    );
    let mut temp_png: Option<PathBuf> = None;
    let ocr_path: PathBuf = if native_wic {
        path.to_path_buf()
    } else {
        let tmp = std::env::temp_dir().join(format!(
            "od-ocr-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        if let Ok(img) = load_image_any(path) {
            if save_image_format(&img, &tmp, "png", 95).is_ok() {
                temp_png = Some(tmp.clone());
                tmp
            } else {
                path.to_path_buf()
            }
        } else {
            path.to_path_buf()
        }
    };

    // 1. Native Windows 10/11 offline OCR via Windows.Media.Ocr.OcrEngine (zero extra installs!)
    let winrt_res = run_winrt_ocr(&ocr_path);
    if let Some(ref tmp) = temp_png {
        let _ = std::fs::remove_file(tmp);
    }
    if let Ok(text) = winrt_res {
        return Ok(text);
    }

    // 2. Fallback to Tesseract if installed
    if let Ok(output) = Command::new("tesseract")
        .creation_flags(CREATE_NO_WINDOW)
        .arg(path)
        .arg("stdout")
        .stdin(Stdio::null())
        .output()
    {
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
        }
    }
    Err(winrt_res
        .err()
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| "Could not read text from this image.".to_string()))
}

fn run_winrt_ocr(path: &Path) -> Result<String, String> {
    let clean_path = clean_abs_win_path(path);
    let script = r#"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Storage.FileAccessMode, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Storage.Streams.IRandomAccessStream, Windows.Storage.Streams, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.BitmapDecoder, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Graphics.Imaging.SoftwareBitmap, Windows.Graphics.Imaging, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrEngine, Windows.Foundation, ContentType=WindowsRuntime]
$null = [Windows.Media.Ocr.OcrResult, Windows.Foundation, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' })[0]
function AwaitOp($op, $t) { $m = $asTaskGeneric.MakeGenericMethod($t); $task = $m.Invoke($null, @($op)); $task.Wait(); return $task.Result }
$imgPath = $env:AETHERDROP_IN
$file = AwaitOp ([Windows.Storage.StorageFile]::GetFileFromPathAsync($imgPath)) ([Windows.Storage.StorageFile])
$stream = AwaitOp ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
$decoder = AwaitOp ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
$bmp = AwaitOp ($decoder.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
$engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if ($null -eq $engine) {
    $langs = [Windows.Media.Ocr.OcrEngine]::AvailableRecognizerLanguages
    if ($langs.Count -gt 0) { $engine = [Windows.Media.Ocr.OcrEngine]::TryCreateFromLanguage($langs[0]) }
}
if ($null -eq $engine) { throw 'No Windows OCR language pack installed.' }
$res = AwaitOp ($engine.RecognizeAsync($bmp)) ([Windows.Media.Ocr.OcrResult])
$lines = @($res.Lines | ForEach-Object { $_.Text })
if ($lines.Count -gt 0) {
    Write-Output ($lines -join [Environment]::NewLine)
} else {
    Write-Output $res.Text
}
$bmp.Dispose()
$stream.Dispose()"#;
    let output = run_powershell_script(script, &[("AETHERDROP_IN", clean_path.as_os_str())])
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Converts `.url` Internet Shortcut files into full-page PDFs via headless Edge/Chrome/Brave.
pub struct WebPagePdfProvider;

impl WebPagePdfProvider {
    pub const ID: &'static str = "web-pdf";
}

impl OperationProvider for WebPagePdfProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if files.is_empty() || files.len() > 20 {
            return Vec::new();
        }
        let mut all_ytdlp = true;
        for p in files.iter() {
            let Some(url) = WebLink::read(p) else {
                return Vec::new();
            };
            if !WebLink::is_ytdlp_supported(&url) {
                all_ytdlp = false;
            }
        }
        // For supported video links (YouTube/Instagram/X/TikTok), keep Convert mode dedicated
        // to yt-dlp qualities and offer Webpage-to-PDF under Tools instead.
        let target_mode = if all_ytdlp {
            OperationMode::Tools
        } else {
            OperationMode::Convert
        };
        if mode != target_mode {
            return Vec::new();
        }
        vec![OperationDescriptor {
            id: "convert.link.pdf".into(),
            provider_id: Self::ID.into(),
            mode: target_mode,
            label: "PDF".into(),
            glyph: None,
            drop_text: "Save web page as PDF".into(),
            drop_insert: "PDF".into(),
            progress_title: "Saving page as PDF".into(),
            order: 8,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some("Saved page as PDF".into()),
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
        let Some(browser) = find_chromium_browser() else {
            for f in files.iter() {
                report(FileOutcome::failed(
                    f,
                    "No Chromium browser (Edge, Chrome, Brave) found for Web-to-PDF.",
                ));
            }
            return;
        };

        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            let Some(url) = WebLink::read(f) else {
                report(FileOutcome::failed(f, "Could not read URL from shortcut."));
                continue;
            };
            let dir = ctx.output.directory_for(f);
            let stem = WebLink::name_for(&url, None);
            let res = SafeOutput::write(&dir, &stem, ".pdf", |tmp| {
                let status = Command::new(&browser)
                    .creation_flags(CREATE_NO_WINDOW)
                    .args([
                        "--headless=new",
                        "--disable-gpu",
                        "--no-pdf-header-footer",
                        &format!("--print-to-pdf={}", tmp.display()),
                        &url,
                    ])
                    .stdin(Stdio::null())
                    .status()?;
                if !status.success() {
                    return Err(io::Error::new(io::ErrorKind::Other, "Browser failed to print page to PDF"));
                }
                Ok(())
            });
            match res {
                Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
            }
        }
    }
}

fn find_chromium_browser() -> Option<PathBuf> {
    let candidates = [
        r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe",
    ];
    for c in candidates {
        let p = PathBuf::from(c);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
