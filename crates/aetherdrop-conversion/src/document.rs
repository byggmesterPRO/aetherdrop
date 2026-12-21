use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor, OperationMode,
    OperationProvider, PlainError, SafeOutput,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::images::{load_image_any, save_image_format};
use crate::media::{clean_abs_win_path, run_powershell_script, CREATE_NO_WINDOW};
use crate::pdf::images_to_pdf;

const OFFICE_EXTS: &[&str] = &[
    ".doc", ".docx", ".docm", ".rtf", ".odt", ".xls", ".xlsx", ".xlsm", ".ods", ".ppt", ".pptx",
    ".pptm", ".pps", ".ppsx", ".odp",
];
const CDR_EXTS: &[&str] = &[".cdr", ".cmx"];

/// Converts Office documents (Word/Excel/PowerPoint/ODF) to PDF via LibreOffice
/// headless (`soffice`), and CorelDRAW (`.cdr`/`.cmx`) drawings via `AetherDropCdr.exe`.
pub struct DocumentProvider;

impl DocumentProvider {
    pub const ID: &'static str = "document";

    fn is_office(path: &Path) -> bool {
        path.is_file()
            && FileSet::ext_of(path)
                .map(|e| OFFICE_EXTS.contains(&e.as_str()))
                .unwrap_or(false)
    }

    pub fn is_docx(path: &Path) -> bool {
        path.is_file() && FileSet::ext_of(path).as_deref() == Some(".docx")
    }

    fn is_drawing(path: &Path) -> bool {
        path.is_file()
            && FileSet::ext_of(path)
                .map(|e| CDR_EXTS.contains(&e.as_str()))
                .unwrap_or(false)
    }
}

