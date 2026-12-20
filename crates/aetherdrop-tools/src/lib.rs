//! Tool and Action providers for AetherDrop:
//! Image tools (edit, compress, resize, exact size, rotate/flip, grayscale),
//! Archives (zip, extract zip/tar/tar.gz/gz), File Actions (reveal, copy path/name,
//! terminal, copy/move to folders, float, share), File Users (Restart Manager),
//! QR code reader, OCR & Wallpaper, Print, Web Page to PDF, and lossless Metadata/GPS tools.

pub mod archive;
pub mod custom_actions;
pub mod file_actions;
pub mod image_tools;
pub mod metadata;
pub mod qr_and_ocr;
pub mod ytdlp;

pub use archive::ArchiveProvider;
pub use custom_actions::CustomActionsProvider;
pub use file_actions::{FileActionsProvider, FileUsersProvider, PrintProvider};
pub use image_tools::{apply_photo_edit, ImageToolsProvider};
pub use metadata::{
    build_file_info_details, build_file_info_fast, build_file_info_report, can_strip_location,
    can_strip_metadata, find_exiftool, inspect_file_info_progressive, read_exiftool_tags,
    FileInfoDetails, MetadataProvider, MetadataStripper,
};
pub use qr_and_ocr::{ImageTextProvider, QrReadProvider, WebPagePdfProvider};
pub use ytdlp::{
    cached_ytdlp_info, find_ytdlp, probe_ytdlp_formats, YtDlpMediaInfo, YtDlpProvider, YtDlpQuality,
};
