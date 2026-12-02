use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use eframe::egui;
use pdfium_render::prelude::*;

#[cfg(has_bundled_pdfium)]
const BUNDLED_PDFIUM_BYTES: &[u8] = include_bytes!(env!("BUNDLED_PDFIUM_PATH"));

static PDFIUM_LIB_PATH: OnceLock<Result<Option<PathBuf>, String>> = OnceLock::new();

fn resolve_pdfium_library() -> Result<Option<&'static Path>, String> {
    let res = PDFIUM_LIB_PATH.get_or_init(|| {
        // 1. Check beside the running executable first.
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
        {
            let beside_exe = Pdfium::pdfium_platform_library_name_at_path(exe_dir);
            if beside_exe.exists() {
                return Ok(Some(beside_exe));
            }
        }

        // 2. Extract embedded bundled PDFium if compiled in (keeps single-binary distribution working).
        #[cfg(has_bundled_pdfium)]
        {
            if let Ok(extracted) = extract_bundled_pdfium() {
                return Ok(Some(extracted));
            }
        }

        // 3. Fallback to system library lookup.
        Ok(None)
    });

    match res {
        Ok(Some(path)) => Ok(Some(path.as_path())),
        Ok(None) => Ok(None),
        Err(e) => Err(e.clone()),
    }
}

#[cfg(has_bundled_pdfium)]
fn extract_bundled_pdfium() -> Result<PathBuf, String> {
    let base_dir = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("PdfShrink")
        .join("pdfium-8193");

    std::fs::create_dir_all(&base_dir).map_err(|e| e.to_string())?;
    let dll_path = base_dir.join(Pdfium::pdfium_platform_library_name());

    let needs_write = match std::fs::metadata(&dll_path) {
        Ok(meta) => meta.len() != BUNDLED_PDFIUM_BYTES.len() as u64,
        Err(_) => true,
    };

    if needs_write {
        std::fs::write(&dll_path, BUNDLED_PDFIUM_BYTES).map_err(|e| e.to_string())?;
    }

    Ok(dll_path)
}

static PDFIUM_INIT_LOCK: Mutex<()> = Mutex::new(());

fn open_pdfium() -> Result<Pdfium, String> {
    let _guard = PDFIUM_INIT_LOCK.lock().unwrap();
    let bind_res = match resolve_pdfium_library()? {
        Some(path) => Pdfium::bind_to_library(path),
        None => Pdfium::bind_to_system_library(),
    };

    match bind_res {
        Ok(bindings) => Ok(Pdfium::new(bindings)),
        Err(PdfiumError::PdfiumLibraryBindingsAlreadyInitialized) => Ok(Pdfium::default()),
        Err(e) => Err(format!("Gagal memuat PDFium: {e}")),
    }
}

/// Renders a single PDF page to an `egui::ColorImage` using the bundled PDFium library.
pub fn render_pdf_page(
    path: &Path,
    page_index: u16,
    max_width_px: i32,
    password: Option<&str>,
) -> Result<(egui::ColorImage, u16), String> {
    let pdfium = open_pdfium()?;
    let document = pdfium
        .load_pdf_from_file(path, password)
        .map_err(|e| format!("Gagal membuka PDF untuk pratinjau: {e}"))?;

    let pages = document.pages();
    let total_pages = pages.len();
    if total_pages == 0 {
        return Err("PDF tidak memiliki halaman".to_string());
    }

    let safe_index = (page_index as i32).min(total_pages.saturating_sub(1));
    let page = pages
        .get(safe_index)
        .map_err(|e| format!("Gagal membaca halaman {}: {e}", safe_index + 1))?;

    let config = PdfRenderConfig::new()
        .set_target_width(max_width_px.max(200))
        .set_maximum_height((max_width_px * 2).max(400))
        .render_form_data(true);

    let bitmap = page
        .render_with_config(&config)
        .map_err(|e| format!("Gagal merender halaman: {e}"))?;

    let w = bitmap.width() as usize;
    let h = bitmap.height() as usize;
    let rgba = bitmap.as_rgba_bytes();

    if rgba.len() < w * h * 4 {
        return Err("Buffer bitmap PDFium tidak lengkap".to_string());
    }

    let color_image = egui::ColorImage::from_rgba_unmultiplied([w, h], &rgba[..w * h * 4]);
    Ok((color_image, total_pages.max(0) as u16))
}