impl OperationProvider for DocumentProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        let mut ops = Vec::new();
        if mode == OperationMode::Tools && files.len() >= 2 && files.all(Self::is_docx) {
            ops.push(OperationDescriptor {
                id: "tool.document.merge-docx".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Merge Word files".into(),
                glyph: None,
                drop_text: "Merge into one Word document".into(),
                drop_insert: "Merge Word".into(),
                progress_title: "Merging Word files".into(),
                order: 100,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Merged Word file".into()),
            });
            return ops;
        }
        if mode != OperationMode::Convert {
            return ops;
        }
        if files.all(Self::is_office) {
            ops.push(OperationDescriptor {
                id: "convert.document.pdf".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Convert,
                label: "PDF".into(),
                glyph: None,
                drop_text: "Convert document to PDF".into(),
                drop_insert: "PDF".into(),
                progress_title: "Converting to PDF".into(),
                order: 1,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Saved as PDF".into()),
            });
            if files.len() >= 2 && files.all(Self::is_docx) {
                ops.push(OperationDescriptor {
                    id: "convert.document.merge-docx".into(),
                    provider_id: Self::ID.into(),
                    mode: OperationMode::Convert,
                    label: "Merge Word files".into(),
                    glyph: None,
                    drop_text: "Merge into one Word document".into(),
                    drop_insert: "Merge Word".into(),
                    progress_title: "Merging Word files".into(),
                    order: 2,
                    mirror_glyph: false,
                    group: None,
                    needs_input: false,
                    done_title: Some("Merged Word file".into()),
                });
            }
        } else if files.all(Self::is_drawing) {
            for (id, label, order) in [
                ("convert.drawing.pdf", "PDF", 1),
                ("convert.drawing.svg", "SVG", 2),
                ("convert.drawing.png", "PNG", 3),
                ("convert.drawing.jpg", "JPG", 4),
                ("convert.drawing.webp", "WebP", 5),
                ("convert.drawing.tiff", "TIFF", 6),
                ("convert.drawing.bmp", "BMP", 7),
            ] {
                ops.push(OperationDescriptor {
                    id: id.into(),
                    provider_id: Self::ID.into(),
                    mode: OperationMode::Convert,
                    label: label.into(),
                    glyph: None,
                    drop_text: format!("Convert CorelDRAW to {label}"),
                    drop_insert: label.into(),
                    progress_title: format!("Converting drawing to {label}"),
                    order,
                    mirror_glyph: false,
                    group: None,
                    needs_input: false,
                    done_title: Some(format!("Converted to {label}")),
                });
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
        if op.id == "tool.document.merge-docx" || op.id == "convert.document.merge-docx" {
            let Some(first) = files.first() else { return };
            let dir = ctx.output.directory_for(first);
            let stem = first.file_stem().and_then(|s| s.to_str()).unwrap_or("merged");
            match SafeOutput::write(&dir, &format!("{stem} merged"), ".docx", |tmp| {
                merge_docx_files(files.paths(), tmp)
            }) {
                Ok(out) => {
                    for f in files.iter() {
                        report(FileOutcome::succeeded(f, Some(out.clone())));
                    }
                }
                Err(e) => {
                    let msg = PlainError::for_message(&e.to_string());
                    for f in files.iter() {
                        report(FileOutcome::failed(f, msg.clone()));
                    }
                }
            }
            return;
        }

        if op.id == "convert.document.pdf" {
            let soffice = find_soffice();
            for f in files.iter() {
                if cancel.is_canceled() {
                    report(FileOutcome::canceled(f));
                    continue;
                }
                let dir = ctx.output.directory_for(f);
                let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("document");
                let res = SafeOutput::write(&dir, stem, ".pdf", |tmp| {
                    if let Some(ref so) = soffice {
                        let temp_out = std::env::temp_dir().join(format!("od-lo-{}", std::process::id()));
                        let _ = std::fs::create_dir_all(&temp_out);
                        let status = Command::new(so)
                            .creation_flags(CREATE_NO_WINDOW)
                            .args(["--headless", "--convert-to", "pdf", "--outdir"])
                            .arg(&temp_out)
                            .arg(f)
                            .stdin(Stdio::null())
                            .status()?;
                        if status.success() {
                            let produced = temp_out.join(format!("{stem}.pdf"));
                            if produced.is_file() {
                                std::fs::copy(&produced, tmp)?;
                                let _ = std::fs::remove_dir_all(&temp_out);
                                return Ok(());
                            }
                        }
                        let _ = std::fs::remove_dir_all(&temp_out);
                    }
                    // Fallback to Microsoft Office COM automation (Word / Excel / PowerPoint)
                    convert_office_com_to_pdf(f, tmp)
                });
                match res {
                    Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                    Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                }
            }
            return;
        }

        if let Some(target_fmt) = op.id.strip_prefix("convert.drawing.") {
            let Some(cdr_exe) = find_cdr_reader() else {
                for f in files.iter() {
                    report(FileOutcome::failed(
                        f,
                        "AetherDropCdr.exe helper was not found next to the application.",
                    ));
                }
                return;
            };
            for f in files.iter() {
                if cancel.is_canceled() {
                    report(FileOutcome::canceled(f));
                    continue;
                }
                let dir = ctx.output.directory_for(f);
                let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("drawing");
                let svg_dir = std::env::temp_dir().join(format!("od-cdr-{}", std::process::id()));
                let _ = std::fs::remove_dir_all(&svg_dir);
                let _ = std::fs::create_dir_all(&svg_dir);

                let status = Command::new(&cdr_exe)
                    .creation_flags(CREATE_NO_WINDOW)
                    .arg(f)
                    .arg(&svg_dir)
                    .stdin(Stdio::null())
                    .status();
                if !matches!(status, Ok(s) if s.success()) {
                    report(FileOutcome::failed(f, "Could not decode CorelDRAW drawing."));
                    let _ = std::fs::remove_dir_all(&svg_dir);
                    continue;
                }

                let mut pages: Vec<PathBuf> = std::fs::read_dir(&svg_dir)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("svg"))
                    .collect();
                pages.sort();

                if pages.is_empty() {
                    report(FileOutcome::failed(f, "CorelDRAW file produced no pages."));
                    let _ = std::fs::remove_dir_all(&svg_dir);
                    continue;
                }

                let outcome = match target_fmt {
                    "svg" => SafeOutput::write(&dir, stem, ".svg", |tmp| {
                        std::fs::copy(&pages[0], tmp).map(|_| ())
                    }),
                    "pdf" => SafeOutput::write(&dir, stem, ".pdf", |tmp| {
                        images_to_pdf(&pages, tmp, ctx.jpeg_quality)
                    }),
                    fmt => SafeOutput::write(&dir, stem, &format!(".{fmt}"), |tmp| {
                        let img = load_image_any(&pages[0])
                            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
                        save_image_format(&img, tmp, fmt, ctx.jpeg_quality)
                    }),
                };
                let _ = std::fs::remove_dir_all(&svg_dir);
                match outcome {
                    Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                    Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                }
            }
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec![
            "Documents: Word, Excel, PowerPoint, ODF to PDF (via LibreOffice)".to_string(),
            "CorelDRAW: CDR and CMX to PDF, SVG, PNG, JPG, WebP, TIFF, BMP".to_string(),
        ]
    }
}

