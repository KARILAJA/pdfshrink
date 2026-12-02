use std::collections::{HashMap, HashSet};
use std::path::Path;

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Object, ObjectId};

use crate::{CompressionError, PdfInfo};

/// Information about how an Image XObject is placed on pages in the PDF.
#[derive(Debug, Clone)]
pub struct ImageUsage {
    /// Minimum effective DPI across all placements (corresponds to largest rendered area).
    pub min_effective_dpi: Option<f64>,
    /// Number of times this image is drawn.
    pub placement_count: usize,
}

/// Loads a PDF document from disk, handling optional password authentication cleanly.
pub fn load_document(path: &Path, password: Option<&str>) -> Result<Document, CompressionError> {
    let doc = match password {
        Some(pw) => Document::load_with_password(path, pw)
            .map_err(|err| map_load_error(err, true))?,
        None => Document::load(path).map_err(|err| map_load_error(err, false))?,
    };

    // `lopdf::Document::load` returns `Ok(doc)` with `/Encrypt` still in trailer if decryption
    // could not proceed without a user/owner password.
    if doc.is_encrypted() {
        return Err(if password.is_some() {
            CompressionError::IncorrectPassword
        } else {
            CompressionError::PasswordRequired
        });
    }

    Ok(doc)
}

fn map_load_error(err: lopdf::Error, password_supplied: bool) -> CompressionError {
    match err {
        lopdf::Error::InvalidPassword => {
            if password_supplied {
                CompressionError::IncorrectPassword
            } else {
                CompressionError::PasswordRequired
            }
        }
        lopdf::Error::Decryption(dec_err) => {
            let msg = dec_err.to_string().to_ascii_lowercase();
            if msg.contains("password") || msg.contains("decrypt") || msg.contains("authenticate") {
                if password_supplied {
                    CompressionError::IncorrectPassword
                } else {
                    CompressionError::PasswordRequired
                }
            } else {
                CompressionError::Pdf(dec_err.to_string())
            }
        }
        other => CompressionError::Pdf(other.to_string()),
    }
}

/// Inspects a PDF file for metadata, page count, encryption, digital signatures, and image count.
pub fn inspect_pdf(path: &Path, password: Option<&str>) -> Result<PdfInfo, CompressionError> {
    let file_size = std::fs::metadata(path)?.len();
    let doc = load_document(path, password)?;

    let page_count = doc.get_pages().len() as u32;
    let is_encrypted = doc.is_encrypted() || doc.encryption_state.is_some();
    let has_digital_signature = detect_digital_signature(&doc);
    let has_restricted_permissions = detect_restricted_permissions(&doc);
    let is_pdfa = detect_pdfa(&doc);
    let image_count = count_image_xobjects(&doc);

    let mut warnings = Vec::new();
    if has_digital_signature {
        warnings.push(
            "PDF memiliki tanda tangan digital; kompresi akan membatalkan keabsahan tanda tangan."
                .to_string(),
        );
    }
    if has_restricted_permissions {
        warnings.push(
            "PDF memiliki pembatasan izin/enkripsi; atribut keamanan asal dapat berubah setelah kompresi."
                .to_string(),
        );
    }
    if is_pdfa {
        warnings.push(
            "PDF terdeteksi berformat PDF/A; kompresi dapat menghilangkan kepatuhan standar PDF/A."
                .to_string(),
        );
    }

    Ok(PdfInfo {
        file_size,
        page_count,
        is_encrypted,
        needs_password: false,
        has_digital_signature,
        has_restricted_permissions,
        image_count,
        warnings,
    })
}

pub fn detect_digital_signature(doc: &Document) -> bool {
    for object in doc.objects.values() {
        if let Ok(dict) = object.as_dict() {
            if dict.has_type(b"Sig") {
                return true;
            }
            if let Ok(ft) = dict.get(b"FT").and_then(Object::as_name)
                && ft == b"Sig"
            {
                return true;
            }
        }
    }
    false
}

