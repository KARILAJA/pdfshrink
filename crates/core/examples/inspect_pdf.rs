use std::collections::BTreeMap;
use std::path::PathBuf;

use compresspdf_core::inventory::collect_image_usages;
use lopdf::{Document, Object};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: inspect_pdf <path>");
        std::process::exit(1);
    }
    let path = PathBuf::from(&args[1]);
    let file_size = std::fs::metadata(&path).unwrap().len();
    let doc = Document::load(&path).unwrap();
    let usages = collect_image_usages(&doc);

    println!("File: {} ({} bytes)", path.display(), file_size);
    println!("Version: {}, Pages: {}, Objects: {}", doc.version, doc.get_pages().len(), doc.objects.len());

    if let Ok(info_id) = doc.trailer.get(b"Info").and_then(Object::as_reference)
        && let Ok(info) = doc.get_dictionary(info_id)
    {
        println!("Info: {:?}", info);
    }
    if let Ok(cat) = doc.catalog() {
        let keys: Vec<_> = cat.iter().map(|(k, _)| String::from_utf8_lossy(k).to_string()).collect();
        println!("Catalog keys: {:?}", keys);
    }

    let mut by_category: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut big_streams = Vec::new();

    for (&id, obj) in &doc.objects {
        match obj {
            Object::Stream(s) => {
                let typ = s.dict.get(b"Type").and_then(Object::as_name).ok().map(|b| String::from_utf8_lossy(b).to_string());
                let sub = s.dict.get(b"Subtype").and_then(Object::as_name).ok().map(|b| String::from_utf8_lossy(b).to_string());
                let cat = match (typ.as_deref(), sub.as_deref()) {
                    (_, Some("Image")) => "Image".to_string(),
                    (_, Some("Form")) => "Form".to_string(),
                    (Some("Metadata"), _) => "Metadata".to_string(),
                    (Some("ObjStm"), _) => "ObjStm".to_string(),
                    (Some("XRef"), _) => "XRef".to_string(),
                    _ if s.dict.has(b"Length1") || s.dict.has(b"Subtype") => format!("Font/Sub:{sub:?}"),
                    _ => format!("Stream(Type={typ:?})"),
                };
                let entry = by_category.entry(cat.clone()).or_insert((0, 0));
                entry.0 += 1;
                entry.1 += s.content.len();

                if sub.as_deref() == Some("Image") || s.content.len() > 5000 {
                    let w = s.dict.get(b"Width").and_then(Object::as_i64).ok();
                    let h = s.dict.get(b"Height").and_then(Object::as_i64).ok();
                    let bpc = s.dict.get(b"BitsPerComponent").and_then(Object::as_i64).ok();
                    let filter = s.filters().ok().map(|f| f.into_iter().map(|b| String::from_utf8_lossy(b).to_string()).collect::<Vec<_>>());
                    let cs = s.dict.get(b"ColorSpace").ok().map(|o| format!("{o:?}"));
                    let dpi = usages.get(&id).and_then(|u| u.min_effective_dpi);
                    big_streams.push((s.content.len(), id, cat, w, h, bpc, filter, cs, dpi));
                }
            }
            Object::Dictionary(d) => {
                let typ = d.get(b"Type").and_then(Object::as_name).ok().map(|b| String::from_utf8_lossy(b).to_string());
                let cat = format!("Dict({typ:?})");
                let entry = by_category.entry(cat).or_insert((0, 0));
                entry.0 += 1;
            }
            _ => {
                let entry = by_category.entry("Other".to_string()).or_insert((0, 0));
                entry.0 += 1;
            }
        }
    }

    println!("\n--- Categories ---");
    for (cat, (count, bytes)) in &by_category {
        println!("  {cat:30} count={count:4} stream_bytes={bytes}");
    }

    big_streams.sort_by(|a, b| b.0.cmp(&a.0));
    println!("\n--- Images & Streams > 5KB ---");
    for (len, id, cat, w, h, bpc, filter, cs, dpi) in big_streams {
        println!(
            "  {id:?} {cat:16} {len:8} B  dim={w:?}x{h:?} bpc={bpc:?} dpi={dpi:.1?} filter={filter:?} cs={cs:?}"
        );
    }

    if let Some((&page_num, &page_id)) = doc.get_pages().iter().next() {
        let content = doc.get_page_content(page_id);
        let text = String::from_utf8_lossy(&content);
        let preview: String = text.chars().take(400).collect();
        println!("\n--- Page {page_num} content ({} bytes) ---\n{preview}", content.len());
    }
}
