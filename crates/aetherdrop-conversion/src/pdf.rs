use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use lopdf::{dictionary, Document, Object, ObjectId, Stream};
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor,
    OperationGroup, OperationMode, OperationProvider, PlainError, SafeOutput,
};

use crate::images::{compress_image_to_budget, is_supported_image, load_image_any, save_jpeg_bytes};
use crate::media::{clean_abs_win_path, run_powershell_script, CREATE_NO_WINDOW};

pub fn is_pdf(path: &Path) -> bool {
    path.is_file() && FileSet::ext_of(path).as_deref() == Some(".pdf")
}

pub fn pdf_page_count(path: &Path) -> Option<usize> {
    Document::load(path).ok().map(|d| d.get_pages().len())
}

/// Creates a clean PDF 1.4 document where each image becomes one page sized to the image.
pub fn images_to_pdf(images: &[PathBuf], output: &Path, jpeg_quality: u8) -> io::Result<()> {
    let mut doc = Document::with_version("1.4");
    let pages_id = doc.new_object_id();
    let mut page_ids: Vec<Object> = Vec::new();

    for img_path in images {
        let img = load_image_any(img_path)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let (w, h) = (img.width(), img.height());
        let jpeg = save_jpeg_bytes(&img, jpeg_quality)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;

        let img_stream = Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => w as i64,
                "Height" => h as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg,
        );
        let img_id = doc.add_object(img_stream);

        let resources_id = doc.add_object(dictionary! {
            "XObject" => dictionary! {
                "Im0" => img_id,
            },
        });

        let pt_w = (w as f64) * 72.0 / 96.0;
        let pt_h = (h as f64) * 72.0 / 96.0;
        let content_bytes = format!("q {pt_w:.2} 0 0 {pt_h:.2} 0 0 cm /Im0 Do Q\n").into_bytes();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content_bytes));

        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), (pt_w as f32).into(), (pt_h as f32).into()],
            "Resources" => resources_id,
            "Contents" => content_id,
        });
        page_ids.push(page_id.into());
    }

    let pages = dictionary! {
        "Type" => "Pages",
        "Kids" => page_ids.clone(),
        "Count" => page_ids.len() as i64,
    };
    doc.objects.insert(pages_id, Object::Dictionary(pages));

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.compress();
    doc.save(output)
        .map(|_| ())
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
}

pub struct PdfProvider;

impl PdfProvider {
    pub const ID: &'static str = "pdf";
}