fn find_soffice() -> Option<PathBuf> {
    let candidates = [
        PathBuf::from(r"C:\Program Files\LibreOffice\program\soffice.com"),
        PathBuf::from(r"C:\Program Files\LibreOffice\program\soffice.exe"),
        PathBuf::from(r"C:\Program Files (x86)\LibreOffice\program\soffice.exe"),
    ];
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    which_in_path("soffice.exe")
}

fn find_cdr_reader() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in [
                dir.join("AetherDropCdr.exe"),
                dir.join("tools").join("AetherDropCdr.exe"),
            ] {
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    which_in_path("AetherDropCdr.exe")
}

fn which_in_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&paths) {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn convert_office_com_to_pdf(src: &Path, dst_pdf: &Path) -> io::Result<()> {
    let ext = FileSet::ext_of(src).unwrap_or_default();
    let script = match ext.as_str() {
        ".doc" | ".docx" | ".docm" | ".rtf" | ".odt" => {
            r#"$ErrorActionPreference='Stop'; $w = New-Object -ComObject Word.Application; $w.Visible=$false; try { $d = $w.Documents.Open($env:AETHERDROP_IN, $false, $true); $d.ExportAsFixedFormat($env:AETHERDROP_OUT, 17); $d.Close($false) } finally { $w.Quit() }"#
        }
        ".xls" | ".xlsx" | ".xlsm" | ".ods" => {
            r#"$ErrorActionPreference='Stop'; $e = New-Object -ComObject Excel.Application; $e.Visible=$false; $e.DisplayAlerts=$false; try { $wb = $e.Workbooks.Open($env:AETHERDROP_IN, 0, $true); $wb.ExportAsFixedFormat(0, $env:AETHERDROP_OUT); $wb.Close($false) } finally { $e.Quit() }"#
        }
        ".ppt" | ".pptx" | ".pptm" | ".pps" | ".ppsx" | ".odp" => {
            r#"$ErrorActionPreference='Stop'; $p = New-Object -ComObject PowerPoint.Application; try { $pr = $p.Presentations.Open($env:AETHERDROP_IN, $true, $false, $false); $pr.SaveAs($env:AETHERDROP_OUT, 32); $pr.Close() } finally { $p.Quit() }"#
        }
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Install Microsoft Office or LibreOffice to convert this document to PDF.",
            ));
        }
    };
    let clean_src = clean_abs_win_path(src);
    let clean_dst = clean_abs_win_path(dst_pdf);
    let out = run_powershell_script(
        script,
        &[
            ("AETHERDROP_IN", clean_src.as_os_str()),
            ("AETHERDROP_OUT", clean_dst.as_os_str()),
        ],
    )?;
    if !out.status.success() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Neither Microsoft Office nor LibreOffice was available to convert this document.",
        ));
    }
    Ok(())
}

