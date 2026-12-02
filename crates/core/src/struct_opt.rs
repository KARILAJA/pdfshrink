use std::collections::HashMap;

use lopdf::{Dictionary, Document, Object, ObjectId, SaveOptions, Stream};
use sha2::{Digest, Sha256};

use crate::CompressionError;

/// Deduplicates identical stream objects, prunes unreachable objects, renumbers IDs,
/// and serializes the PDF with PDF 1.5+ object streams and cross-reference streams.
pub fn optimize_structure_and_save(
    doc: &mut Document,
) -> Result<(Vec<u8>, usize), CompressionError> {
    let dedup_count = deduplicate_streams(doc);

    doc.prune_objects();
    doc.renumber_objects();

    let options = SaveOptions::builder()
        .use_object_streams(true)
        .use_xref_streams(true)
        .compression_level(9)
        .build();

    let mut buffer = Vec::new();
    doc.save_with_options(&mut buffer, options)?;

    Ok((buffer, dedup_count))
}

fn deduplicate_streams(doc: &mut Document) -> usize {
    let mut buckets: HashMap<[u8; 32], Vec<ObjectId>> = HashMap::new();
    let mut remap: HashMap<ObjectId, ObjectId> = HashMap::new();

    // BTreeMap iteration order is deterministic by ObjectId.
    let ids: Vec<ObjectId> = doc.objects.keys().copied().collect();
    for id in ids {
        let Some(Object::Stream(stream)) = doc.objects.get(&id) else {
            continue;
        };
        if stream.dict.has_type(b"ObjStm") || stream.dict.has_type(b"XRef") {
            continue;
        }
        let hash = hash_stream(stream);
        let candidates = buckets.entry(hash).or_default();
        if let Some(&canonical_id) = candidates
            .iter()
            .find(|&&cid| streams_equal(doc.objects.get(&cid), stream))
        {
            remap.insert(id, canonical_id);
        } else {
            candidates.push(id);
        }
    }

    if remap.is_empty() {
        return 0;
    }

    for object in doc.objects.values_mut() {
        rewrite_references(object, &remap);
    }
    rewrite_dict_references(&mut doc.trailer, &remap);

    for dup_id in remap.keys() {
        doc.objects.remove(dup_id);
    }

    remap.len()
}

fn hash_stream(stream: &Stream) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for (key, val) in &stream.dict {
        if key == b"Length" {
            continue;
        }
        hasher.update(key);
        hasher.update(b"=");
        hasher.update(format!("{val:?}").as_bytes());
        hasher.update(b";");
    }
    hasher.update(b"|");
    hasher.update(&stream.content);
    hasher.finalize().into()
}

fn streams_equal(a_obj: Option<&Object>, b: &Stream) -> bool {
    let Some(Object::Stream(a)) = a_obj else {
        return false;
    };
    if a.content != b.content {
        return false;
    }
    dicts_equal_ignoring_length(&a.dict, &b.dict)
}

fn dicts_equal_ignoring_length(a: &Dictionary, b: &Dictionary) -> bool {
    let a_items: Vec<_> = a.iter().filter(|(k, _)| *k != b"Length").collect();
    let b_items: Vec<_> = b.iter().filter(|(k, _)| *k != b"Length").collect();
    if a_items.len() != b_items.len() {
        return false;
    }
    a_items.iter().zip(b_items.iter()).all(|((ka, va), (kb, vb))| {
        ka == kb && format!("{va:?}") == format!("{vb:?}")
    })
}

fn rewrite_references(obj: &mut Object, remap: &HashMap<ObjectId, ObjectId>) {
    match obj {
        Object::Reference(id) => {
            if let Some(&target) = remap.get(id) {
                *id = target;
            }
        }
        Object::Array(arr) => {
            for item in arr {
                rewrite_references(item, remap);
            }
        }
        Object::Dictionary(dict) => rewrite_dict_references(dict, remap),
        Object::Stream(stream) => rewrite_dict_references(&mut stream.dict, remap),
        _ => {}
    }
}

fn rewrite_dict_references(dict: &mut Dictionary, remap: &HashMap<ObjectId, ObjectId>) {
    for (_, val) in dict.iter_mut() {
        rewrite_references(val, remap);
    }
}
