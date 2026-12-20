use std::fs;
use std::io::{self, Cursor};
use std::path::Path;

use image::codecs::jpeg::JpegEncoder;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba};
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor,
    OperationGroup, OperationMode, OperationProvider, PlainError, SafeOutput, SizeEstimator,
};

const READABLE_EXTS: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".jfif", ".jpe", ".webp", ".bmp", ".tif", ".tiff", ".gif", ".tga",
    ".qoi", ".dds", ".ico", ".pbm", ".pgm", ".ppm", ".pnm", ".pam", ".hdr", ".exr", ".ff", ".svg",
    ".heic", ".heif", ".avif", ".psd",
];

pub fn is_supported_image(path: &Path) -> bool {
    path.is_file()
        && FileSet::ext_of(path)
            .map(|e| READABLE_EXTS.contains(&e.as_str()))
            .unwrap_or(false)
}

/// Decodes any supported raster image or rasterizes an SVG (up to 2048px) into `DynamicImage`.
pub fn load_image_any(path: &Path) -> Result<DynamicImage, String> {
    let ext = FileSet::ext_of(path).unwrap_or_default();
    if ext == ".svg" {
        return load_svg(path);
    }
    match image::open(path) {
        Ok(img) => Ok(img),
        Err(orig_err) => {
            // Fallback via ffmpeg for HEIC/HEIF/AVIF/PSD or unusual pixel formats
            if let Ok(img) = load_image_via_ffmpeg(path) {
                return Ok(img);
            }
            Err(PlainError::for_message(&orig_err.to_string()))
        }
    }
}

fn load_image_via_ffmpeg(path: &Path) -> Result<DynamicImage, String> {
    let tmp = std::env::temp_dir().join(format!(
        "od-img-dec-{}-{}.png",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let args: Vec<std::ffi::OsString> = vec![
        "-y".into(),
        "-i".into(),
        path.into(),
        "-frames:v".into(),
        "1".into(),
        (&tmp).into(),
    ];
    let res = crate::media::run_ffmpeg(&args);
    let img = if res.is_ok() {
        image::open(&tmp).map_err(|e| e.to_string())
    } else {
        Err("ffmpeg image decode failed".to_string())
    };
    let _ = fs::remove_file(&tmp);
    img
}

fn load_svg(path: &Path) -> Result<DynamicImage, String> {
    let data = fs::read(path).map_err(|e| e.to_string())?;
    let opt = usvg::Options::default();
    let tree = usvg::Tree::from_data(&data, &opt).map_err(|e| format!("Invalid SVG: {e}"))?;
    let size = tree.size();
    let max_side = size.width().max(size.height()).max(1.0);
    let target = max_side.clamp(1024.0, 2048.0);
    let scale = target / max_side;
    let w = (size.width() * scale).round().max(1.0) as u32;
    let h = (size.height() * scale).round().max(1.0) as u32;

    let mut pixmap = tiny_skia::Pixmap::new(w, h).ok_or("Could not allocate SVG canvas")?;
    let ts = tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, ts, &mut pixmap.as_mut());

    // tiny-skia outputs premultiplied RGBA; unpremultiply for DynamicImage
    let mut rgba = pixmap.take();
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a > 0 && a < 255 {
            let af = a as f32 / 255.0;
            px[0] = ((px[0] as f32 / af).round().min(255.0)) as u8;
            px[1] = ((px[1] as f32 / af).round().min(255.0)) as u8;
            px[2] = ((px[2] as f32 / af).round().min(255.0)) as u8;
        }
    }
    let img = image::RgbaImage::from_raw(w, h, rgba).ok_or("SVG buffer mismatch")?;
    Ok(DynamicImage::ImageRgba8(img))
}

/// Flattens transparent pixels onto a solid white background for non-alpha formats (JPG, BMP).
pub fn flatten_alpha_white(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut rgb = RgbImage::new(w, h);
    for (x, y, Rgba([r, g, b, a])) in rgba.enumerate_pixels() {
        if *a == 255 {
            rgb.put_pixel(x, y, Rgb([*r, *g, *b]));
        } else {
            let af = *a as f32 / 255.0;
            let inv = 1.0 - af;
            let nr = (*r as f32 * af + 255.0 * inv).round() as u8;
            let ng = (*g as f32 * af + 255.0 * inv).round() as u8;
            let nb = (*b as f32 * af + 255.0 * inv).round() as u8;
            rgb.put_pixel(x, y, Rgb([nr, ng, nb]));
        }
    }
    rgb
}

