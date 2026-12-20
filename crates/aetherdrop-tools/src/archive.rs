use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use aetherdrop_core::{
    CancellationToken, FileOutcome, FileSet, OperationContext, OperationDescriptor, OperationMode,
    OperationProvider, PlainError, SafeOutput, WebLink,
};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

pub struct ArchiveProvider;

impl ArchiveProvider {
    pub const ID: &'static str = "archive";

    fn is_archive(path: &Path) -> bool {
        if !path.is_file() {
            return false;
        }
        let lower = path.to_string_lossy().to_lowercase();
        lower.ends_with(".zip")
            || lower.ends_with(".tar")
            || lower.ends_with(".tar.gz")
            || lower.ends_with(".tgz")
            || lower.ends_with(".gz")
    }
}

impl OperationProvider for ArchiveProvider {
    fn id(&self) -> &str {
        Self::ID
    }

    fn get_operations(&self, files: &FileSet, mode: OperationMode) -> Vec<OperationDescriptor> {
        if files.is_empty() || files.any(WebLink::is_temp_shortcut) {
            return Vec::new();
        }
        let mut ops = Vec::new();
        if mode == OperationMode::Actions {
            ops.push(OperationDescriptor {
                id: "action.zip".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Actions,
                label: "Zip".into(),
                glyph: None,
                drop_text: "Compress to ZIP".into(),
                drop_insert: "ZIP".into(),
                progress_title: "Creating ZIP archive".into(),
                order: 235,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Created ZIP archive".into()),
            });
        }
        if mode == OperationMode::Tools && files.all(Self::is_archive) {
            ops.push(OperationDescriptor {
                id: "tool.archive.extract".into(),
                provider_id: Self::ID.into(),
                mode: OperationMode::Tools,
                label: "Extract".into(),
                glyph: None,
                drop_text: "Extract archive".into(),
                drop_insert: "Extract".into(),
                progress_title: "Extracting archive".into(),
                order: 100,
                mirror_glyph: false,
                group: None,
                needs_input: false,
                done_title: Some("Extracted archive".into()),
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
            "action.zip" => {
                let Some(first) = files.first() else { return };
                let dir = ctx.output.directory_for(first);
                let stem = if files.len() == 1 {
                    first
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("archive")
                        .to_string()
                } else {
                    "Archive".to_string()
                };
                match SafeOutput::write(&dir, &stem, ".zip", |tmp| create_zip(files.paths(), tmp)) {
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
            "tool.archive.extract" => {
                for f in files.iter() {
                    if cancel.is_canceled() {
                        report(FileOutcome::canceled(f));
                        continue;
                    }
                    let dir = ctx.output.directory_for(f);
                    let stem = strip_archive_ext(f);
                    let lower = f.to_string_lossy().to_lowercase();
                    let res = if lower.ends_with(".zip") {
                        SafeOutput::write_folder(&dir, &stem, |out_dir| extract_zip(f, out_dir))
                    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
                        SafeOutput::write_folder(&dir, &stem, |out_dir| extract_tar_gz(f, out_dir))
                    } else if lower.ends_with(".tar") {
                        SafeOutput::write_folder(&dir, &stem, |out_dir| extract_tar(f, out_dir))
                    } else {
                        SafeOutput::write(&dir, &stem, "", |tmp| extract_gz(f, tmp))
                    };
                    match res {
                        Ok(out) => report(FileOutcome::succeeded(f, Some(out))),
                        Err(e) => report(FileOutcome::failed(f, PlainError::for_message(&e.to_string()))),
                    }
                }
            }
            _ => {}
        }
    }

    fn describe_capabilities(&self) -> Vec<String> {
        vec!["Archives: create ZIP, extract ZIP, TAR, TAR.GZ, GZ (with zip-slip protection)".to_string()]
    }
}

fn strip_archive_ext(path: &Path) -> String {
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("extracted");
    let lower = name.to_lowercase();
    for suffix in [".tar.gz", ".tgz", ".zip", ".tar", ".gz"] {
        if lower.ends_with(suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_string();
        }
    }
    name.to_string()
}

fn create_zip(paths: &[PathBuf], output: &Path) -> io::Result<()> {
    let file = File::create(output)?;
    let mut zip = ZipWriter::new(file);
    let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for path in paths {
        if path.is_file() {
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("file");
            zip.start_file(name, opts)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            let mut src = File::open(path)?;
            io::copy(&mut src, &mut zip)?;
        } else if path.is_dir() {
            let root_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("folder");
            add_dir_to_zip(&mut zip, path, Path::new(root_name), opts)?;
        }
    }
    zip.finish()
        .map(|_| ())
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))
}

fn add_dir_to_zip<W: Write + io::Seek>(
    zip: &mut ZipWriter<W>,
    dir: &Path,
    prefix: &Path,
    opts: SimpleFileOptions,
) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = prefix.join(entry.file_name());
        if path.is_dir() {
            add_dir_to_zip(zip, &path, &rel, opts)?;
        } else if path.is_file() {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            zip.start_file(rel_str, opts)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
            let mut src = File::open(&path)?;
            io::copy(&mut src, zip)?;
        }
    }
    Ok(())
}

/// Validates that an archive entry path does not escape `dest` (zip-slip protection).
fn safe_join(dest: &Path, entry_path: &Path) -> io::Result<PathBuf> {
    let mut out = dest.to_path_buf();
    for comp in entry_path.components() {
        match comp {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Archive contains an unsafe path outside the destination folder.",
                ));
            }
        }
    }
    Ok(out)
}

fn extract_zip(archive_path: &Path, dest: &Path) -> io::Result<()> {
    let file = File::open(archive_path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Unsafe zip entry path"));
        };
        let target = safe_join(dest, &enclosed)?;
        if entry.is_dir() {
            fs::create_dir_all(&target)?;
        } else {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&target)?;
            io::copy(&mut entry, &mut out)?;
        }
    }
    Ok(())
}

fn extract_tar(archive_path: &Path, dest: &Path) -> io::Result<()> {
    let file = File::open(archive_path)?;
    unpack_tar_reader(file, dest)
}

fn extract_tar_gz(archive_path: &Path, dest: &Path) -> io::Result<()> {
    let file = File::open(archive_path)?;
    let gz = GzDecoder::new(file);
    unpack_tar_reader(gz, dest)
}

fn unpack_tar_reader<R: Read>(reader: R, dest: &Path) -> io::Result<()> {
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let target = safe_join(dest, &path)?;
        if entry.header().entry_type().is_dir() {
            fs::create_dir_all(&target)?;
        } else if entry.header().entry_type().is_file() {
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            let mut out = File::create(&target)?;
            io::copy(&mut entry, &mut out)?;
        }
    }
    Ok(())
}

fn extract_gz(archive_path: &Path, dest_file: &Path) -> io::Result<()> {
    let file = File::open(archive_path)?;
    let mut gz = GzDecoder::new(file);
    let mut out = File::create(dest_file)?;
    io::copy(&mut gz, &mut out)?;
    Ok(())
}
