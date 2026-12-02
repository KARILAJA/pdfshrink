use std::path::{Path, PathBuf};

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_bundled_pdfium)");
    println!("cargo::rustc-check-cfg=cfg(has_app_logo)");

    let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let workspace_root = manifest_dir
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();

    // Bundle PDFium DLL if present in vendor/
    let bundled_dll = if target_os == "windows" && target_arch == "x86_64" {
        Some(workspace_root.join("vendor/pdfium/win-x64/pdfium.dll"))
    } else {
        None
    };

    if let Some(src) = bundled_dll
        && src.exists()
    {
        println!("cargo::rerun-if-changed={}", src.display());
        println!("cargo::rustc-cfg=has_bundled_pdfium");
        println!("cargo::rustc-env=BUNDLED_PDFIUM_PATH={}", src.display());

        if let Ok(out_dir) = std::env::var("OUT_DIR") {
            let out_path = PathBuf::from(out_dir);
            if let Some(target_profile_dir) = out_path.ancestors().nth(3) {
                let dst = target_profile_dir.join("pdfium.dll");
                let _ = std::fs::copy(&src, &dst);
            }
        }
    }

    // Prepare app logo + Windows executable icon from logo/logo.png
    let logo_path = workspace_root.join("logo/logo.png");
    if logo_path.exists() {
        println!("cargo::rerun-if-changed={}", logo_path.display());
        println!("cargo::rustc-cfg=has_app_logo");
        println!("cargo::rustc-env=APP_LOGO_PATH={}", logo_path.display());

        if target_os == "windows"
            && let Ok(out_dir) = std::env::var("OUT_DIR")
        {
            let ico_path = PathBuf::from(out_dir).join("app_icon.ico");
            if build_square_ico(&logo_path, &ico_path).is_ok() {
                let mut res = winresource::WindowsResource::new();
                res.set_icon(ico_path.to_str().unwrap());
                if let Err(err) = res.compile() {
                    println!("cargo::warning=Failed to embed Windows icon: {err}");
                }
            }
        }
    }
}

fn build_square_ico(src_png: &Path, dst_ico: &Path) -> Result<(), Box<dyn std::error::Error>> {
    use image::imageops::{FilterType, overlay};
    use image::{DynamicImage, GenericImageView, RgbaImage};

    let img = image::open(src_png)?;
    let (w, h) = img.dimensions();
    let max_dim = w.max(h);

    // Center the logo on a transparent square canvas so the icon never stretches.
    let mut square = RgbaImage::new(max_dim, max_dim);
    let x_off = i64::from((max_dim - w) / 2);
    let y_off = i64::from((max_dim - h) / 2);
    overlay(&mut square, &img.to_rgba8(), x_off, y_off);

    let resized = DynamicImage::ImageRgba8(square).resize_exact(256, 256, FilterType::Lanczos3);
    resized.save_with_format(dst_ico, image::ImageFormat::Ico)?;
    Ok(())
}