pub fn detect_restricted_permissions(doc: &Document) -> bool {
    if let Some(state) = &doc.encryption_state {
        return state.permissions() != lopdf::encryption::Permissions::all();
    }
    doc.trailer.get(b"Encrypt").is_ok()
}

pub fn detect_pdfa(doc: &Document) -> bool {
    let Ok(catalog) = doc.catalog() else {
        return false;
    };
    let Ok(meta_id) = catalog.get(b"Metadata").and_then(Object::as_reference) else {
        return false;
    };
    let Ok(stream) = doc.get_object(meta_id).and_then(Object::as_stream) else {
        return false;
    };
    let bytes = stream
        .decompressed_content()
        .unwrap_or_else(|_| stream.content.clone());
    let text = String::from_utf8_lossy(&bytes);
    text.contains("pdfaid:") || text.contains("http://www.aiim.org/pdfa/")
}

pub fn count_image_xobjects(doc: &Document) -> usize {
    doc.objects
        .values()
        .filter(|obj| {
            obj.as_stream()
                .map(|s| s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image"))
                .unwrap_or(false)
        })
        .count()
}

/// Collects every Image XObject's effective DPI across all pages and nested Form XObjects.
pub fn collect_image_usages(doc: &Document) -> HashMap<ObjectId, ImageUsage> {
    let mut usages: HashMap<ObjectId, ImageUsage> = HashMap::new();

    for page_id in doc.page_iter() {
        let content_bytes = doc.get_page_content(page_id);
        if content_bytes.is_empty() {
            continue;
        }
        let page_resources = collect_page_resource_dicts(doc, page_id);
        let mut visited_forms = HashSet::new();
        walk_content_stream(
            doc,
            &content_bytes,
            &page_resources,
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            &mut visited_forms,
            &mut usages,
        );
    }

    usages
}

fn collect_page_resource_dicts<'a>(doc: &'a Document, page_id: ObjectId) -> Vec<&'a Dictionary> {
    let mut dicts = Vec::new();
    if let Ok((opt_dict, ids)) = doc.get_page_resources(page_id) {
        if let Some(d) = opt_dict {
            dicts.push(d);
        }
        for id in ids {
            if let Ok(d) = doc.get_dictionary(id) {
                dicts.push(d);
            }
        }
    }
    dicts
}