/// Merges two or more `.docx` files into a single valid Word archive in pure Rust,
/// separating each document with a page break and preserving embedded media and hyperlinks.
pub fn merge_docx_files(inputs: &[PathBuf], output: &Path) -> io::Result<()> {
    if inputs.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Select at least two .docx files to merge.",
        ));
    }

    let mut base_entries = read_zip_entries(&inputs[0])?;
    let mut base_doc = read_entry_utf8(&base_entries, "word/document.xml")?;
    let mut base_rels = read_entry_utf8(&base_entries, "word/_rels/document.xml.rels")
        .unwrap_or_else(|_| empty_relationships_xml());
    let mut content_types = read_entry_utf8(&base_entries, "[Content_Types].xml")
        .unwrap_or_default();

    let mut appended_fragments = String::new();
    let mut extra_rels = String::new();
    let mut media_counter = 1usize;

    for (doc_idx, path) in inputs.iter().enumerate().skip(1) {
        let src_entries = read_zip_entries(path)?;
        let src_doc = read_entry_utf8(&src_entries, "word/document.xml")?;
        let mut fragment = extract_body_inner(&src_doc)?;
        if fragment.trim().is_empty() {
            continue;
        }

        if let Ok(src_rels) = read_entry_utf8(&src_entries, "word/_rels/document.xml.rels") {
            let rels = parse_relationships(&src_rels);
            for rel in rels {
                let id_token = format!("\"{}\"", rel.id);
                if !fragment.contains(&id_token) {
                    continue;
                }
                let new_id = format!("rIdOd{doc_idx}_{}", rel.id);
                if rel.external {
                    extra_rels.push_str(&format!(
                        "<Relationship Id=\"{new_id}\" Type=\"{}\" Target=\"{}\" TargetMode=\"External\"/>",
                        rel.rel_type, rel.target
                    ));
                    fragment = rewrite_rel_id(&fragment, &rel.id, &new_id);
                } else {
                    let clean_target = rel.target.trim_start_matches('/');
                    let zip_key = if clean_target.starts_with("word/") {
                        clean_target.to_string()
                    } else {
                        format!("word/{clean_target}")
                    };
                    if let Some(bytes) = src_entries.get(&zip_key) {
                        let fname = Path::new(&zip_key)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("asset.bin");
                        let ext = Path::new(fname)
                            .extension()
                            .and_then(|s| s.to_str())
                            .unwrap_or("")
                            .to_ascii_lowercase();
                        let new_rel_target = format!("media/od{doc_idx}_{media_counter}_{fname}");
                        let new_zip_key = format!("word/{new_rel_target}");
                        media_counter += 1;
                        base_entries.insert(new_zip_key, bytes.clone());
                        ensure_content_type(&mut content_types, &ext);
                        extra_rels.push_str(&format!(
                            "<Relationship Id=\"{new_id}\" Type=\"{}\" Target=\"{new_rel_target}\"/>",
                            rel.rel_type
                        ));
                        fragment = rewrite_rel_id(&fragment, &rel.id, &new_id);
                    }
                }
            }
        }

        fragment = offset_docpr_ids(&fragment, (doc_idx as u32) * 100_000);
        appended_fragments.push_str("<w:p><w:r><w:br w:type=\"page\"/></w:r></w:p>");
        appended_fragments.push_str(&fragment);
    }

    if !appended_fragments.is_empty() {
        let insert_at = find_body_insert_pos(&base_doc)?;
        base_doc.insert_str(insert_at, &appended_fragments);
    }
    if !extra_rels.is_empty() {
        if let Some(pos) = base_rels.rfind("</Relationships>") {
            base_rels.insert_str(pos, &extra_rels);
        }
    }

    base_entries.insert("word/document.xml".to_string(), base_doc.into_bytes());
    base_entries.insert(
        "word/_rels/document.xml.rels".to_string(),
        base_rels.into_bytes(),
    );
    if !content_types.is_empty() {
        base_entries.insert("[Content_Types].xml".to_string(), content_types.into_bytes());
    }

    write_zip_entries(output, &base_entries)
}

fn read_zip_entries(path: &Path) -> io::Result<BTreeMap<String, Vec<u8>>> {
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Invalid .docx archive: {e}")))?;
    let mut map = BTreeMap::new();
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry
            .name()
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?
            .into_owned();
        let mut buf = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut buf)?;
        map.insert(name, buf);
    }
    Ok(map)
}

fn write_zip_entries(output: &Path, entries: &BTreeMap<String, Vec<u8>>) -> io::Result<()> {
    let file = File::create(output)?;
    let mut writer = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        writer
            .start_file(name, opts)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
        writer.write_all(data)?;
    }
    writer
        .finish()
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;
    Ok(())
}

fn read_entry_utf8(entries: &BTreeMap<String, Vec<u8>>, name: &str) -> io::Result<String> {
    let bytes = entries
        .get(name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("Missing {name} in .docx")))?;
    String::from_utf8(bytes.clone())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("Invalid UTF-8 in {name}: {e}")))
}

fn empty_relationships_xml() -> String {
    let ns = concat!("http://schemas.openxmlformats.org/package/2006/", "relationships");
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"{ns}\"></Relationships>")
}

fn find_body_insert_pos(doc_xml: &str) -> io::Result<usize> {
    let body_end = doc_xml
        .rfind("</w:body>")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing </w:body> in .docx"))?;
    let before_end = &doc_xml[..body_end];
    if let Some(sect_pos) = before_end.rfind("<w:sectPr") {
        // Ensure this <w:sectPr> is the trailing body-level section, not nested inside a paragraph's <w:pPr>
        if !before_end[sect_pos..].contains("</w:pPr>") {
            return Ok(sect_pos);
        }
    }
    Ok(body_end)
}

fn extract_body_inner(doc_xml: &str) -> io::Result<String> {
    let body_tag = doc_xml
        .find("<w:body")
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Missing <w:body> in .docx"))?;
    let start = doc_xml[body_tag..]
        .find('>')
        .map(|rel| body_tag + rel + 1)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "Malformed <w:body> tag"))?;
    let end = find_body_insert_pos(doc_xml)?;
    if end < start {
        return Ok(String::new());
    }
    Ok(doc_xml[start..end].to_string())
}

struct RelEntry {
    id: String,
    rel_type: String,
    target: String,
    external: bool,
}

