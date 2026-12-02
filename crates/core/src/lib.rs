pub mod archive;
pub mod error;
pub mod image_codec;
pub mod inventory;
pub mod params;
pub mod rasterize;
pub mod stream_opt;
pub mod struct_opt;

use std::fs::File;
use std::io::Write;
use std::path::Path;

pub use archive::{ZipEntry, export_zip};
pub use error::CompressionError;
pub use inventory::inspect_pdf;
pub use params::{
    CancelToken, CompressionMode, CompressionOptions, CompressionResult, CompressionStage, PdfInfo,
    ProgressUpdate, QualityParams, raster_slider_to_params, slider_to_params,
};
pub use rasterize::{RenderedPage, build_rasterized_pdf};

/// Compresses a PDF file at `input_path` and writes the result to `output_path`.
///
/// Never overwrites `input_path` even if `output_path` is misconfigured by the caller.
/// If the compressed output is larger than or equal to the original file (F-11),
/// copies the original file to `output_path` and sets `used_original_fallback = true`.
pub fn compress_pdf<F>(
    input_path: &Path,
    output_path: &Path,
    options: &CompressionOptions,
    cancel: &CancelToken,
    mut on_progress: F,
) -> Result<CompressionResult, CompressionError>
where
    F: FnMut(ProgressUpdate),
{
    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    if let (Ok(canon_in), Ok(canon_out)) = (input_path.canonicalize(), output_path.canonicalize())
        && canon_in == canon_out
    {
        return Err(CompressionError::ValidationFailed(
            "Output path cannot be the same as input path".to_string(),
        ));
    }

    let original_size = std::fs::metadata(input_path)?.len();

    on_progress(ProgressUpdate {
        stage: CompressionStage::Loading,
        fraction: 0.05,
        message: "Membaca struktur PDF...".to_string(),
    });

    let mut doc = inventory::load_document(input_path, options.password.as_deref())?;
    let original_pages = doc.get_pages().len() as u32;

    let mut warnings = Vec::new();
    if inventory::detect_digital_signature(&doc) {
        warnings.push(
            "PDF memiliki tanda tangan digital; tanda tangan pada file hasil tidak lagi valid."
                .to_string(),
        );
    }
    if inventory::detect_restricted_permissions(&doc) {
        warnings.push(
            "PDF memiliki enkripsi/izin terbatas asal; pembatasan asal tidak dipertahankan pada file hasil."
                .to_string(),
        );
    }
    if inventory::detect_pdfa(&doc) {
        warnings.push(
            "PDF berformat PDF/A; kepatuhan standar PDF/A mungkin berubah setelah kompresi."
                .to_string(),
        );
    }

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    on_progress(ProgressUpdate {
        stage: CompressionStage::Inventory,
        fraction: 0.20,
        message: "Menginventaris objek dan resolusi efektif gambar...".to_string(),
    });

    let usages = inventory::collect_image_usages(&doc);

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    let quality_params = slider_to_params(options.level);
    on_progress(ProgressUpdate {
        stage: CompressionStage::Images,
        fraction: 0.35,
        message: format!(
            "Mengoptimalkan gambar (target {:.0} DPI, JPEG Q{})...",
            quality_params.target_dpi, quality_params.jpeg_quality
        ),
    });

    let image_stats = image_codec::optimize_images(
        &mut doc,
        &usages,
        quality_params,
        options.use_zopfli,
        cancel,
    )?;

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    on_progress(ProgressUpdate {
        stage: CompressionStage::Streams,
        fraction: 0.65,
        message: "Mengompres ulang stream konten dan font...".to_string(),
    });

    let _stream_updates = stream_opt::optimize_streams(&mut doc, options.use_zopfli, cancel)?;

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    on_progress(ProgressUpdate {
        stage: CompressionStage::Structure,
        fraction: 0.80,
        message: "Mengoptimalkan struktur dan object streams...".to_string(),
    });

    let (output_bytes, deduplicated_streams) = struct_opt::optimize_structure_and_save(&mut doc)?;

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    on_progress(ProgressUpdate {
        stage: CompressionStage::Validating,
        fraction: 0.92,
        message: "Memvalidasi file hasil...".to_string(),
    });

    validate_output(&output_bytes, original_pages)?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let candidate_size = output_bytes.len() as u64;
    let (final_size, used_original_fallback) = if candidate_size >= original_size {
        std::fs::copy(input_path, output_path)?;
        warnings.push(
            "Hasil kompresi tidak lebih kecil dari file asli; file asli dipertahankan."
                .to_string(),
        );
        (original_size, true)
    } else {
        write_atomic(output_path, &output_bytes)?;
        (candidate_size, false)
    };

    on_progress(ProgressUpdate {
        stage: CompressionStage::Done,
        fraction: 1.0,
        message: "Selesai".to_string(),
    });

    Ok(CompressionResult {
        original_size,
        compressed_size: final_size,
        used_original_fallback,
        page_count: original_pages,
        images_found: image_stats.images_found,
        images_reencoded: image_stats.images_reencoded,
        images_downsampled: image_stats.images_downsampled,
        images_skipped: image_stats.images_skipped,
        deduplicated_streams,
        warnings,
    })
}

pub(crate) fn validate_output(bytes: &[u8], expected_pages: u32) -> Result<(), CompressionError> {
    let reloaded = lopdf::Document::load_mem(bytes)
        .map_err(|e| CompressionError::ValidationFailed(format!("Gagal membuka ulang PDF: {e}")))?;

    let actual_pages = reloaded.get_pages().len() as u32;
    if actual_pages != expected_pages {
        return Err(CompressionError::ValidationFailed(format!(
            "Jumlah halaman berubah ({expected_pages} -> {actual_pages})"
        )));
    }

    reloaded.catalog().map_err(|e| {
        CompressionError::ValidationFailed(format!("Catalog PDF hasil tidak valid: {e}"))
    })?;

    Ok(())
}

pub(crate) fn write_atomic(output_path: &Path, bytes: &[u8]) -> Result<(), CompressionError> {
    let parent = output_path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = output_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("output.pdf");
    let tmp_path = parent.join(format!(".{file_name}.tmp"));

    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }

    if output_path.exists() {
        std::fs::remove_file(output_path)?;
    }
    std::fs::rename(&tmp_path, output_path)?;
    Ok(())
}
