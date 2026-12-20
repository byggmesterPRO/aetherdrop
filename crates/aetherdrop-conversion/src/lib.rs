//! Conversion providers for AetherDrop:
//! Images (PNG/JPG/WebP/BMP/TIFF/GIF/JFIF/TGA/QOI/ICO/SVG), PDFs (create, combine,
//! merge, split, rotate, compress), Documents (Office/LibreOffice/CorelDRAW),
//! Audio/Video transcoding & editing, and FFT BPM detection.

pub mod bpm;
pub mod document;
pub mod images;
pub mod media;
pub mod pdf;

pub use bpm::BpmProvider;
pub use document::DocumentProvider;
pub use images::{
    compress_image_to_budget, is_supported_image, load_image_any, save_image_format,
    save_jpeg_bytes, ImageConversionProvider,
};
pub use media::{
    clean_abs_win_path, find_ffmpeg, find_ffprobe, is_audio, is_media, is_video, probe_media_info,
    run_ffmpeg, run_ffmpeg_with_progress, run_powershell_script, MediaEditingProvider,
    MediaFoundationProvider, MediaProbeInfo, CREATE_NO_WINDOW,
};
pub use pdf::{is_pdf, pdf_page_count, PdfProvider, PdfToolsProvider};
