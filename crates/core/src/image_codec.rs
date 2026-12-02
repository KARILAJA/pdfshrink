use std::collections::{HashMap, HashSet};
use std::io::Write;

use fast_image_resize::images::{Image as ResizeImage, ImageRef as ResizeImageRef};
use fast_image_resize::{FilterType, PixelType, ResizeAlg, ResizeOptions, Resizer};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use image::ImageFormat;
use jpeg_encoder::{ColorType as JpegColorType, Encoder as JpegEncoder};
use lopdf::{Dictionary, Document, Object, ObjectId, Stream};
use rayon::prelude::*;

use crate::inventory::ImageUsage;
use crate::{CancelToken, CompressionError, QualityParams};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PixelLayout {
    Mono1Bit,
    Gray8,
    Rgb8,
    Cmyk8,
}

impl PixelLayout {
    fn channels(self) -> usize {
        match self {
            Self::Mono1Bit | Self::Gray8 => 1,
            Self::Rgb8 => 3,
            Self::Cmyk8 => 4,
        }
    }
}

#[derive(Debug, Clone)]
struct ImageJob {
    id: ObjectId,
    stream: Stream,
    layout: PixelLayout,
    has_explicit_colorspace: bool,
    jbig2_globals: Option<Vec<u8>>,
    effective_dpi: Option<f64>,
    smask_id: Option<ObjectId>,
}

struct ImageOutcome {
    id: ObjectId,
    new_content: Vec<u8>,
    new_filter: &'static [u8],
    new_width: u32,
    new_height: u32,
    new_bpc: i64,
    set_colorspace: Option<&'static [u8]>,
    downsampled: bool,
    smask_resize: Option<(ObjectId, u32, u32)>,
}

#[derive(Debug, Default)]
pub struct ImagePassStats {
    pub images_found: usize,
    pub images_reencoded: usize,
    pub images_downsampled: usize,
    pub images_skipped: usize,
}

/// Decodes, downsamples (never upscaling), and re-encodes eligible Image XObjects in parallel.
pub fn optimize_images(
    doc: &mut Document,
    usages: &HashMap<ObjectId, ImageUsage>,
    params: QualityParams,
    use_zopfli: bool,
    cancel: &CancelToken,
) -> Result<ImagePassStats, CompressionError> {
    let mut smask_ids = HashSet::new();
    for obj in doc.objects.values() {
        if let Ok(stream) = obj.as_stream()
            && stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")
            && let Ok(smask_id) = stream.dict.get(b"SMask").and_then(Object::as_reference)
        {
            smask_ids.insert(smask_id);
        }
    }

    let mut jobs = Vec::new();
    let mut total_images = 0usize;
    let mut skipped_initial = 0usize;

    for (&id, obj) in &doc.objects {
        let Ok(stream) = obj.as_stream() else {
            continue;
        };
        if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() != Some(b"Image") {
            continue;
        }
        // SMask streams are handled alongside their parent image (or left lossless).
        if smask_ids.contains(&id) {
            continue;
        }
        total_images += 1;

        match prepare_job(doc, id, stream, usages.get(&id)) {
            Some(job) => jobs.push(job),
            None => skipped_initial += 1,
        }
    }

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    let outcomes: Vec<Option<ImageOutcome>> = jobs
        .par_iter()
        .map(|job| {
            if cancel.is_cancelled() {
                return None;
            }
            process_image_job(job, params, use_zopfli)
        })
        .collect();

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    let mut stats = ImagePassStats {
        images_found: total_images,
        images_skipped: skipped_initial,
        ..Default::default()
    };

    let mut smask_tasks: Vec<(ObjectId, u32, u32)> = Vec::new();

    for outcome_opt in outcomes {
        let Some(outcome) = outcome_opt else {
            stats.images_skipped += 1;
            continue;
        };

        if let Some(Object::Stream(stream)) = doc.objects.get_mut(&outcome.id) {
            stream.dict.set("Filter", Object::Name(outcome.new_filter.to_vec()));
            stream.dict.set("Width", outcome.new_width as i64);
            stream.dict.set("Height", outcome.new_height as i64);
            stream.dict.set("BitsPerComponent", outcome.new_bpc);
            stream.dict.remove(b"DecodeParms");
            if let Some(cs) = outcome.set_colorspace {
                stream.dict.set("ColorSpace", Object::Name(cs.to_vec()));
            }
            stream.set_content(outcome.new_content);

            stats.images_reencoded += 1;
            if outcome.downsampled {
                stats.images_downsampled += 1;
            }
            if let Some(sm) = outcome.smask_resize {
                smask_tasks.push(sm);
            }
        }
    }

    // Keep SMask dimensions synchronized whenever a parent image was downsampled.
    for (smask_id, target_w, target_h) in smask_tasks {
        resize_smask_stream(doc, smask_id, target_w, target_h, use_zopfli);
    }

    Ok(stats)
}

