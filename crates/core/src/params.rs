use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// Cancellation handle shared between caller and compression pipeline.
#[derive(Clone, Debug, Default)]
pub struct CancelToken {
    flag: Arc<AtomicBool>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }
}

/// Compression strategy for a PDF document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CompressionMode {
    /// Preserves selectable text, vectors, links, and forms; optimizes images and streams.
    #[default]
    PreserveText,
    /// Rasterizes every page into a JPEG image (11zon-style maximum size reduction; text becomes image).
    RasterizePages,
}

/// Target DPI and JPEG quality derived from the 0-100 compression slider.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QualityParams {
    pub level: u8,
    pub target_dpi: f64,
    pub jpeg_quality: u8,
}

/// Maps the 0-100 compression slider to DPI target and JPEG quality using
/// piecewise linear interpolation anchored to the specification breakpoints.
pub fn slider_to_params(level: u8) -> QualityParams {
    // 0-20% -> 200 DPI / Q85, 21-40% -> 150 / 75, 41-60% -> 130 / 65 (default),
    // 61-80% -> 100 / 50, 81-100% -> 72 / 35.
    const KNOTS: [(f64, f64, f64); 6] = [
        (0.0, 200.0, 85.0),
        (20.0, 175.0, 80.0),
        (40.0, 150.0, 75.0),
        (60.0, 130.0, 65.0),
        (80.0, 100.0, 50.0),
        (100.0, 72.0, 35.0),
    ];
    interpolate_knots(level, &KNOTS)
}

/// Maps the 0-100 compression slider for 11zon-style page rasterization mode.
/// Calibrated so level 35% renders at ~96 DPI / JPEG Q70 (~400 KB on typical 3-page docs).
pub fn raster_slider_to_params(level: u8) -> QualityParams {
    const KNOTS: [(f64, f64, f64); 6] = [
        (0.0, 150.0, 85.0),
        (20.0, 120.0, 78.0),
        (35.0, 96.0, 70.0),
        (60.0, 84.0, 60.0),
        (80.0, 72.0, 48.0),
        (100.0, 60.0, 35.0),
    ];
    interpolate_knots(level, &KNOTS)
}

fn interpolate_knots(level: u8, knots: &[(f64, f64, f64)]) -> QualityParams {
    let clamped = level.min(100);
    let x = f64::from(clamped);
    let last = knots.last().copied().unwrap_or((100.0, 72.0, 35.0));
    let mut dpi = last.1;
    let mut q = last.2;

    for pair in knots.windows(2) {
        let (x0, d0, q0) = pair[0];
        let (x1, d1, q1) = pair[1];
        if x <= x1 {
            let t = (x - x0) / (x1 - x0);
            dpi = d0 + (d1 - d0) * t;
            q = q0 + (q1 - q0) * t;
            break;
        }
    }

    QualityParams {
        level: clamped,
        target_dpi: dpi,
        jpeg_quality: q.round().clamp(1.0, 100.0) as u8,
    }
}

/// Options controlling PDF compression behavior.
#[derive(Debug, Clone)]
pub struct CompressionOptions {
    /// Compression slider level in `0..=100` (default `60`).
    pub level: u8,
    /// Optional password for encrypted PDFs.
    pub password: Option<String>,
    /// Use Zopfli instead of standard Flate level 9 for non-image streams (slower, smaller).
    pub use_zopfli: bool,
}

impl Default for CompressionOptions {
    fn default() -> Self {
        Self {
            level: 60,
            password: None,
            use_zopfli: false,
        }
    }
}

/// Metadata and risk flags discovered when inspecting a PDF before compression.
#[derive(Debug, Clone)]
pub struct PdfInfo {
    pub file_size: u64,
    pub page_count: u32,
    pub is_encrypted: bool,
    pub needs_password: bool,
    pub has_digital_signature: bool,
    pub has_restricted_permissions: bool,
    pub image_count: usize,
    pub warnings: Vec<String>,
}

/// Pipeline stages reported to callers for progress UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompressionStage {
    Loading,
    Inventory,
    Images,
    Streams,
    Structure,
    Validating,
    Done,
}

/// Progress update emitted during compression of a single PDF.
#[derive(Debug, Clone)]
pub struct ProgressUpdate {
    pub stage: CompressionStage,
    pub fraction: f32,
    pub message: String,
}

/// Summary returned after compressing a PDF.
#[derive(Debug, Clone)]
pub struct CompressionResult {
    pub original_size: u64,
    pub compressed_size: u64,
    /// True when the compressed output was >= original size and the original file was kept (F-11).
    pub used_original_fallback: bool,
    pub page_count: u32,
    pub images_found: usize,
    pub images_reencoded: usize,
    pub images_downsampled: usize,
    pub images_skipped: usize,
    pub deduplicated_streams: usize,
    pub warnings: Vec<String>,
}

impl CompressionResult {
    /// Percentage saved in `0.0..=100.0`. Returns `0.0` when fallback was used.
    pub fn savings_percent(&self) -> f64 {
        if self.original_size == 0 || self.compressed_size >= self.original_size {
            return 0.0;
        }
        let saved = self.original_size - self.compressed_size;
        (saved as f64 / self.original_size as f64) * 100.0
    }
}
