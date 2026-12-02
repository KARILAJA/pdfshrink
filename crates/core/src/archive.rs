use std::collections::HashSet;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use zip::CompressionMethod;
use zip::write::SimpleFileOptions;

use crate::CompressionError;

/// A single item to include in an exported ZIP archive.
#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub source_path: PathBuf,
    pub archive_name: String,
}

/// Packages all listed files into a single DEFLATE-compressed ZIP archive.
pub fn export_zip(entries: &[ZipEntry], output_zip: &Path) -> Result<(), CompressionError> {
    if let Some(parent) = output_zip.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let file = File::create(output_zip)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    let mut used_names = HashSet::new();
    let mut buffer = Vec::new();

    for entry in entries {
        let unique_name = deduplicate_archive_name(&entry.archive_name, &mut used_names);
        zip.start_file(unique_name, options)?;

        buffer.clear();
        let mut src = File::open(&entry.source_path)?;
        src.read_to_end(&mut buffer)?;
        zip.write_all(&buffer)?;
    }

    zip.finish()?;
    Ok(())
}

fn deduplicate_archive_name(desired: &str, used: &mut HashSet<String>) -> String {
    let base_name = Path::new(desired)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("compressed.pdf");

    if used.insert(base_name.to_string()) {
        return base_name.to_string();
    }

    let path = Path::new(base_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("compressed");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("pdf");

    let mut counter = 2usize;
    loop {
        let candidate = format!("{stem}_{counter}.{ext}");
        if used.insert(candidate.clone()) {
            return candidate;
        }
        counter += 1;
    }
}