fn prepare_job(
    doc: &Document,
    id: ObjectId,
    stream: &Stream,
    usage: Option<&ImageUsage>,
) -> Option<ImageJob> {
    // Do not alter stencil masks or images with custom Decode mapping or explicit Mask arrays.
    if stream
        .dict
        .get(b"ImageMask")
        .and_then(Object::as_bool)
        .unwrap_or(false)
    {
        return None;
    }
    if stream.dict.get(b"Mask").is_ok() {
        return None;
    }
    if has_non_default_decode(&stream.dict) {
        return None;
    }

    let width = stream.dict.get(b"Width").and_then(Object::as_i64).ok()?;
    let height = stream.dict.get(b"Height").and_then(Object::as_i64).ok()?;
    if width <= 0 || height <= 0 {
        return None;
    }

    let bpc = stream
        .dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(8);

    let (layout, has_explicit_colorspace) = resolve_layout(doc, &stream.dict, bpc)?;

    // Skip DCTDecode CMYK because `image` converts CMYK JPEG to RGB8.
    let filters = stream.filters().unwrap_or_default();
    if filters == [b"DCTDecode"] && layout == PixelLayout::Cmyk8 {
        return None;
    }

    let jbig2_globals = extract_jbig2_globals(doc, &stream.dict);
    let smask_id = stream.dict.get(b"SMask").and_then(Object::as_reference).ok();

    Some(ImageJob {
        id,
        stream: stream.clone(),
        layout,
        has_explicit_colorspace,
        jbig2_globals,
        effective_dpi: usage.and_then(|u| u.min_effective_dpi),
        smask_id,
    })
}

fn has_non_default_decode(dict: &Dictionary) -> bool {
    let Ok(arr) = dict.get(b"Decode").and_then(Object::as_array) else {
        return false;
    };
    for (idx, obj) in arr.iter().enumerate() {
        let val = match obj {
            Object::Integer(v) => *v as f64,
            Object::Real(v) => f64::from(*v),
            _ => return true,
        };
        let expected = if idx % 2 == 0 { 0.0 } else { 1.0 };
        if (val - expected).abs() > 1e-4 {
            return true;
        }
    }
    false
}