/// Renders all pages of a PDF at `target_dpi` into `RenderedPage` buffers for 11zon-style rasterization.
pub fn rasterize_pdf_pages<F>(
    path: &Path,
    target_dpi: f64,
    password: Option<&str>,
    cancel: &compresspdf_core::CancelToken,
    mut on_page: F,
) -> Result<Vec<compresspdf_core::RenderedPage>, compresspdf_core::CompressionError>
where
    F: FnMut(u16, u16),
{
    let pdfium = open_pdfium().map_err(compresspdf_core::CompressionError::Pdf)?;
    let document = pdfium
        .load_pdf_from_file(path, password)
        .map_err(|e| map_pdfium_load_error(e, password.is_some()))?;

    let pages = document.pages();
    let total = pages.len().max(0) as u16;
    let mut rendered = Vec::with_capacity(total as usize);

    for idx in 0..total {
        if cancel.is_cancelled() {
            return Err(compresspdf_core::CompressionError::Cancelled);
        }
        on_page(idx + 1, total);

        let page = pages
            .get(idx as i32)
            .map_err(|e| compresspdf_core::CompressionError::Pdf(e.to_string()))?;

        let width_pt = page.width().value.max(1.0);
        let height_pt = page.height().value.max(1.0);
        let width_px = ((f64::from(width_pt) / 72.0 * target_dpi).round() as i32).max(16);
        let height_px = ((f64::from(height_pt) / 72.0 * target_dpi).round() as i32).max(16);

        let config = PdfRenderConfig::new()
            .set_fixed_size(width_px, height_px)
            .render_form_data(true);

        let bitmap = page
            .render_with_config(&config)
            .map_err(|e| compresspdf_core::CompressionError::Pdf(e.to_string()))?;

        let actual_w = bitmap.width() as u32;
        let actual_h = bitmap.height() as u32;
        let rgba = bitmap.as_rgba_bytes();

        rendered.push(compresspdf_core::RenderedPage {
            width_pt,
            height_pt,
            width_px: actual_w,
            height_px: actual_h,
            rgba_pixels: rgba,
        });
    }

    Ok(rendered)
}

fn map_pdfium_load_error(
    err: PdfiumError,
    password_supplied: bool,
) -> compresspdf_core::CompressionError {
    let msg = err.to_string();
    if msg.to_ascii_lowercase().contains("password") {
        if password_supplied {
            compresspdf_core::CompressionError::IncorrectPassword
        } else {
            compresspdf_core::CompressionError::PasswordRequired
        }
    } else {
        compresspdf_core::CompressionError::Pdf(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::{rasterize_pdf_pages, render_pdf_page};

    #[test]
    fn bundled_pdfium_renders_page() {
        let dir = std::env::temp_dir().join("compresspdf_pdfium_test");
        let _ = std::fs::create_dir_all(&dir);
        let pdf_path = dir.join("sample.pdf");

        let minimal_pdf = b"%PDF-1.4
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 936] >> endobj
xref
0 4
0000000000 65535 f 
0000000009 00000 n 
0000000058 00000 n 
0000000115 00000 n 
trailer << /Size 4 /Root 1 0 R >>
startxref
190
%%EOF
";
        std::fs::write(&pdf_path, minimal_pdf).unwrap();
        let (img, pages) = render_pdf_page(&pdf_path, 0, 200, None).expect("PDFium render failed");
        assert_eq!(pages, 1);
        assert!(img.resolution()[0] > 0 && img.resolution()[1] > 0);

        // Verify 96 DPI rasterization on 612x936 pt yields 816x1248 px (matching 11zon).
        let raster_pages = rasterize_pdf_pages(
            &pdf_path,
            96.0,
            None,
            &compresspdf_core::CancelToken::new(),
            |_, _| {},
        )
        .expect("PDFium rasterization failed");
        assert_eq!(raster_pages.len(), 1);
        assert_eq!(raster_pages[0].width_px, 816);
        assert_eq!(raster_pages[0].height_px, 1248);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
