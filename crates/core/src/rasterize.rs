use std::path::Path;

use jpeg_encoder::{ColorType as JpegColorType, Encoder as JpegEncoder};
use lopdf::content::{Content, Operation};
use lopdf::{Document, Object, SaveOptions, Stream, dictionary};
use rayon::prelude::*;

use crate::{
    CancelToken, CompressionError, CompressionResult, CompressionStage, ProgressUpdate,
    validate_output, write_atomic,
};

/// A single rendered PDF page ready to be JPEG-encoded and assembled into a rasterized PDF.
pub struct RenderedPage {
    pub width_pt: f32,
    pub height_pt: f32,
    pub width_px: u32,
    pub height_px: u32,
    /// Interleaved RGBA8 pixels rendered against an opaque white background.
    pub rgba_pixels: Vec<u8>,
}

/// Encodes rendered PDF pages into JPEGs in parallel, builds a compact PDF 1.5 with
/// object streams, validates page count, and applies the F-11 fallback if not smaller.
pub fn build_rasterized_pdf<F>(
    input_path: &Path,
    output_path: &Path,
    pages: Vec<RenderedPage>,
    jpeg_quality: u8,
    mut base_warnings: Vec<String>,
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
    let page_count = pages.len() as u32;

    on_progress(ProgressUpdate {
        stage: CompressionStage::Images,
        fraction: 0.72,
        message: format!("Mengompres {} halaman raster (JPEG Q{jpeg_quality})...", page_count),
    });

    let encoded_pages: Result<Vec<(f32, f32, u32, u32, Vec<u8>)>, CompressionError> = pages
        .into_par_iter()
        .map(|page| {
            if cancel.is_cancelled() {
                return Err(CompressionError::Cancelled);
            }
            let w = u16::try_from(page.width_px).map_err(|_| {
                CompressionError::Image(format!("Page width {} exceeds JPEG limit", page.width_px))
            })?;
            let h = u16::try_from(page.height_px).map_err(|_| {
                CompressionError::Image(format!(
                    "Page height {} exceeds JPEG limit",
                    page.height_px
                ))
            })?;

            let mut jpeg_bytes = Vec::new();
            let mut encoder = JpegEncoder::new(&mut jpeg_bytes, jpeg_quality);
            encoder.set_optimized_huffman_tables(true);
            encoder
                .encode(&page.rgba_pixels, w, h, JpegColorType::Rgba)
                .map_err(|e| CompressionError::Image(e.to_string()))?;

            Ok((
                page.width_pt,
                page.height_pt,
                page.width_px,
                page.height_px,
                jpeg_bytes,
            ))
        })
        .collect();

    let encoded_pages = encoded_pages?;
    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    on_progress(ProgressUpdate {
        stage: CompressionStage::Structure,
        fraction: 0.85,
        message: "Menyusun dokumen PDF raster...".to_string(),
    });

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let mut kids = Vec::with_capacity(encoded_pages.len());

    for (w_pt, h_pt, w_px, h_px, jpeg_bytes) in encoded_pages {
        let img_id = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject",
                "Subtype" => "Image",
                "Width" => w_px as i64,
                "Height" => h_px as i64,
                "ColorSpace" => "DeviceRGB",
                "BitsPerComponent" => 8,
                "Filter" => "DCTDecode",
            },
            jpeg_bytes,
        ));

        let content = Content {
            operations: vec![
                Operation::new("q", vec![]),
                Operation::new(
                    "cm",
                    vec![w_pt.into(), 0.into(), 0.into(), h_pt.into(), 0.into(), 0.into()],
                ),
                Operation::new("Do", vec!["Im0".into()]),
                Operation::new("Q", vec![]),
            ],
        };
        let mut content_stream = Stream::new(dictionary! {}, content.encode()?);
        let _ = content_stream.compress();
        let content_id = doc.add_object(content_stream);

        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), w_pt.into(), h_pt.into()],
            "Contents" => content_id,
            "Resources" => dictionary! {
                "XObject" => dictionary! {
                    "Im0" => img_id,
                },
            },
        });
        kids.push(page_id.into());
    }

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => kids,
            "Count" => page_count as i64,
        }),
    );

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);

    let options = SaveOptions::builder()
        .use_object_streams(true)
        .use_xref_streams(true)
        .compression_level(9)
        .build();
    let mut output_bytes = Vec::new();
    doc.save_with_options(&mut output_bytes, options)?;

    on_progress(ProgressUpdate {
        stage: CompressionStage::Validating,
        fraction: 0.94,
        message: "Memvalidasi file hasil...".to_string(),
    });

    validate_output(&output_bytes, page_count)?;

    if let Some(parent) = output_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let candidate_size = output_bytes.len() as u64;
    let (final_size, used_original_fallback) = if candidate_size >= original_size {
        std::fs::copy(input_path, output_path)?;
        base_warnings.push(
            "Hasil kompresi tidak lebih kecil dari file asli; file asli dipertahankan."
                .to_string(),
        );
        (original_size, true)
    } else {
        write_atomic(output_path, &output_bytes)?;
        (candidate_size, false)
    };

    base_warnings.push(
        "Mode rasterisasi aktif: seluruh halaman diubah menjadi gambar (teks tidak dapat diseleksi/dicari)."
            .to_string(),
    );

    on_progress(ProgressUpdate {
        stage: CompressionStage::Done,
        fraction: 1.0,
        message: "Selesai".to_string(),
    });

    Ok(CompressionResult {
        original_size,
        compressed_size: final_size,
        used_original_fallback,
        page_count,
        images_found: page_count as usize,
        images_reencoded: page_count as usize,
        images_downsampled: page_count as usize,
        images_skipped: 0,
        deduplicated_streams: 0,
        warnings: base_warnings,
    })
}