impl OperationProvider for PdfProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        let mut ops = Vec::new();
        if mode == OperationMode::Convert && files.all(is_supported_image) {
            ops.push(OperationDescriptor {
                id: "convert.image.pdf".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Convert,
                label: "PDF".into(),
                glyph: None,
                drop_text: "Convert to PDF".into(),
                drop_insert: "PDF".into(),
                progress_title: "Creating PDF".into(),
                order: 8,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Saved as PDF".into()),
            });
        }
        if mode == OperationMode::Tools && files.len() >= 2 && files.all(is_supported_image) {
            ops.push(OperationDescriptor {
                id: "tool.image.pdf-combine".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Combine to PDF".into(),
                glyph: None,
                drop_text: "Combine into one PDF".into(),
                drop_insert: "PDF".into(),
                progress_title: "Combining into PDF".into(),
                order: 145,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Combined into PDF".into()),
            });
        }
        if mode == OperationMode::Convert && files.all(is_pdf) {
            ops.push(OperationDescriptor {
                id: "convert.pdf.png".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Convert,
                label: "PNG".into(),
                glyph: None,
                drop_text: "Save pages as PNG".into(),
                drop_insert: "PNG".into(),
                progress_title: "Rendering PDF pages".into(),
                order: 1,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Saved PDF pages as PNG".into()),
            });
            ops.push(OperationDescriptor {
                id: "convert.pdf.jpg".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Convert,
                label: "JPG".into(),
                glyph: None,
                drop_text: "Save pages as JPG".into(),
                drop_insert: "JPG".into(),
                progress_title: "Rendering PDF pages".into(),
                order: 2,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Saved PDF pages as JPG".into()),
            });
            if files.len() >= 2 {
                ops.push(OperationDescriptor {
                    id: "convert.pdf.merge".into(),
                    provider_id: Self::ID.into(),
                    mode: OperationMode::Convert,
                    label: "Merge PDF".into(),
                    glyph: None,
                    drop_text: "Merge into one PDF".into(),
                    drop_insert: "Merge PDF".into(),
                    progress_title: "Merging PDFs".into(),
                    order: 3,
                    mirror_glyph: false,
                    group: None,
                    needs_input: false,
                    done_title: Some("Merged PDF".into()),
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
        match op.id.as_str() {
            "convert.image.pdf" => {
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let dir = ctx.output.directory_for(f);
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
                    match SafeOutput::write(&dir, stem, ".pdf", |tmp| {
                        images_to_pdf(&[f.clone()], tmp, ctx.jpeg_quality)
                    }) {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                    }
                }
            }
            "tool.image.pdf-combine" => {
                let Some(first) = files.first() else { return };
                let dir = ctx.output.directory_for(first);
                let stem = first.file_stem().and_then(|s| s.to_str()).unwrap_or("combined");
                match SafeOutput::write(&dir, &format!("{stem} combined"), ".pdf", |tmp| {
                    images_to_pdf(files.paths(), tmp, ctx.jpeg_quality)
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
            }
            "convert.pdf.merge" => {
                let Some(first) = files.first() else { return };
                let dir = ctx.output.directory_for(first);
                let stem = first.file_stem().and_then(|s| s.to_str()).unwrap_or("merged");
                match SafeOutput::write(&dir, &format!("{stem} merged"), ".pdf", |tmp| {
                    merge_pdfs(files.paths(), tmp)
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
            }
            "convert.pdf.png" | "convert.pdf.jpg" => {
                let is_png = op.id == "convert.pdf.png";
                let flag = if is_png { "-png" } else { "-jpeg" };
                let out_ext = if is_png { ".png" } else { ".jpg" };
                let fmt_label = if is_png { "PNG" } else { "JPG" };
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let dir = ctx.output.directory_for(f);
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("pages");
                    let staging = std::env::temp_dir().join(format!(
                        "od-pdf-render-{}-{}",
                        std::process::id(),
                        std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_nanos())
                            .unwrap_or(0)
                    ));
                    let _ = fs::create_dir_all(&staging);

                    let render_res = (|| -> io::Result<()> {
                        let prefix = staging.join("page");
                        if let Ok(status) = Command::new("pdftoppm")
                            .creation_flags(CREATE_NO_WINDOW)
                            .args([flag, "-r", "150"])
                            .arg(f)
                            .arg(&prefix)
                            .stdin(Stdio::null())
                            .status()
                        {
                            if status.success() {
                                return Ok(());
                            }
                        }
                        render_pdf_via_winrt(f, &staging, is_png)
                    })();

                    let res = match render_res {
                        Ok(()) => {
                            let mut pages: Vec<PathBuf> = fs::read_dir(&staging)
                                .into_iter()
                                .flatten()
                                .flatten()
                                .map(|e| e.path())
                                .filter(|p| p.is_file())
                                .collect();
                            pages.sort();
                            if pages.is_empty() {
                                Err(io::Error::new(
                                    io::ErrorKind::InvalidData,
                                    "PDF produced no rendered pages.",
                                ))
                            } else if pages.len() == 1 {
                                // Single-page PDF -> save directly as "<stem>.png" / "<stem>.jpg"
                                SafeOutput::write(&dir, stem, out_ext, |tmp| {
                                    fs::copy(&pages[0], tmp).map(|_| ())
                                })
                            } else {
                                // Multi-page PDF -> save as "<stem> (PNG)" / "<stem> (JPG)" folder
                                SafeOutput::write_folder(
                                    &dir,
                                    &format!("{stem} ({fmt_label})"),
                                    |out_dir| {
                                        for (idx, p) in pages.iter().enumerate() {
                                            let dst = out_dir
                                                .join(format!("Page {:02}{out_ext}", idx + 1));
                                            fs::copy(p, dst)?;
                                        }
                                        Ok(())
                                    },
                                )
                            }
                        }
                        Err(e) => Err(e),
                    };
                    let _ = fs::remove_dir_all(&staging);
                    match res {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, e.to_string())),
                    }
                }
            }
            _ => {}
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec!["PDF: images to PDF, combine images to PDF, PDF pages to PNG/JPG".to_string()]
    }
}

/// PDF manipulation tools (Merge, Split, Rotate, Compress / Under size) powered by `lopdf`.
pub struct PdfToolsProvider;

impl PdfToolsProvider {
    pub const ID: &'static str = "pdf.tools";
}

impl OperationProvider for PdfToolsProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if mode != OperationMode::Tools || !files.all(is_pdf) {
            return Vec::new();
        }
        let mut ops = Vec::new();
        if files.len() >= 2 {
            ops.push(OperationDescriptor {
                id: "tool.pdf.merge".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Merge PDF".into(),
                glyph: None,
                drop_text: "Merge into one PDF".into(),
                drop_insert: "Merge".into(),
                progress_title: "Merging PDFs".into(),
                order: 100,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Merged PDF".into()),
            });
        }

        let under_group = OperationGroup::new("pdf.under", "Compress");
        let compress_specs = [
            ("tool.pdf.compress", "Compress", 105),
            ("tool.pdf.compress.under.1mb", "Under 1 MB", 106),
            ("tool.pdf.compress.under.500kb", "Under 500 KB", 107),
            ("tool.pdf.compress.under.200kb", "Under 200 KB", 108),
            ("tool.pdf.compress.under.100kb", "Under 100 KB", 109),
            ("tool.pdf.compress.under.50kb", "Under 50 KB", 110),
        ];
        for (id, label, order) in compress_specs {
            ops.push(OperationDescriptor {
                id: id.into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: label.into(),
                glyph: None,
                drop_text: format!("Compress PDF ({label})"),
                drop_insert: label.into(),
                progress_title: "Compressing PDF".into(),
                order,
                mirror_glyph: false,
                group: Some(under_group.clone()),
                needs_input: false,
                done_title: Some("Compressed PDF".into()),
            });
        }

        ops.push(OperationDescriptor {
            id: "tool.pdf.split".into(),
            provider_id: Self::ID.into(),
            mode: OperationMode::Tools,
            label: "Split pages".into(),
            glyph: None,
            drop_text: "Split PDF into pages".into(),
            drop_insert: "Split".into(),
            progress_title: "Splitting PDF".into(),
            order: 111,
            mirror_glyph: false,
            group: None,
            needs_input: false,
            done_title: Some("Split PDF pages".into()),
        });

        let rot_group = OperationGroup::new("pdf.rotate", "Rotate");
        for (id, label, order) in [
            ("tool.pdf.rotate.right", "Rotate right", 120),
            ("tool.pdf.rotate.left", "Rotate left", 121),
            ("tool.pdf.rotate.180", "Rotate 180°", 122),
        ] {
            ops.push(OperationDescriptor {
                id: id.into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: label.into(),
                glyph: None,
                drop_text: label.into(),
                drop_insert: label.into(),
                progress_title: "Rotating PDF".into(),
                order,
                mirror_glyph: false,
                group: Some(rot_group.clone()),
                needs_input: false,
                done_title: Some("Rotated PDF".into()),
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
        match op.id.as_str() {
            "tool.pdf.merge" => {
                let Some(first) = files.first() else { return };
                let dir = ctx.output.directory_for(first);
                let stem = first.file_stem().and_then(|s| s.to_str()).unwrap_or("merged");
                match SafeOutput::write(&dir, &format!("{stem} merged"), ".pdf", |tmp| {
                    merge_pdfs(files.paths(), tmp)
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
            }
            "tool.pdf.split" => {
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let dir = ctx.output.directory_for(f);
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("split");
                    match SafeOutput::write_folder(&dir, &format!("{stem} pages"), |out_dir| {
                        split_pdf(f, out_dir)
                    }) {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                    }
                }
            }
            "tool.pdf.rotate.right" | "tool.pdf.rotate.left" | "tool.pdf.rotate.180" => {
                let delta = match op.id.as_str() {
                    "tool.pdf.rotate.right" => 90,
                    "tool.pdf.rotate.left" => 270,
                    _ => 180,
                };
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let dir = ctx.output.directory_for(f);
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("rotated");
                    match SafeOutput::write(&dir, &format!("{stem} rotated"), ".pdf", |tmp| {
                        rotate_pdf(f, tmp, delta)
                    }) {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                    }
                }
            }
            id if id.starts_with("tool.pdf.compress") => {
                let budget: Option<usize> = match id {
                    "tool.pdf.compress.under.1mb" => Some(1024 * 1024),
                    "tool.pdf.compress.under.500kb" => Some(500 * 1024),
                    "tool.pdf.compress.under.200kb" => Some(200 * 1024),
                    "tool.pdf.compress.under.100kb" => Some(100 * 1024),
                    "tool.pdf.compress.under.50kb" => Some(50 * 1024),
                    _ => None,
                };
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let dir = ctx.output.directory_for(f);
                    let stem = f.file_stem().and_then(|s| s.to_str()).unwrap_or("compressed");
                    match SafeOutput::write(&dir, &format!("{stem} compressed"), ".pdf", |tmp| {
                        compress_pdf(f, tmp, budget)
                    }) {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                    }
                }
            }
            _ => {}
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec!["PDF tools: merge, split pages, rotate, compress (and under 1 MB … 50 KB)".to_string()]
    }
}

fn rotate_pdf(input: &Path, output: &Path, delta_deg: i64) -> io::Result<()> {
    let mut doc = Document::load(input).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let page_ids: Vec<ObjectId> = doc.get_pages().values().copied().collect();
    for id in page_ids {
        if let Ok(Object::Dictionary(ref mut dict)) = doc.get_object_mut(id) {
            let current = dict
                .get(b"Rotate")
                .ok()
                .and_then(|o| o.as_i64().ok())
                .unwrap_or(0);
            let next = (current + delta_deg).rem_euclid(360);
            dict.set("Rotate", next);
        }
    }
    doc.save(output)
        .map(|_| ())
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
}

fn split_pdf(input: &Path, out_dir: &Path) -> io::Result<()> {
    let doc = Document::load(input).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let total = doc.get_pages().len();
    for page_num in 1..=total {
        let mut single = doc.clone();
        let to_delete: Vec<u32> = (1..=total as u32).filter(|&p| p != page_num as u32).collect();
        if !to_delete.is_empty() {
            single.delete_pages(&to_delete);
        }
        single.prune_objects();
        let target = out_dir.join(format!("page-{page_num:03}.pdf"));
        single
            .save(&target)
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    }
    Ok(())
}

/// Resolves inherited PDF page attributes (`/Resources`, `/MediaBox`, `/CropBox`, `/Rotate`)
/// by walking up the `/Parent` `/Pages` tree so reparented pages never lose fonts or dimensions.
fn flatten_inherited_page_attrs(doc: &Document, page_id: ObjectId, page_obj: &mut Object) {
    let Object::Dictionary(ref mut page_dict) = page_obj else {
        return;
    };
    const INHERITABLE: [&[u8]; 4] = [b"Resources", b"MediaBox", b"CropBox", b"Rotate"];
    let mut cur_parent = page_dict
        .get(b"Parent")
        .ok()
        .and_then(|o| o.as_reference().ok());
    let mut depth = 0usize;
    while let Some(pid) = cur_parent {
        if depth > 32 || pid == page_id {
            break;
        }
        depth += 1;
        let Ok(Object::Dictionary(parent_dict)) = doc.get_object(pid) else {
            break;
        };
        for key in INHERITABLE {
            if !page_dict.has(key) {
                if let Ok(val) = parent_dict.get(key) {
                    page_dict.set(key, val.clone());
                }
            }
        }
        cur_parent = parent_dict
            .get(b"Parent")
            .ok()
            .and_then(|o| o.as_reference().ok());
    }
}

pub fn merge_pdfs(inputs: &[PathBuf], output: &Path) -> io::Result<()> {
    let mut max_id = 1u32;
    let mut ordered_pages: Vec<(ObjectId, Object)> = Vec::new();
    let mut documents_objects: BTreeMap<ObjectId, Object> = BTreeMap::new();
    let mut document = Document::with_version("1.5");

    for path in inputs {
        let mut doc = Document::load(path)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        doc.renumber_objects_with(max_id);
        max_id = doc.max_id + 1;

        // `doc.get_pages()` is a BTreeMap keyed by 1-based page number, so iterating preserves exact page order!
        for (_, object_id) in doc.get_pages() {
            if let Ok(obj) = doc.get_object(object_id) {
                let mut cloned = obj.clone();
                flatten_inherited_page_attrs(&doc, object_id, &mut cloned);
                ordered_pages.push((object_id, cloned));
            }
        }
        documents_objects.extend(doc.objects);
    }

    if ordered_pages.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Selected PDF files contain no mergeable pages.",
        ));
    }

    let pages_id = (max_id, 0);
    max_id += 1;
    let catalog_id = (max_id, 0);

    let mut kids = Vec::with_capacity(ordered_pages.len());
    for (page_id, mut page_obj) in ordered_pages {
        if let Object::Dictionary(ref mut d) = page_obj {
            d.set("Parent", pages_id);
        }
        documents_objects.insert(page_id, page_obj);
        kids.push(Object::Reference(page_id));
    }

    for (id, obj) in documents_objects {
        document.objects.insert(id, obj);
    }

    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids.clone(),
            "Count" => kids.len() as i64,
        }),
    );
    document.objects.insert(
        catalog_id,
        Object::Dictionary(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        }),
    );
    document.trailer.set("Root", catalog_id);
    document.max_id = catalog_id.0;
    document.prune_objects();
    document.compress();
    document
        .save(output)
        .map(|_| ())
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
}