/// Encodes `img` to JPEG bytes with the requested quality (1..=100).
pub fn save_jpeg_bytes(img: &DynamicImage, quality: u8) -> Result<Vec<u8>, String> {
    let rgb = flatten_alpha_white(img);
    let mut buf = Vec::new();
    let mut enc = JpegEncoder::new_with_quality(&mut buf, quality.clamp(1, 100));
    enc.encode_image(&rgb).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Encodes `img` to a target format extension (`"png"`, `"jpg"`, `"webp"`, etc.).
pub fn save_image_format(
    img: &DynamicImage,
    target_path: &Path,
    format_key: &str,
    jpeg_quality: u8,
) -> io::Result<()> {
    match format_key {
        "jpg" | "jfif" => {
            let bytes = save_jpeg_bytes(img, jpeg_quality)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            fs::write(target_path, bytes)
        }
        "bmp" => {
            let rgb = flatten_alpha_white(img);
            rgb.save_with_format(target_path, ImageFormat::Bmp)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
        }
        "png" => img
            .save_with_format(target_path, ImageFormat::Png)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        "webp" => img
            .save_with_format(target_path, ImageFormat::WebP)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        "tiff" => img
            .save_with_format(target_path, ImageFormat::Tiff)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        "gif" => img
            .save_with_format(target_path, ImageFormat::Gif)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        "tga" => img
            .save_with_format(target_path, ImageFormat::Tga)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        "qoi" => img
            .save_with_format(target_path, ImageFormat::Qoi)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        "ico" => {
            let resized = if img.width() > 256 || img.height() > 256 {
                img.resize(256, 256, image::imageops::FilterType::Lanczos3)
            } else {
                img.clone()
            };
            resized
                .save_with_format(target_path, ImageFormat::Ico)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
        }
        "pnm" => img
            .save_with_format(target_path, ImageFormat::Pnm)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e)),
        _ => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("Unsupported output format: {format_key}"),
        )),
    }
}

/// Binary-searches JPEG quality (40..=90) and downscales up to 8 rounds to fit within `max_bytes`.
pub fn compress_image_to_budget(
    img: &DynamicImage,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let mut current = img.clone();
    for _round in 0..8 {
        let low_bytes = save_jpeg_bytes(&current, 40)?;
        if low_bytes.len() <= max_bytes {
            let mut lo = 40u8;
            let mut hi = 92u8;
            let mut best = low_bytes;
            while lo <= hi {
                let mid = (lo + hi) / 2;
                let candidate = save_jpeg_bytes(&current, mid)?;
                if candidate.len() <= max_bytes {
                    best = candidate;
                    lo = mid.saturating_add(1);
                } else if mid == 0 {
                    break;
                } else {
                    hi = mid - 1;
                }
            }
            return Ok(best);
        }
        let nw = ((current.width() as f32) * 0.78).round().max(64.0) as u32;
        let nh = ((current.height() as f32) * 0.78).round().max(64.0) as u32;
        if nw == current.width() && nh == current.height() {
            return Ok(low_bytes);
        }
        current = current.resize(nw, nh, image::imageops::FilterType::Lanczos3);
    }
    save_jpeg_bytes(&current, 40)
}

pub struct ImageConversionProvider;

impl ImageConversionProvider {
    pub const ID: &'static str = "image.convert";

    fn format_specs() -> &'static [(&'static str, &'static str, &'static str, i32, bool)] {
        &[
            ("convert.image.png", "PNG", "png", 1, false),
            ("convert.image.jpg", "JPG", "jpg", 2, false),
            ("convert.image.webp", "WebP", "webp", 3, false),
            ("convert.image.jfif", "JFIF", "jfif", 4, false),
            ("convert.image.bmp", "BMP", "bmp", 5, false),
            ("convert.image.tiff", "TIFF", "tiff", 6, false),
            ("convert.image.gif", "GIF", "gif", 7, false),
            ("convert.image.tga", "TGA", "tga", 51, true),
            ("convert.image.qoi", "QOI", "qoi", 52, true),
            ("convert.image.ico", "ICO", "ico", 53, true),
            ("convert.image.pnm", "PNM", "pnm", 54, true),
        ]
    }
}