fn parse_relationships(xml: &str) -> Vec<RelEntry> {
    let mut out = Vec::new();
    let mut cursor = 0usize;
    while let Some(rel_start) = xml[cursor..].find("<Relationship") {
        let abs_start = cursor + rel_start;
        let Some(rel_end) = xml[abs_start..].find('>') else {
            break;
        };
        let tag = &xml[abs_start..abs_start + rel_end + 1];
        cursor = abs_start + rel_end + 1;
        if let (Some(id), Some(rel_type), Some(target)) = (
            extract_xml_attr(tag, "Id"),
            extract_xml_attr(tag, "Type"),
            extract_xml_attr(tag, "Target"),
        ) {
            let external = extract_xml_attr(tag, "TargetMode")
                .map(|m| m.eq_ignore_ascii_case("External"))
                .unwrap_or(false);
            out.push(RelEntry {
                id,
                rel_type,
                target,
                external,
            });
        }
    }
    out
}

fn extract_xml_attr(tag: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let pos = tag.find(&needle)?;
    let rest = &tag[pos + needle.len()..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

fn rewrite_rel_id(xml: &str, old_id: &str, new_id: &str) -> String {
    let mut out = xml.to_string();
    for attr in ["r:embed", "r:id", "r:link", "r:blip"] {
        out = out.replace(
            &format!("{attr}=\"{old_id}\""),
            &format!("{attr}=\"{new_id}\""),
        );
    }
    out
}

fn ensure_content_type(content_types: &mut String, ext: &str) {
    if ext.is_empty() || content_types.is_empty() {
        return;
    }
    let check = format!("Extension=\"{ext}\"");
    if content_types.to_ascii_lowercase().contains(&check.to_ascii_lowercase()) {
        return;
    }
    let mime = match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "bmp" => "image/bmp",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "tif" | "tiff" => "image/tiff",
        _ => return,
    };
    if let Some(pos) = content_types.rfind("</Types>") {
        content_types.insert_str(
            pos,
            &format!("<Default Extension=\"{ext}\" ContentType=\"{mime}\"/>"),
        );
    }
}

fn offset_docpr_ids(xml: &str, offset: u32) -> String {
    let mut out = String::with_capacity(xml.len());
    let mut rest = xml;
    while let Some(pos) = rest.find("<wp:docPr") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        let Some(tag_end) = after.find('>') else {
            out.push_str(after);
            return out;
        };
        let tag = &after[..=tag_end];
        if let Some(id_val) = extract_xml_attr(tag, "id") {
            if let Ok(num) = id_val.parse::<u32>() {
                let replaced = tag.replacen(
                    &format!("id=\"{id_val}\""),
                    &format!("id=\"{}\"", num.saturating_add(offset)),
                    1,
                );
                out.push_str(&replaced);
            } else {
                out.push_str(tag);
            }
        } else {
            out.push_str(tag);
        }
        rest = &after[tag_end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_minimal_docx(path: &Path, text: &str) {
        let mut entries = BTreeMap::new();
        let ct_ns = concat!("http://schemas.openxmlformats.org/package/2006/", "content-types");
        let w_ns = concat!("http://schemas.openxmlformats.org/wordprocessingml/2006/", "main");
        entries.insert(
            "[Content_Types].xml".to_string(),
            format!(
                "<Types xmlns=\"{ct_ns}\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/></Types>"
            )
            .into_bytes(),
        );
        entries.insert(
            "word/document.xml".to_string(),
            format!(
                "<w:document xmlns:w=\"{w_ns}\"><w:body><w:p><w:r><w:t>{text}</w:t></w:r></w:p><w:sectPr/></w:body></w:document>"
            )
            .into_bytes(),
        );
        entries.insert(
            "word/_rels/document.xml.rels".to_string(),
            empty_relationships_xml().into_bytes(),
        );
        write_zip_entries(path, &entries).unwrap();
    }

    #[test]
    fn merges_multiple_docx_files_in_order_with_page_breaks() {
        let dir = std::env::temp_dir().join("aetherdrop-docx-merge-test");
        let _ = std::fs::create_dir_all(&dir);
        let d1 = dir.join("one.docx");
        let d2 = dir.join("two.docx");
        let out = dir.join("merged.docx");
        write_minimal_docx(&d1, "FIRST_DOC_TEXT");
        write_minimal_docx(&d2, "SECOND_DOC_TEXT");

        merge_docx_files(&[d1.clone(), d2.clone()], &out).unwrap();
        let merged = read_zip_entries(&out).unwrap();
        let xml = read_entry_utf8(&merged, "word/document.xml").unwrap();
        let p1 = xml.find("FIRST_DOC_TEXT").expect("first text missing");
        let br = xml.find("w:type=\"page\"").expect("page break missing");
        let p2 = xml.find("SECOND_DOC_TEXT").expect("second text missing");
        assert!(p1 < br && br < p2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
