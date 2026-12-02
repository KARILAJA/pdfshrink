#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod pdfium_preview;
mod theme;
mod worker;

use std::sync::Arc;

use app::PdfShrinkApp;
use eframe::egui;

#[cfg(has_app_logo)]
const APP_LOGO_BYTES: &[u8] = include_bytes!(env!("APP_LOGO_PATH"));

fn main() -> eframe::Result<()> {
    let mut viewport = egui::ViewportBuilder::default()
        .with_inner_size([1200.0, 820.0])
        .with_min_inner_size([920.0, 640.0])
        .with_drag_and_drop(true);

    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "PdfShrink - Kompres PDF Offline",
        native_options,
        Box::new(|cc| Ok(Box::new(PdfShrinkApp::new(cc)))),
    )
}

pub fn load_header_logo() -> Option<egui::ColorImage> {
    #[cfg(has_app_logo)]
    {
        use image::imageops::FilterType;
        let img = image::load_from_memory(APP_LOGO_BYTES).ok()?;
        let resized = img.resize(180, 96, FilterType::Lanczos3);
        let rgba = resized.to_rgba8();
        let (w, h) = rgba.dimensions();
        return Some(egui::ColorImage::from_rgba_unmultiplied(
            [w as usize, h as usize],
            rgba.as_raw(),
        ));
    }
    #[cfg(not(has_app_logo))]
    None
}

fn load_window_icon() -> Option<egui::IconData> {
    #[cfg(has_app_logo)]
    {
        use image::imageops::{FilterType, overlay};
        use image::{DynamicImage, GenericImageView, RgbaImage};

        let img = image::load_from_memory(APP_LOGO_BYTES).ok()?;
        let (w, h) = img.dimensions();
        let max_dim = w.max(h);
        let mut square = RgbaImage::new(max_dim, max_dim);
        overlay(
            &mut square,
            &img.to_rgba8(),
            i64::from((max_dim - w) / 2),
            i64::from((max_dim - h) / 2),
        );
        let icon = DynamicImage::ImageRgba8(square)
            .resize_exact(64, 64, FilterType::Lanczos3)
            .to_rgba8();
        let (iw, ih) = icon.dimensions();
        return Some(egui::IconData {
            rgba: icon.into_raw(),
            width: iw,
            height: ih,
        });
    }
    #[cfg(not(has_app_logo))]
    None
}