impl OperationProvider for ImageConversionProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Convert || !files.all(is_supported_image) {
            return Vec::new();
        }
        let exts = files.extensions();
        let single_ext = if exts.len() == 1 {
            exts.iter().next().cloned()
        } else {
            None
        };

        let more_group = OperationGroup::new("image.more-formats", "More");
        let mut ops = Vec::new();

        for &(id, label, ext, order, in_more) in Self::format_specs() {
            if let Some(ref only) = single_ext {
                if only == &format!(".{ext}") || (ext == "jpg" && only == ".jpeg") {
                    continue;
                }
            }
            ops.push(OperationDescriptor {
                id: id.to_string(),
                provider_id: Self::ID.to_string(),
                mode: OperationMode::Convert,
                label: label.to_string(),
                glyph: None,
                drop_text: format!("Convert to {label}"),
                drop_insert: label.to_string(),
                progress_title: format!("Converting to {label}"),
                order,
                mirror_glyph: false,
                group: if in_more { Some(more_group.clone()) } else { None },
                needs_input: false,
                done_title: Some(format!("Converted to {label}")),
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
        let Some(&(_, _, fmt_key, _, _)) = Self::format_specs().iter().find(|s| s.0 == op.id) else {
            for f in files.iter() {
                report(FileOutcome::failed(f, "Unknown image conversion target."));
            }
            return;
        };

        let mut produced = Vec::new();
        for f in files.iter() {
            if cancel.is_canceled() {
                report(FileOutcome::canceled(f));
                continue;
            }
            ctx.report_fraction(0.15);
            let img = match load_image_any(f) {
                Ok(i) => i,
                Err(e) => {
                    report(FileOutcome::failed(f, e));
                    continue;
                }
            };
            ctx.report_fraction(0.55);

            let out_dir = if ctx.copy_result_to_clipboard {
                std::env::temp_dir().join("AetherDrop").join("CopyOut")
            } else {
                ctx.output.directory_for(f)
            };
            let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
            let ext = format!(".{fmt_key}");

            match SafeOutput::write(&out_dir, stem, &ext, |tmp| {
                save_image_format(&img, tmp, fmt_key, ctx.jpeg_quality)
            }) {
                Ok(out_path) => {
                    ctx.report_fraction(1.0);
                    produced.push(out_path.clone());
                    report(FileOutcome::succeeded(f, Some(out_path)));
                }
                Err(e) => {
                    report(FileOutcome::failed(f, PlainError::for_message(&e.to_string())));
                }
            }
        }

        if ctx.copy_result_to_clipboard && !produced.is_empty() {
            let _ = ctx.shell.copy_files(&produced);
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec![
            "Images: PNG, JPG, WebP, JFIF, BMP, TIFF, GIF, TGA, QOI, ICO, PNM (reads SVG, DDS, HDR, EXR, Farbfeld)".to_string(),
        ]
    }

    fn as_size_estimator(&self) -> Option<&dyn SizeEstimator> {
        Some(self)
    }
}

impl SizeEstimator for ImageConversionProvider {
    fn estimate_sizes(&self, file: &Path, ctx: &OperationContext) -> Vec<(String, u64)> {
        let Ok(img) = load_image_any(file) else {
            return Vec::new();
        };
        let orig_pixels = (img.width() as f64) * (img.height() as f64);
        let sample = if img.width().max(img.height()) > 640 {
            img.resize(640, 640, image::imageops::FilterType::Triangle)
        } else {
            img
        };
        let sample_pixels = ((sample.width() as f64) * (sample.height() as f64)).max(1.0);
        let scale = (orig_pixels / sample_pixels).powf(0.9);

        let mut estimates = Vec::new();
        if let Ok(jpg) = save_jpeg_bytes(&sample, ctx.jpeg_quality) {
            let est = (jpg.len() as f64 * scale).round() as u64;
            estimates.push(("convert.image.jpg".to_string(), est));
            estimates.push(("convert.image.jfif".to_string(), est));
        }
        let mut png_buf = Cursor::new(Vec::new());
        if sample.write_to(&mut png_buf, ImageFormat::Png).is_ok() {
            let est = (png_buf.into_inner().len() as f64 * scale).round() as u64;
            estimates.push(("convert.image.png".to_string(), est));
        }
        let mut webp_buf = Cursor::new(Vec::new());
        if sample.write_to(&mut webp_buf, ImageFormat::WebP).is_ok() {
            let est = (webp_buf.into_inner().len() as f64 * scale).round() as u64;
            estimates.push(("convert.image.webp".to_string(), est));
        }
        estimates
    }
}
