use std::fs;
use std::io::Write;
use std::path::PathBuf;

use compresspdf_core::{
    CancelToken, CompressionError, CompressionOptions, RenderedPage, ZipEntry,
    build_rasterized_pdf, compress_pdf, export_zip, inspect_pdf, raster_slider_to_params,
    slider_to_params,
};
use flate2::Compression;
use flate2::write::ZlibEncoder;
use lopdf::content::{Content, Operation};
use lopdf::encryption::{EncryptionState, EncryptionVersion, Permissions};
use lopdf::{Dictionary, Document, Object, Stream, dictionary};

fn test_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir()
        .join("compresspdf_tests")
        .join(format!("{name}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn build_pdf_with_image(
    width: u32,
    height: u32,
    bpc: i64,
    color_space: &str,
    filter: Option<&str>,
    raw_bytes: Vec<u8>,
) -> Document {
    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();

    let mut img_dict = dictionary! {
        "Type" => "XObject",
        "Subtype" => "Image",
        "Width" => width as i64,
        "Height" => height as i64,
        "ColorSpace" => color_space,
        "BitsPerComponent" => bpc,
    };
    if let Some(f) = filter {
        img_dict.set("Filter", f);
    }
    let img_id = doc.add_object(Stream::new(img_dict, raw_bytes));

    let content = Content {
        operations: vec![
            Operation::new("q", vec![]),
            // Draw image at 612x792 pt (8.5 x 11 inches)
            Operation::new(
                "cm",
                vec![
                    612.0.into(),
                    0.into(),
                    0.into(),
                    792.0.into(),
                    0.into(),
                    0.into(),
                ],
            ),
            Operation::new("Do", vec!["Im0".into()]),
            Operation::new("Q", vec![]),
        ],
    };
    let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));

    let resources = dictionary! {
        "XObject" => dictionary! {
            "Im0" => img_id,
        },
    };
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => content_id,
        "Resources" => resources,
    });

    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );

    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc
}

fn synthetic_rgb_pixels(w: u32, h: u32) -> Vec<u8> {
    let mut buf = Vec::with_capacity((w * h * 3) as usize);
    for y in 0..h {
        for x in 0..w {
            buf.push(((x * 3 + y) % 256) as u8);
            buf.push(((y * 5 + x) % 256) as u8);
            buf.push((((x ^ y) * 7) % 256) as u8);
        }
    }
    buf
}

fn flate_bytes(data: &[u8]) -> Vec<u8> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).unwrap();
    enc.finish().unwrap()
}

#[test]
fn slider_mapping_is_monotonic_and_matches_breakpoints() {
    let p0 = slider_to_params(0);
    let p60 = slider_to_params(60);
    let p100 = slider_to_params(100);

    assert_eq!(p0.target_dpi as u32, 200);
    assert_eq!(p0.jpeg_quality, 85);
    assert_eq!(p60.target_dpi as u32, 130);
    assert_eq!(p60.jpeg_quality, 65);
    assert_eq!(p100.target_dpi as u32, 72);
    assert_eq!(p100.jpeg_quality, 35);

    for lvl in 0..100u8 {
        let a = slider_to_params(lvl);
        let b = slider_to_params(lvl + 1);
        assert!(a.target_dpi >= b.target_dpi);
        assert!(a.jpeg_quality >= b.jpeg_quality);
    }
}