fn resolve_layout(
    doc: &Document,
    dict: &Dictionary,
    bpc: i64,
) -> Option<(PixelLayout, bool)> {
    let cs_obj = dict.get(b"ColorSpace").ok();
    let cs_resolved = cs_obj.and_then(|o| match o {
        Object::Reference(id) => doc.get_object(*id).ok(),
        other => Some(other),
    });

    if bpc == 1 {
        let ok_mono = match cs_resolved {
            None => true,
            Some(Object::Name(n)) => n == b"DeviceGray" || n == b"CalGray",
            _ => false,
        };
        return ok_mono.then_some((PixelLayout::Mono1Bit, cs_obj.is_some()));
    }

    if bpc != 8 {
        return None;
    }

    match cs_resolved {
        // JPXDecode streams may omit /ColorSpace in PDF and store it inside the JP2 container.
        None => Some((PixelLayout::Rgb8, false)),
        Some(Object::Name(name)) => match name.as_slice() {
            b"DeviceGray" | b"CalGray" => Some((PixelLayout::Gray8, true)),
            b"DeviceRGB" | b"CalRGB" => Some((PixelLayout::Rgb8, true)),
            b"DeviceCMYK" => Some((PixelLayout::Cmyk8, true)),
            _ => None,
        },
        Some(Object::Array(arr)) if !arr.is_empty() => {
            let head = arr[0].as_name().ok()?;
            match head {
                b"DeviceGray" | b"CalGray" => Some((PixelLayout::Gray8, true)),
                b"DeviceRGB" | b"CalRGB" => Some((PixelLayout::Rgb8, true)),
                b"DeviceCMYK" => Some((PixelLayout::Cmyk8, true)),
                b"ICCBased" if arr.len() >= 2 => {
                    let icc_id = arr[1].as_reference().ok()?;
                    let icc_stream = doc.get_object(icc_id).and_then(Object::as_stream).ok()?;
                    let n = icc_stream.dict.get(b"N").and_then(Object::as_i64).ok()?;
                    match n {
                        1 => Some((PixelLayout::Gray8, true)),
                        3 => Some((PixelLayout::Rgb8, true)),
                        4 => Some((PixelLayout::Cmyk8, true)),
                        _ => None,
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn extract_jbig2_globals(doc: &Document, dict: &Dictionary) -> Option<Vec<u8>> {
    let params = match dict.get(b"DecodeParms").ok()? {
        Object::Dictionary(d) => Some(d),
        Object::Reference(id) => doc.get_dictionary(*id).ok(),
        Object::Array(arr) => arr.first().and_then(|o| match o {
            Object::Dictionary(d) => Some(d),
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            _ => None,
        }),
        _ => None,
    }?;
    let globals_id = params.get(b"JBIG2Globals").and_then(Object::as_reference).ok()?;
    let globals_stream = doc.get_object(globals_id).and_then(Object::as_stream).ok()?;
    globals_stream.get_plain_content().ok()
}

struct DecodedPixels {
    width: u32,
    height: u32,
    layout: PixelLayout,
    pixels: Vec<u8>,
}

fn process_image_job(
    job: &ImageJob,
    params: QualityParams,
    use_zopfli: bool,
) -> Option<ImageOutcome> {
    let orig_len = job.stream.content.len();
    let decoded = decode_pdf_image(job)?;

    let (target_w, target_h, downsampled) =
        compute_target_dimensions(decoded.width, decoded.height, job.effective_dpi, params.target_dpi);

    if decoded.layout == PixelLayout::Mono1Bit {
        return process_monochrome(
            job,
            &decoded,
            target_w,
            target_h,
            downsampled,
            orig_len,
            use_zopfli,
        );
    }

    if target_w > u16::MAX as u32 || target_h > u16::MAX as u32 {
        return None;
    }

    let (final_pixels, final_w, final_h) = if downsampled {
        let resized = resize_pixels_lanczos3(
            &decoded.pixels,
            decoded.width,
            decoded.height,
            target_w,
            target_h,
            decoded.layout,
        )?;
        (resized, target_w, target_h)
    } else {
        (decoded.pixels, decoded.width, decoded.height)
    };

    let encoded_jpeg = encode_jpeg(
        &final_pixels,
        final_w as u16,
        final_h as u16,
        decoded.layout,
        params.jpeg_quality,
    )?;

    if encoded_jpeg.len() >= orig_len {
        return None;
    }

    let set_colorspace = if !job.has_explicit_colorspace {
        Some(match decoded.layout {
            PixelLayout::Gray8 | PixelLayout::Mono1Bit => b"DeviceGray".as_slice(),
            PixelLayout::Rgb8 => b"DeviceRGB".as_slice(),
            PixelLayout::Cmyk8 => b"DeviceCMYK".as_slice(),
        })
    } else {
        None
    };

    let smask_resize = if downsampled {
        job.smask_id.map(|sid| (sid, final_w, final_h))
    } else {
        None
    };

    Some(ImageOutcome {
        id: job.id,
        new_content: encoded_jpeg,
        new_filter: b"DCTDecode",
        new_width: final_w,
        new_height: final_h,
        new_bpc: 8,
        set_colorspace,
        downsampled,
        smask_resize,
    })
}

fn process_monochrome(
    job: &ImageJob,
    decoded: &DecodedPixels,
    target_w: u32,
    target_h: u32,
    downsampled: bool,
    orig_len: usize,
    use_zopfli: bool,
) -> Option<ImageOutcome> {
    // Per specification: monochrome scans are never converted to JPEG; downsample + Flate.
    let (final_luma, final_w, final_h) = if downsampled {
        let resized = resize_pixels_lanczos3(
            &decoded.pixels,
            decoded.width,
            decoded.height,
            target_w,
            target_h,
            PixelLayout::Gray8,
        )?;
        (resized, target_w, target_h)
    } else {
        (decoded.pixels.clone(), decoded.width, decoded.height)
    };

    let packed = pack_1bit_msb(&final_luma, final_w, final_h);
    let compressed = compress_flate(&packed, use_zopfli)?;
    if compressed.len() >= orig_len {
        return None;
    }

    let set_colorspace = if !job.has_explicit_colorspace {
        Some(b"DeviceGray".as_slice())
    } else {
        None
    };

    let smask_resize = if downsampled {
        job.smask_id.map(|sid| (sid, final_w, final_h))
    } else {
        None
    };

    Some(ImageOutcome {
        id: job.id,
        new_content: compressed,
        new_filter: b"FlateDecode",
        new_width: final_w,
        new_height: final_h,
        new_bpc: 1,
        set_colorspace,
        downsampled,
        smask_resize,
    })
}

fn compute_target_dimensions(
    src_w: u32,
    src_h: u32,
    effective_dpi: Option<f64>,
    target_dpi: f64,
) -> (u32, u32, bool) {
    let Some(eff_dpi) = effective_dpi else {
        return (src_w, src_h, false);
    };
    // Avoid needlessly resampling images already at or near target DPI, and never upscale.
    if eff_dpi <= target_dpi * 1.05 {
        return (src_w, src_h, false);
    }

    let scale = target_dpi / eff_dpi;
    let new_w = ((src_w as f64 * scale).round() as u32).max(1);
    let new_h = ((src_h as f64 * scale).round() as u32).max(1);

    if new_w >= src_w || new_h >= src_h {
        return (src_w, src_h, false);
    }

    (new_w, new_h, true)
}

fn decode_pdf_image(job: &ImageJob) -> Option<DecodedPixels> {
    let dict = &job.stream.dict;
    let width = dict.get(b"Width").and_then(Object::as_i64).ok()? as u32;
    let height = dict.get(b"Height").and_then(Object::as_i64).ok()? as u32;
    let filters = job.stream.filters().unwrap_or_default();

    if filters.is_empty() {
        return decode_raw_pixels(&job.stream.content, width, height, job.layout);
    }

    if filters.len() == 1 {
        match filters[0] {
            b"DCTDecode" => {
                let dyn_img =
                    image::load_from_memory_with_format(&job.stream.content, ImageFormat::Jpeg)
                        .ok()?;
                let w = dyn_img.width();
                let h = dyn_img.height();
                match job.layout {
                    PixelLayout::Gray8 => Some(DecodedPixels {
                        width: w,
                        height: h,
                        layout: PixelLayout::Gray8,
                        pixels: dyn_img.to_luma8().into_raw(),
                    }),
                    PixelLayout::Rgb8 => Some(DecodedPixels {
                        width: w,
                        height: h,
                        layout: PixelLayout::Rgb8,
                        pixels: dyn_img.to_rgb8().into_raw(),
                    }),
                    _ => None,
                }
            }
            b"JPXDecode" => decode_jpx(&job.stream.content),
            b"JBIG2Decode" => decode_jbig2(&job.stream.content, job.jbig2_globals.as_deref()),
            b"CCITTFaxDecode" => decode_ccitt(&job.stream.content, dict, width, height),
            _ => {
                let plain = job.stream.decompressed_content().ok()?;
                decode_raw_pixels(&plain, width, height, job.layout)
            }
        }
    } else {
        // Multi-filter chains (e.g. [FlateDecode, DCTDecode] or [ASCII85Decode, FlateDecode])
        let last = *filters.last()?;
        if last == b"DCTDecode" || last == b"JPXDecode" || last == b"JBIG2Decode" {
            return None;
        }
        let plain = job.stream.decompressed_content().ok()?;
        decode_raw_pixels(&plain, width, height, job.layout)
    }
}

fn decode_raw_pixels(
    raw: &[u8],
    width: u32,
    height: u32,
    layout: PixelLayout,
) -> Option<DecodedPixels> {
    if layout == PixelLayout::Mono1Bit {
        let row_bytes = (width as usize).div_ceil(8);
        let expected = row_bytes.checked_mul(height as usize)?;
        if raw.len() < expected {
            return None;
        }
        let mut luma = Vec::with_capacity(width as usize * height as usize);
        for y in 0..height as usize {
            let row = &raw[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..width as usize {
                let byte = row[x / 8];
                let bit = (byte >> (7 - (x % 8))) & 1;
                luma.push(if bit == 0 { 0 } else { 255 });
            }
        }
        return Some(DecodedPixels {
            width,
            height,
            layout: PixelLayout::Mono1Bit,
            pixels: luma,
        });
    }

    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(layout.channels())?;
    if raw.len() < expected {
        return None;
    }
    Some(DecodedPixels {
        width,
        height,
        layout,
        pixels: raw[..expected].to_vec(),
    })
}

fn decode_jpx(data: &[u8]) -> Option<DecodedPixels> {
    let settings = hayro_jpeg2000::DecodeSettings::default();
    let img = hayro_jpeg2000::Image::new(data, &settings).ok()?;
    if img.has_alpha() {
        return None;
    }
    let width = img.width();
    let height = img.height();
    let layout = match img.color_space() {
        hayro_jpeg2000::ColorSpace::Gray => PixelLayout::Gray8,
        hayro_jpeg2000::ColorSpace::RGB => PixelLayout::Rgb8,
        hayro_jpeg2000::ColorSpace::CMYK => PixelLayout::Cmyk8,
        hayro_jpeg2000::ColorSpace::Icc { num_channels, .. } => match num_channels {
            1 => PixelLayout::Gray8,
            3 => PixelLayout::Rgb8,
            4 => PixelLayout::Cmyk8,
            _ => return None,
        },
        hayro_jpeg2000::ColorSpace::Unknown { .. } => return None,
    };

    let mut ctx = hayro_jpeg2000::DecoderContext::default();
    let decoded = img.decode(&mut ctx).ok()?;
    let pixels = decoded.data_u8();
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(layout.channels())?;
    if pixels.len() < expected {
        return None;
    }

    Some(DecodedPixels {
        width,
        height,
        layout,
        pixels: pixels[..expected].to_vec(),
    })
}

fn decode_jbig2(data: &[u8], globals_bytes: Option<&[u8]>) -> Option<DecodedPixels> {
    let settings = hayro_jbig2::DecodeSettings::default();
    let globals = match globals_bytes {
        Some(bytes) => Some(hayro_jbig2::Globals::new(bytes, &settings).ok()?),
        None => None,
    };
    let page = hayro_jbig2::Page::new_embedded(data, globals.as_ref(), &settings).ok()?;
    let width = page.width();
    let height = page.height();
    let total = (width as usize).checked_mul(height as usize)?;

    struct LumaSink {
        buf: Vec<u8>,
    }
    impl hayro_jbig2::Decoder for LumaSink {
        fn push_pixel(&mut self, black: bool) {
            self.buf.push(if black { 0 } else { 255 });
        }
        fn push_pixel_chunk(&mut self, black: bool, chunk_count: u32) {
            let val = if black { 0 } else { 255 };
            self.buf
                .resize(self.buf.len() + chunk_count as usize * 8, val);
        }
        fn next_line(&mut self) {}
    }

    let mut sink = LumaSink {
        buf: Vec::with_capacity(total),
    };
    page.decode(&mut sink).ok()?;
    if sink.buf.len() < total {
        return None;
    }
    sink.buf.truncate(total);

    Some(DecodedPixels {
        width,
        height,
        layout: PixelLayout::Mono1Bit,
        pixels: sink.buf,
    })
}

fn decode_ccitt(
    data: &[u8],
    dict: &Dictionary,
    fallback_w: u32,
    fallback_h: u32,
) -> Option<DecodedPixels> {
    let params = dict.get(b"DecodeParms").ok().and_then(|o| o.as_dict().ok());
    let k = params
        .and_then(|d| d.get(b"K").ok().and_then(|o| o.as_i64().ok()))
        .unwrap_or(0);
    let columns = params
        .and_then(|d| d.get(b"Columns").ok().and_then(|o| o.as_i64().ok()))
        .map(|v| v as u32)
        .unwrap_or(fallback_w);
    let rows = params
        .and_then(|d| d.get(b"Rows").ok().and_then(|o| o.as_i64().ok()))
        .map(|v| v as u32)
        .unwrap_or(fallback_h);
    let end_of_line = params
        .and_then(|d| d.get(b"EndOfLine").ok().and_then(|o| o.as_bool().ok()))
        .unwrap_or(false);
    let byte_aligned = params
        .and_then(|d| d.get(b"EncodedByteAlign").ok().and_then(|o| o.as_bool().ok()))
        .unwrap_or(false);
    let end_of_block = params
        .and_then(|d| d.get(b"EndOfBlock").ok().and_then(|o| o.as_bool().ok()))
        .unwrap_or(true);
    let black_is_1 = params
        .and_then(|d| d.get(b"BlackIs1").ok().and_then(|o| o.as_bool().ok()))
        .unwrap_or(false);

    let encoding = if k < 0 {
        hayro_ccitt::EncodingMode::Group4
    } else if k == 0 {
        hayro_ccitt::EncodingMode::Group3_1D
    } else {
        hayro_ccitt::EncodingMode::Group3_2D
    };

    let settings = hayro_ccitt::DecodeSettings {
        columns,
        rows,
        end_of_block,
        end_of_line,
        rows_are_byte_aligned: byte_aligned,
        encoding,
        strict: false,
    };

    struct RowSink {
        columns: usize,
        black_is_1: bool,
        buf: Vec<u8>,
    }
    impl hayro_ccitt::Decoder for RowSink {
        fn push_row(&mut self, changes: &[u32]) {
            let start_row = self.buf.len();
            let white_val = if self.black_is_1 { 0 } else { 255 };
            let black_val = if self.black_is_1 { 255 } else { 0 };
            self.buf.resize(start_row + self.columns, white_val);

            let mut is_black = false;
            let mut prev = 0usize;
            for &pos_u32 in changes {
                let pos = (pos_u32 as usize).min(self.columns);
                if is_black && pos > prev {
                    self.buf[start_row + prev..start_row + pos].fill(black_val);
                }
                prev = pos;
                is_black = !is_black;
            }
            if is_black && prev < self.columns {
                self.buf[start_row + prev..start_row + self.columns].fill(black_val);
            }
        }
    }

    let mut ctx = hayro_ccitt::DecoderContext::new(settings);
    let mut sink = RowSink {
        columns: columns as usize,
        black_is_1,
        buf: Vec::with_capacity(columns as usize * rows as usize),
    };
    let _ = hayro_ccitt::decode(data, &mut sink, &mut ctx).ok()?;

    let expected = (columns as usize).checked_mul(rows as usize)?;
    if sink.buf.len() < expected {
        return None;
    }
    sink.buf.truncate(expected);

    Some(DecodedPixels {
        width: columns,
        height: rows,
        layout: PixelLayout::Mono1Bit,
        pixels: sink.buf,
    })
}

fn resize_pixels_lanczos3(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    layout: PixelLayout,
) -> Option<Vec<u8>> {
    let pixel_type = match layout {
        PixelLayout::Mono1Bit | PixelLayout::Gray8 => PixelType::U8,
        PixelLayout::Rgb8 => PixelType::U8x3,
        PixelLayout::Cmyk8 => PixelType::U8x4,
    };

    let src_image = ResizeImageRef::new(src_w, src_h, src, pixel_type).ok()?;
    let mut dst_image = ResizeImage::new(dst_w, dst_h, pixel_type);
    let mut resizer = Resizer::new();
    let options = ResizeOptions::new().resize_alg(ResizeAlg::Convolution(FilterType::Lanczos3));
    resizer.resize(&src_image, &mut dst_image, &options).ok()?;
    Some(dst_image.into_vec())
}

fn encode_jpeg(
    pixels: &[u8],
    width: u16,
    height: u16,
    layout: PixelLayout,
    quality: u8,
) -> Option<Vec<u8>> {
    let jpeg_color = match layout {
        PixelLayout::Gray8 => JpegColorType::Luma,
        PixelLayout::Rgb8 => JpegColorType::Rgb,
        PixelLayout::Cmyk8 => JpegColorType::Cmyk,
        PixelLayout::Mono1Bit => return None,
    };
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new(&mut out, quality);
    encoder.set_optimized_huffman_tables(true);
    encoder.encode(pixels, width, height, jpeg_color).ok()?;
    Some(out)
}

fn pack_1bit_msb(luma: &[u8], width: u32, height: u32) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.div_ceil(8);
    let mut packed = vec![0u8; row_bytes * h];

    for y in 0..h {
        let src_row = &luma[y * w..(y + 1) * w];
        let dst_row = &mut packed[y * row_bytes..(y + 1) * row_bytes];
        for x in 0..w {
            if src_row[x] >= 128 {
                dst_row[x / 8] |= 1 << (7 - (x % 8));
            }
        }
    }
    packed
}

fn compress_flate(data: &[u8], use_zopfli: bool) -> Option<Vec<u8>> {
    if use_zopfli {
        let mut out = Vec::new();
        zopfli::compress(zopfli::Options::default(), zopfli::Format::Zlib, data, &mut out).ok()?;
        Some(out)
    } else {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(data).ok()?;
        encoder.finish().ok()
    }
}

fn resize_smask_stream(
    doc: &mut Document,
    smask_id: ObjectId,
    target_w: u32,
    target_h: u32,
    use_zopfli: bool,
) {
    let Some(Object::Stream(stream)) = doc.objects.get_mut(&smask_id) else {
        return;
    };
    let Ok(src_w) = stream.dict.get(b"Width").and_then(Object::as_i64) else {
        return;
    };
    let Ok(src_h) = stream.dict.get(b"Height").and_then(Object::as_i64) else {
        return;
    };
    let bpc = stream
        .dict
        .get(b"BitsPerComponent")
        .and_then(Object::as_i64)
        .unwrap_or(8);

    if src_w <= 0 || src_h <= 0 || bpc != 8 {
        return;
    }
    let src_w = src_w as u32;
    let src_h = src_h as u32;
    if target_w >= src_w || target_h >= src_h {
        return;
    }

    let Ok(plain) = stream.get_plain_content() else {
        return;
    };
    let expected = src_w as usize * src_h as usize;
    if plain.len() < expected {
        return;
    }
    let Some(resized) = resize_pixels_lanczos3(
        &plain[..expected],
        src_w,
        src_h,
        target_w,
        target_h,
        PixelLayout::Gray8,
    ) else {
        return;
    };
    let Some(compressed) = compress_flate(&resized, use_zopfli) else {
        return;
    };

    stream.dict.set("Width", target_w as i64);
    stream.dict.set("Height", target_h as i64);
    stream.dict.set("Filter", "FlateDecode");
    stream.dict.remove(b"DecodeParms");
    stream.set_content(compressed);
}
