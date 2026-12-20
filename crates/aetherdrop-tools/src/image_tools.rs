use std::fs;
use std::io;
use std::path::Path;

use image::imageops::FilterType;
use image::{DynamicImage, RgbaImage};
use aetherdrop_conversion::{
    compress_image_to_budget, is_supported_image, load_image_any, save_image_format,
    save_jpeg_bytes,
};
use aetherdrop_core::{
    CancellationToken, ExactSize, FileOutcome, FileSet, OperationContext, OperationDescriptor,
    OperationGroup, OperationInput, OperationMode, OperationProvider, PlainError, SafeOutput,
};

pub struct ImageToolsProvider;

impl ImageToolsProvider {
    pub const ID: &'static str = "image.tools";
}

impl OperationProvider for ImageToolsProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Tools || !files.all(is_supported_image) {
            return Vec::new();
        }
        let mut ops = Vec::new();

        if files.len() == 1 {
            ops.push(tool_op("tool.image.edit", "Edit", 90, None, true));
        }

        let compress = OperationGroup::new("image.compress", "Compress");
        for (id, label, order) in [
            ("tool.image.compress.half", "50%", 100),
            ("tool.image.compress.p75", "75%", 101),
            ("tool.image.compress.p25", "25%", 102),
            ("tool.image.compress.1mb", "Under 1 MB", 103),
            ("tool.image.compress.500kb", "Under 500 KB", 104),
            ("tool.image.compress.200kb", "Under 200 KB", 105),
        ] {
            ops.push(tool_op(id, label, order, Some(compress.clone()), false));
        }

        let resize = OperationGroup::new("image.resize", "Resize");
        for (id, label, order, needs_input) in [
            ("tool.image.resize.half", "50%", 110, false),
            ("tool.image.resize.1920", "1920 px", 111, false),
            ("tool.image.resize.1280", "1280 px", 112, false),
            ("tool.image.resize.800", "800 px", 113, false),
            ("tool.image.resize.exact", "Exact size…", 114, true),
        ] {
            ops.push(tool_op(id, label, order, Some(resize.clone()), needs_input));
        }

        let rotate = OperationGroup::new("image.rotate", "Rotate & flip");
        for (id, label, order) in [
            ("tool.image.rotate-right", "Rotate right", 120),
            ("tool.image.rotate-left", "Rotate left", 121),
            ("tool.image.flip", "Flip horizontal", 122),
            ("tool.image.flip-vertical", "Flip vertical", 123),
            ("tool.image.rotate-180", "Rotate 180°", 124),
        ] {
            ops.push(tool_op(id, label, order, Some(rotate.clone()), false));
        }

        ops.push(tool_op("tool.image.grayscale", "Grayscale", 140, None, false));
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
            let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
            let orig_ext = FileSet::ext_of(f).unwrap_or_else(|| ".png".to_string());
            let fmt_key = match orig_ext.as_str() {
                ".jpg" | ".jpeg" => "jpg",
                ".webp" => "webp",
                ".bmp" => "bmp",
                ".tif" | ".tiff" => "tiff",
                ".gif" => "gif",
                _ => "png",
            };

            if op.id == "tool.image.edit" {
                if let Some(OperationInput::EditedImageRgba { width, height, rgba }) = &ctx.input {
                    if let Some(buf) = RgbaImage::from_raw(*width, *height, rgba.clone()) {
                        let edited = DynamicImage::ImageRgba8(buf);
                        match SafeOutput::write(&dir, &format!("{stem} edited"), &orig_ext, |tmp| {
                            save_image_format(&edited, tmp, fmt_key, ctx.jpeg_quality)
                        }) {
                            Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                            Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                        }
                        continue;
                    }
                }
                report(FileOutcome::skipped(f, "Edit canceled."));
                continue;
            }

            let img = match load_image_any(f) {
                Ok(i) => i,
                Err(e) => {
                    report(FileOutcome::failed(f, e));
                    continue;
                }
            };

            let res = match op.id.as_str() {
                "tool.image.compress.half" => write_budget_or_quality(&dir, stem, &img, None, 65),
                "tool.image.compress.p75" => write_budget_or_quality(&dir, stem, &img, None, 78),
                "tool.image.compress.p25" => write_budget_or_quality(&dir, stem, &img, None, 45),
                "tool.image.compress.1mb" => write_budget_or_quality(&dir, stem, &img, Some(1024 * 1024), 85),
                "tool.image.compress.500kb" => write_budget_or_quality(&dir, stem, &img, Some(500 * 1024), 85),
                "tool.image.compress.200kb" => write_budget_or_quality(&dir, stem, &img, Some(200 * 1024), 85),
                "tool.image.resize.half" => {
                    let resized = img.resize(
                        (img.width() / 2).max(1),
                        (img.height() / 2).max(1),
                        FilterType::Lanczos3,
                    );
                    SafeOutput::write(&dir, &format!("{stem} 50%"), &orig_ext, |tmp| {
                        save_image_format(&resized, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.resize.1920" | "tool.image.resize.1280" | "tool.image.resize.800" => {
                    let max_side: u32 = match op.id.as_str() {
                        "tool.image.resize.1920" => 1920,
                        "tool.image.resize.1280" => 1280,
                        _ => 800,
                    };
                    let resized = img.resize(max_side, max_side, FilterType::Lanczos3);
                    SafeOutput::write(&dir, &format!("{stem} {max_side}px"), &orig_ext, |tmp| {
                        save_image_format(&resized, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.resize.exact" => {
                    let spec = match &ctx.input {
                        Some(OperationInput::ExactSize(s)) => s.clone(),
                        _ => ExactSize::default(),
                    };
                    apply_exact_size(&dir, stem, &orig_ext, fmt_key, &img, &spec, ctx.jpeg_quality)
                }
                "tool.image.rotate-right" => {
                    let out_img = img.rotate90();
                    SafeOutput::write(&dir, &format!("{stem} rotated"), &orig_ext, |tmp| {
                        save_image_format(&out_img, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.rotate-left" => {
                    let out_img = img.rotate270();
                    SafeOutput::write(&dir, &format!("{stem} rotated"), &orig_ext, |tmp| {
                        save_image_format(&out_img, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.rotate-180" => {
                    let out_img = img.rotate180();
                    SafeOutput::write(&dir, &format!("{stem} rotated"), &orig_ext, |tmp| {
                        save_image_format(&out_img, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.flip" => {
                    let out_img = img.fliph();
                    SafeOutput::write(&dir, &format!("{stem} flipped"), &orig_ext, |tmp| {
                        save_image_format(&out_img, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.flip-vertical" => {
                    let out_img = img.flipv();
                    SafeOutput::write(&dir, &format!("{stem} flipped"), &orig_ext, |tmp| {
                        save_image_format(&out_img, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                "tool.image.grayscale" => {
                    let out_img = img.grayscale();
                    SafeOutput::write(&dir, &format!("{stem} grayscale"), &orig_ext, |tmp| {
                        save_image_format(&out_img, tmp, fmt_key, ctx.jpeg_quality)
                    })
                }
                _ => Err(io::Error::new(io::ErrorKind::Unsupported, "Unknown image tool")),
            };

            match res {
                Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
            }
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec!["Image tools: edit, compress (% or under 1 MB / 500 KB / 200 KB), resize & exact size, rotate/flip, grayscale".to_string()]
    }
}

fn write_budget_or_quality(
    dir: &Path,
    stem: &str,
    img: &DynamicImage,
    budget: Option<usize>,
    quality: u8,
) -> io::Result<std::path::PathBuf> {
    let bytes = match budget {
        Some(max_b) => compress_image_to_budget(img, max_b)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?,
        None => save_jpeg_bytes(img, quality)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?,
    };
    SafeOutput::write(dir, &format!("{stem} compressed"), ".jpg", |tmp| {
        fs::write(tmp, &bytes)
    })
}

fn apply_exact_size(
    dir: &Path,
    stem: &str,
    orig_ext: &str,
    fmt_key: &str,
    img: &DynamicImage,
    spec: &ExactSize,
    jpeg_quality: u8,
) -> io::Result<std::path::PathBuf> {
    let (tw, th) = spec.resolve_for(img.width(), img.height());
    let resized = if spec.crop {
        img.resize_to_fill(tw, th, FilterType::Lanczos3)
    } else {
        img.resize_exact(tw, th, FilterType::Lanczos3)
    };

    if spec.min_kb.is_some() || spec.max_kb.is_some() {
        let mut bytes = if let Some(max_kb) = spec.max_kb {
            compress_image_to_budget(&resized, (max_kb as usize) * 1024)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?
        } else {
            save_jpeg_bytes(&resized, jpeg_quality)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?
        };
        if let Some(min_kb) = spec.min_kb {
            let min_bytes = (min_kb as usize) * 1024;
            pad_jpeg_with_com(&mut bytes, min_bytes);
        }
        return SafeOutput::write(dir, &format!("{stem} {tw}x{th}"), ".jpg", |tmp| {
            fs::write(tmp, &bytes)
        });
    }

    SafeOutput::write(dir, &format!("{stem} {tw}x{th}"), orig_ext, |tmp| {
        save_image_format(&resized, tmp, fmt_key, jpeg_quality)
    })
}

/// Pads a JPEG byte stream with harmless COM (`0xFFFE`) comment segments before EOI (`0xFFD9`)
/// when the user specifies a `min_kb` target in Exact Size.
fn pad_jpeg_with_com(jpeg: &mut Vec<u8>, target_len: usize) {
    if jpeg.len() >= target_len || jpeg.len() < 4 {
        return;
    }
    if jpeg[jpeg.len() - 2] != 0xFF || jpeg[jpeg.len() - 1] != 0xD9 {
        return;
    }
    jpeg.truncate(jpeg.len() - 2);
    while jpeg.len() + 2 < target_len {
        let remaining = target_len - (jpeg.len() + 2);
        if remaining < 4 {
            break;
        }
        let payload = (remaining - 4).min(60000);
        let seg_len = (payload + 2) as u16;
        jpeg.push(0xFF);
        jpeg.push(0xFE);
        jpeg.extend_from_slice(&seg_len.to_be_bytes());
        jpeg.resize(jpeg.len() + payload, 0x20);
    }
    jpeg.push(0xFF);
    jpeg.push(0xD9);
}

/// Applies brightness, contrast, rotation, flip, grayscale, and border crop to an image file
/// and returns `(width, height, rgba_bytes)` ready for `OperationInput::EditedImageRgba`.
pub fn apply_photo_edit(
    path: &Path,
    brightness: i32,
    contrast: i32,
    rotate_deg: u16,
    flip_h: bool,
    flip_v: bool,
    grayscale: bool,
    crop_percent: u32,
) -> Result<(u32, u32, Vec<u8>), String> {
    let mut img = load_image_any(path)?;
    if crop_percent > 0 {
        let pct = crop_percent.min(40) as f32 / 100.0;
        let dx = ((img.width() as f32) * pct).round() as u32;
        let dy = ((img.height() as f32) * pct).round() as u32;
        let cw = img.width().saturating_sub(dx * 2).max(1);
        let ch = img.height().saturating_sub(dy * 2).max(1);
        img = img.crop_imm(dx, dy, cw, ch);
    }
    if brightness != 0 {
        img = img.brighten(brightness);
    }
    if contrast != 0 {
        img = img.adjust_contrast(contrast as f32);
    }
    img = match rotate_deg {
        90 => img.rotate90(),
        180 => img.rotate180(),
        270 => img.rotate270(),
        _ => img,
    };
    if flip_h {
        img = img.fliph();
    }
    if flip_v {
        img = img.flipv();
    }
    if grayscale {
        img = img.grayscale();
    }
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    Ok((w, h, rgba.into_raw()))
}

fn tool_op(
    id: &str,
    label: &str,
    order: i32,
    group: Option<OperationGroup>,
    needs_input: bool,
) -> OperationDescriptor {
    OperationDescriptor {
        id: id.to_string(),
        provider_id: ImageToolsProvider::ID.to_string(),
        mode: OperationMode::Tools,
        label: label.to_string(),
        glyph: None,
        drop_text: label.to_string(),
        drop_insert: label.to_string(),
        progress_title: format!("Applying {label}"),
        order,
        mirror_glyph: false,
        group,
        needs_input,
        done_title: Some(format!("Finished {label}")),
    }
}