#[test]
fn compresses_high_dpi_rgb_image_and_preserves_pages() {
    let dir = test_dir("rgb_scan");
    let input = dir.join("scan.pdf");
    let output = dir.join("scan_compressed.pdf");

    // 1700x2200 on 8.5x11 in = 200 DPI; at level 60 (130 DPI) this should downsample & JPEG-encode.
    let pixels = synthetic_rgb_pixels(1700, 2200);
    let mut doc = build_pdf_with_image(1700, 2200, 8, "DeviceRGB", None, pixels);
    doc.save(&input).unwrap();
    let orig_bytes = fs::read(&input).unwrap();

    let res = compress_pdf(
        &input,
        &output,
        &CompressionOptions::default(),
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();

    assert!(!res.used_original_fallback);
    assert!(res.compressed_size < res.original_size / 4);
    assert_eq!(res.page_count, 1);
    assert_eq!(res.images_found, 1);
    assert_eq!(res.images_reencoded, 1);
    assert_eq!(res.images_downsampled, 1);

    // Input file must remain untouched.
    assert_eq!(fs::read(&input).unwrap(), orig_bytes);

    let reloaded = Document::load(&output).unwrap();
    assert_eq!(reloaded.get_pages().len(), 1);
    let img_stream = reloaded
        .objects
        .values()
        .find_map(|o| {
            let s = o.as_stream().ok()?;
            (s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")).then_some(s)
        })
        .expect("image stream present");
    let new_w = img_stream.dict.get(b"Width").and_then(Object::as_i64).unwrap();
    assert!(new_w < 1700 && new_w >= 1000);
    assert_eq!(
        img_stream.dict.get(b"Filter").and_then(Object::as_name).unwrap(),
        b"DCTDecode"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn never_upscales_low_dpi_image() {
    let dir = test_dir("low_dpi");
    let input = dir.join("low.pdf");
    let output = dir.join("low_compressed.pdf");

    // 100x100 on 612x792 pt (~11 DPI) must never be upscaled to 130 DPI.
    let pixels = synthetic_rgb_pixels(100, 100);
    let mut doc = build_pdf_with_image(100, 100, 8, "DeviceRGB", None, pixels);
    doc.save(&input).unwrap();

    let res = compress_pdf(
        &input,
        &output,
        &CompressionOptions::default(),
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();

    assert_eq!(res.images_downsampled, 0);
    let reloaded = Document::load(&output).unwrap();
    let img_stream = reloaded
        .objects
        .values()
        .find_map(|o| {
            let s = o.as_stream().ok()?;
            (s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")).then_some(s)
        })
        .unwrap();
    assert_eq!(img_stream.dict.get(b"Width").and_then(Object::as_i64).unwrap(), 100);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn monochrome_scan_is_never_converted_to_jpeg() {
    let dir = test_dir("mono_scan");
    let input = dir.join("mono.pdf");
    let output = dir.join("mono_compressed.pdf");

    let w = 1700usize;
    let h = 2200usize;
    let row_bytes = w.div_ceil(8);
    let mut raw = vec![0xAAu8; row_bytes * h];
    // Add slight pattern variation so Flate compresses well after downsampling
    for (i, b) in raw.iter_mut().enumerate() {
        *b = if (i / row_bytes) % 3 == 0 { 0xFF } else { 0x0F };
    }

    let mut doc = build_pdf_with_image(w as u32, h as u32, 1, "DeviceGray", None, raw);
    doc.save(&input).unwrap();

    let res = compress_pdf(
        &input,
        &output,
        &CompressionOptions::default(),
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();

    assert_eq!(res.images_downsampled, 1);
    let reloaded = Document::load(&output).unwrap();
    let img_stream = reloaded
        .objects
        .values()
        .find_map(|o| {
            let s = o.as_stream().ok()?;
            (s.dict.get(b"Subtype").and_then(Object::as_name).ok() == Some(b"Image")).then_some(s)
        })
        .unwrap();
    assert_eq!(
        img_stream.dict.get(b"BitsPerComponent").and_then(Object::as_i64).unwrap(),
        1
    );
    assert_eq!(
        img_stream.dict.get(b"Filter").and_then(Object::as_name).unwrap(),
        b"FlateDecode"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn deduplicates_identical_streams() {
    let dir = test_dir("dedup");
    let input = dir.join("dup.pdf");
    let output = dir.join("dup_compressed.pdf");

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let payload = vec![b'A'; 4096];
    let compressed_payload = flate_bytes(&payload);

    let s1 = doc.add_object(Stream::new(
        dictionary! { "Filter" => "FlateDecode" },
        compressed_payload.clone(),
    ));
    let s2 = doc.add_object(Stream::new(
        dictionary! { "Filter" => "FlateDecode" },
        compressed_payload,
    ));

    let p1 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => s1,
    });
    let p2 = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        "Contents" => s2,
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![p1.into(), p2.into()],
            "Count" => 2,
        }),
    );
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(&input).unwrap();

    let res = compress_pdf(
        &input,
        &output,
        &CompressionOptions::default(),
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();

    assert!(res.deduplicated_streams >= 1);
    let reloaded = Document::load(&output).unwrap();
    assert_eq!(reloaded.get_pages().len(), 2);

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn handles_password_protected_pdf_and_zip_export() {
    let dir = test_dir("encrypted_zip");
    let input = dir.join("secret.pdf");
    let output = dir.join("secret_compressed.pdf");
    let zip_path = dir.join("bundle.zip");

    let pixels = synthetic_rgb_pixels(1200, 1200);
    let mut doc = build_pdf_with_image(1200, 1200, 8, "DeviceRGB", None, pixels);
    doc.trailer.set(
        "ID",
        Object::Array(vec![
            Object::string_literal("1234567890abcdef"),
            Object::string_literal("1234567890abcdef"),
        ]),
    );
    let state = EncryptionState::try_from(EncryptionVersion::V2 {
        document: &doc,
        owner_password: "owner",
        user_password: "secret",
        key_length: 128,
        permissions: Permissions::PRINTABLE,
    })
    .unwrap();
    doc.encrypt(&state).unwrap();
    doc.save(&input).unwrap();

    // Missing password -> PasswordRequired
    assert!(matches!(
        inspect_pdf(&input, None),
        Err(CompressionError::PasswordRequired)
    ));

    // Wrong password -> IncorrectPassword
    assert!(matches!(
        inspect_pdf(&input, Some("wrong")),
        Err(CompressionError::IncorrectPassword)
    ));

    // Correct password -> succeeds
    let info = inspect_pdf(&input, Some("secret")).unwrap();
    assert_eq!(info.page_count, 1);

    let res = compress_pdf(
        &input,
        &output,
        &CompressionOptions {
            level: 60,
            password: Some("secret".to_string()),
            use_zopfli: false,
        },
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();
    assert!(res.compressed_size < res.original_size);

    // Export to ZIP (F-09)
    export_zip(
        &[ZipEntry {
            source_path: output.clone(),
            archive_name: "secret_compressed.pdf".to_string(),
        }],
        &zip_path,
    )
    .unwrap();

    let zip_file = fs::File::open(&zip_path).unwrap();
    let mut archive = zip::ZipArchive::new(zip_file).unwrap();
    assert_eq!(archive.len(), 1);
    assert_eq!(
        archive.by_index(0).unwrap().name().unwrap().as_ref(),
        "secret_compressed.pdf"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn detects_digital_signature_warning() {
    let dir = test_dir("sig_warn");
    let input = dir.join("signed.pdf");

    let mut doc = Document::with_version("1.5");
    let pages_id = doc.new_object_id();
    let page_id = doc.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages_id,
        "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
    });
    doc.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        }),
    );
    let sig_field = doc.add_object(Dictionary::from_iter(vec![
        ("FT", Object::Name(b"Sig".to_vec())),
        ("T", Object::string_literal("Signature1")),
    ]));
    let catalog_id = doc.add_object(dictionary! {
        "Type" => "Catalog",
        "Pages" => pages_id,
        "AcroForm" => dictionary! { "Fields" => vec![sig_field.into()] },
    });
    doc.trailer.set("Root", catalog_id);
    doc.save(&input).unwrap();

    let info = inspect_pdf(&input, None).unwrap();
    assert!(info.has_digital_signature);
    assert!(!info.warnings.is_empty());

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn raster_mode_builds_compact_jpeg_pdf() {
    let dir = test_dir("raster_pdf");
    let input = dir.join("orig.pdf");
    let output = dir.join("orig_raster.pdf");

    // 35% raster preset must hit 96 DPI / JPEG Q70 matching 11zon.
    let r35 = raster_slider_to_params(35);
    assert_eq!(r35.target_dpi.round() as u32, 96);
    assert_eq!(r35.jpeg_quality, 70);

    let pixels = synthetic_rgb_pixels(1200, 1600);
    let mut doc = build_pdf_with_image(1200, 1600, 8, "DeviceRGB", None, pixels);
    doc.save(&input).unwrap();

    let w_px = 816u32;
    let h_px = 1248u32;
    let mut rgba = Vec::with_capacity((w_px * h_px * 4) as usize);
    for y in 0..h_px {
        for x in 0..w_px {
            rgba.push(((x + y) % 256) as u8);
            rgba.push(((x * 2) % 256) as u8);
            rgba.push(((y * 3) % 256) as u8);
            rgba.push(255);
        }
    }

    let res = build_rasterized_pdf(
        &input,
        &output,
        vec![RenderedPage {
            width_pt: 612.0,
            height_pt: 936.0,
            width_px: w_px,
            height_px: h_px,
            rgba_pixels: rgba,
        }],
        r35.jpeg_quality,
        vec![],
        &CancelToken::new(),
        |_| {},
    )
    .unwrap();

    assert!(!res.used_original_fallback);
    assert!(res.compressed_size < res.original_size);
    assert_eq!(res.page_count, 1);
    let reloaded = Document::load(&output).unwrap();
    assert_eq!(reloaded.get_pages().len(), 1);

    let _ = fs::remove_dir_all(&dir);
}