fn compress_pdf(input: &Path, output: &Path, budget_bytes: Option<usize>) -> io::Result<()> {
    let mut doc = Document::load(input).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;

    // Collect embedded JPEG XObject streams and recompress them
    let img_ids: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter_map(|(&id, obj)| {
            let Object::Stream(stream) = obj else { return None };
            let is_img = stream
                .dict
                .get(b"Subtype")
                .ok()
                .and_then(|o| o.as_name_str().ok())
                == Some("Image");
            let is_dct = stream
                .dict
                .get(b"Filter")
                .ok()
                .and_then(|o| o.as_name_str().ok())
                == Some("DCTDecode");
            if is_img && is_dct { Some(id) } else { None }
        })
        .collect();

    let per_image_budget = budget_bytes
        .map(|b| (b.saturating_mul(85) / 100) / img_ids.len().max(1))
        .unwrap_or(usize::MAX);

    for id in img_ids {
        if let Ok(Object::Stream(ref mut stream)) = doc.get_object_mut(id) {
            if let Ok(img) = image::load_from_memory(&stream.content) {
                let resized = if img.width().max(img.height()) > 1600 {
                    img.resize(1600, 1600, image::imageops::FilterType::Lanczos3)
                } else {
                    img
                };
                let reencoded = if per_image_budget < usize::MAX {
                    compress_image_to_budget(&resized, per_image_budget.max(8 * 1024))
                } else {
                    save_jpeg_bytes(&resized, 65)
                };
                if let Ok(new_bytes) = reencoded {
                    if new_bytes.len() < stream.content.len() {
                        stream.dict.set("Width", resized.width() as i64);
                        stream.dict.set("Height", resized.height() as i64);
                        stream.dict.set("Length", new_bytes.len() as i64);
                        stream.content = new_bytes;
                    }
                }
            }
        }
    }

    doc.prune_objects();
    doc.compress();
    doc.save(output)
        .map(|_| ())
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;

    // If compressed output is somehow larger and no strict budget was asked, keep original copy
    if budget_bytes.is_none() {
        let orig_len = fs::metadata(input).map(|m| m.len()).unwrap_or(u64::MAX);
        let new_len = fs::metadata(output).map(|m| m.len()).unwrap_or(u64::MAX);
        if new_len > orig_len {
            let _ = fs::copy(input, output);
        }
    }
    Ok(())
}