fn walk_content_stream(
    doc: &Document,
    raw_content: &[u8],
    resources: &[&Dictionary],
    initial_ctm: [f64; 6],
    visited_forms: &mut HashSet<ObjectId>,
    usages: &mut HashMap<ObjectId, ImageUsage>,
) {
    let Ok(content) = Content::decode(raw_content) else {
        return;
    };

    let mut stack: Vec<[f64; 6]> = Vec::new();
    let mut ctm = initial_ctm;

    for op in &content.operations {
        match op.operator.as_str() {
            "q" => {
                if stack.len() < 64 {
                    stack.push(ctm);
                }
            }
            "Q" => {
                if let Some(prev) = stack.pop() {
                    ctm = prev;
                }
            }
            "cm" if op.operands.len() == 6 => {
                if let Some(m) = parse_matrix(&op.operands) {
                    ctm = multiply_matrix(m, ctm);
                }
            }
            "Do" if !op.operands.is_empty() => {
                let Ok(name) = op.operands[0].as_name() else {
                    continue;
                };
                let Some(xobj_id) = resolve_xobject_id(doc, resources, name) else {
                    continue;
                };
                let Ok(stream) = doc.get_object(xobj_id).and_then(Object::as_stream) else {
                    continue;
                };
                let Ok(subtype) = stream.dict.get(b"Subtype").and_then(Object::as_name) else {
                    continue;
                };

                if subtype == b"Image" {
                    let px_w = stream
                        .dict
                        .get(b"Width")
                        .and_then(Object::as_i64)
                        .unwrap_or(0) as f64;
                    let px_h = stream
                        .dict
                        .get(b"Height")
                        .and_then(Object::as_i64)
                        .unwrap_or(0) as f64;

                    let display_w_pt = ctm[0].hypot(ctm[1]);
                    let display_h_pt = ctm[2].hypot(ctm[3]);

                    let eff_dpi = if px_w > 0.0
                        && px_h > 0.0
                        && display_w_pt > 0.5
                        && display_h_pt > 0.5
                    {
                        let dpi_x = px_w * 72.0 / display_w_pt;
                        let dpi_y = px_h * 72.0 / display_h_pt;
                        Some(dpi_x.max(dpi_y))
                    } else {
                        None
                    };

                    let entry = usages.entry(xobj_id).or_insert(ImageUsage {
                        min_effective_dpi: eff_dpi,
                        placement_count: 0,
                    });
                    entry.placement_count += 1;
                    if let Some(dpi) = eff_dpi {
                        entry.min_effective_dpi = Some(match entry.min_effective_dpi {
                            Some(prev) => prev.min(dpi),
                            None => dpi,
                        });
                    }
                } else if subtype == b"Form" && visited_forms.insert(xobj_id) {
                    let form_matrix = stream
                        .dict
                        .get(b"Matrix")
                        .and_then(Object::as_array)
                        .ok()
                        .and_then(|arr| parse_matrix(arr))
                        .unwrap_or([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
                    let form_ctm = multiply_matrix(form_matrix, ctm);

                    let mut form_resources: Vec<&Dictionary> = Vec::new();
                    if let Ok(res_obj) = stream.dict.get(b"Resources") {
                        match res_obj {
                            Object::Dictionary(d) => form_resources.push(d),
                            Object::Reference(id) => {
                                if let Ok(d) = doc.get_dictionary(*id) {
                                    form_resources.push(d);
                                }
                            }
                            _ => {}
                        }
                    }
                    form_resources.extend_from_slice(resources);

                    if let Ok(form_bytes) = stream.decompressed_content() {
                        walk_content_stream(
                            doc,
                            &form_bytes,
                            &form_resources,
                            form_ctm,
                            visited_forms,
                            usages,
                        );
                    }
                    visited_forms.remove(&xobj_id);
                }
            }
            _ => {}
        }
    }
}

fn resolve_xobject_id(
    doc: &Document,
    resources: &[&Dictionary],
    name: &[u8],
) -> Option<ObjectId> {
    for res in resources {
        let Ok(xobj_entry) = res.get(b"XObject") else {
            continue;
        };
        let xobj_dict = match xobj_entry {
            Object::Dictionary(d) => Some(d),
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            _ => None,
        };
        if let Some(dict) = xobj_dict
            && let Ok(id) = dict.get(name).and_then(Object::as_reference)
        {
            return Some(id);
        }
    }
    None
}

fn obj_to_f64(obj: &Object) -> Option<f64> {
    match obj {
        Object::Real(v) => Some(f64::from(*v)),
        Object::Integer(v) => Some(*v as f64),
        _ => None,
    }
}

fn parse_matrix(objs: &[Object]) -> Option<[f64; 6]> {
    if objs.len() < 6 {
        return None;
    }
    Some([
        obj_to_f64(&objs[0])?,
        obj_to_f64(&objs[1])?,
        obj_to_f64(&objs[2])?,
        obj_to_f64(&objs[3])?,
        obj_to_f64(&objs[4])?,
        obj_to_f64(&objs[5])?,
    ])
}

/// Multiplies `m * ctm` in PDF row-vector convention `[a b c d e f]`.
fn multiply_matrix(m: [f64; 6], ctm: [f64; 6]) -> [f64; 6] {
    [
        m[0] * ctm[0] + m[1] * ctm[2],
        m[0] * ctm[1] + m[1] * ctm[3],
        m[2] * ctm[0] + m[3] * ctm[2],
        m[2] * ctm[1] + m[3] * ctm[3],
        m[4] * ctm[0] + m[5] * ctm[2] + ctm[4],
        m[4] * ctm[1] + m[5] * ctm[3] + ctm[5],
    ]
}
