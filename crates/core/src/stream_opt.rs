use std::io::Write;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use lopdf::{Document, Object, ObjectId, Stream};
use rayon::prelude::*;

use crate::{CancelToken, CompressionError};

/// Re-compresses non-image streams (content streams, fonts, etc.) with Flate level 9 or Zopfli.
pub fn optimize_streams(
    doc: &mut Document,
    use_zopfli: bool,
    cancel: &CancelToken,
) -> Result<usize, CompressionError> {
    let candidates: Vec<(ObjectId, Stream)> = doc
        .objects
        .iter()
        .filter_map(|(&id, obj)| {
            let stream = obj.as_stream().ok()?;
            if should_skip_stream(stream) {
                return None;
            }
            Some((id, stream.clone()))
        })
        .collect();

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    let replacements: Vec<Option<(ObjectId, Vec<u8>)>> = candidates
        .par_iter()
        .map(|(id, stream)| {
            if cancel.is_cancelled() {
                return None;
            }
            try_recompress_stream(*id, stream, use_zopfli)
        })
        .collect();

    if cancel.is_cancelled() {
        return Err(CompressionError::Cancelled);
    }

    let mut updated = 0usize;
    for item in replacements.into_iter().flatten() {
        let (id, compressed) = item;
        if let Some(Object::Stream(stream)) = doc.objects.get_mut(&id) {
            stream.dict.set("Filter", "FlateDecode");
            stream.dict.remove(b"DecodeParms");
            stream.set_content(compressed);
            updated += 1;
        }
    }

    Ok(updated)
}

fn should_skip_stream(stream: &Stream) -> bool {
    if stream.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image") {
        return true;
    }
    if stream.dict.has_type(b"ObjStm") || stream.dict.has_type(b"XRef") {
        return true;
    }
    // Preserve streams with non-Flate filters (e.g. fonts or special encodings).
    match stream.filters() {
        Ok(filters) => !filters.is_empty() && filters != [b"FlateDecode"],
        Err(_) => false,
    }
}

fn try_recompress_stream(
    id: ObjectId,
    stream: &Stream,
    use_zopfli: bool,
) -> Option<(ObjectId, Vec<u8>)> {
    let plain = stream.get_plain_content().ok()?;
    if plain.is_empty() {
        return None;
    }

    let compressed = if use_zopfli {
        let mut out = Vec::new();
        zopfli::compress(zopfli::Options::default(), zopfli::Format::Zlib, plain.as_slice(), &mut out).ok()?;
        out
    } else {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::best());
        encoder.write_all(&plain).ok()?;
        encoder.finish().ok()?
    };

    // Only replace if strictly smaller (and if previously unfiltered, account for /Filter header overhead).
    let had_filter = stream.dict.get(b"Filter").is_ok();
    let overhead = if had_filter { 0 } else { 20 };
    if compressed.len() + overhead < stream.content.len() {
        Some((id, compressed))
    } else {
        None
    }
}