/// Renders every page of a PDF using Windows 10/11 built-in `Windows.Data.Pdf.PdfDocument`.
fn render_pdf_via_winrt(pdf_path: &Path, out_dir: &Path, as_png: bool) -> io::Result<()> {
    let ext = if as_png { "png" } else { "jpg" };
    let fmt = if as_png { "Png" } else { "Jpeg" };
    let clean_pdf = clean_abs_win_path(pdf_path);
    let clean_out = clean_abs_win_path(out_dir);
    let script = format!(
        r#"$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Runtime.WindowsRuntime
Add-Type -AssemblyName System.Drawing
$null = [Windows.Storage.StorageFile, Windows.Storage, ContentType=WindowsRuntime]
$null = [Windows.Data.Pdf.PdfDocument, Windows.Data.Pdf, ContentType=WindowsRuntime]
$null = [Windows.Data.Pdf.PdfPageRenderOptions, Windows.Data.Pdf, ContentType=WindowsRuntime]
$null = [Windows.Storage.Streams.InMemoryRandomAccessStream, Windows.Storage.Streams, ContentType=WindowsRuntime]
$asTaskGeneric = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation`1' }})[0]
$asTaskAction = ([System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object {{ $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncAction' }})[0]
function AwaitOp($op, $t) {{ $m = $asTaskGeneric.MakeGenericMethod($t); $task = $m.Invoke($null, @($op)); $task.Wait(); return $task.Result }}
function AwaitAct($act) {{ $task = $asTaskAction.Invoke($null, @($act)); $task.Wait() }}
$pdfPath = $env:AETHERDROP_IN
$outDir = $env:AETHERDROP_OUT
$file = AwaitOp ([Windows.Storage.StorageFile]::GetFileFromPathAsync($pdfPath)) ([Windows.Storage.StorageFile])
$doc = AwaitOp ([Windows.Data.Pdf.PdfDocument]::LoadFromFileAsync($file)) ([Windows.Data.Pdf.PdfDocument])
for ($i = 0; $i -lt $doc.PageCount; $i++) {{
    $page = $doc.GetPage($i)
    $stream = New-Object Windows.Storage.Streams.InMemoryRandomAccessStream
    $opts = New-Object Windows.Data.Pdf.PdfPageRenderOptions
    $opts.DestinationWidth = [uint32]([Math]::Min(4000, [Math]::Max(1, [Math]::Round($page.Size.Width * 2))))
    AwaitAct ($page.RenderToStreamAsync($stream, $opts))
    $netStream = [System.IO.WindowsRuntimeStreamExtensions]::AsStreamForRead($stream)
    $bmp = [System.Drawing.Image]::FromStream($netStream)
    $outPath = Join-Path $outDir ("page-{{0:D3}}.{ext}" -f ($i + 1))
    $bmp.Save($outPath, [System.Drawing.Imaging.ImageFormat]::{fmt})
    $bmp.Dispose(); $netStream.Dispose(); $stream.Dispose(); $page.Dispose()
}}"#
    );
    let output = run_powershell_script(
        &script,
        &[
            ("AETHERDROP_IN", clean_pdf.as_os_str()),
            ("AETHERDROP_OUT", clean_out.as_os_str()),
        ],
    )?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(io::Error::new(
            io::ErrorKind::Other,
            format!("PDF page rendering failed: {}", err.trim()),
        ));
    }
    Ok(())
}
