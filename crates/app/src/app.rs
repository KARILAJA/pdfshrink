use std::collections::HashMap;
use std::path::{Path, PathBuf};

use compresspdf_core::{
    CancelToken, CompressionError, CompressionMode, CompressionResult, PdfInfo, ZipEntry,
    raster_slider_to_params, slider_to_params,
};
use eframe::egui::{self, CornerRadius, Stroke};

use crate::theme::{
    IconKind, Palette, apply_theme, card_frame, danger_button, draw_dashed_rect, icon_button,
    pill_badge, primary_button, secondary_button, warning_alert,
};
use crate::worker::{BackgroundWorkers, CompressJob, PreviewKey, WorkerEvent};

#[derive(Debug, Clone, PartialEq, Eq)]
enum FileStatus {
    Inspecting,
    NeedsPassword { wrong_attempt: bool },
    Ready,
    Compressing { fraction: u16, message: String },
    Done,
    KeptOriginal,
    Cancelled,
    Failed(String),
}

struct PdfEntry {
    id: u64,
    input_path: PathBuf,
    file_name: String,
    original_size: u64,
    info: Option<PdfInfo>,
    password: Option<String>,
    status: FileStatus,
    output_path: Option<PathBuf>,
    result: Option<CompressionResult>,
    warnings: Vec<String>,
}

struct PreviewState {
    key: Option<PreviewKey>,
    texture: Option<egui::TextureHandle>,
    total_pages: u16,
    loading: bool,
    error: Option<String>,
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            key: None,
            texture: None,
            total_pages: 0,
            loading: false,
            error: None,
        }
    }
}

struct PasswordPrompt {
    file_id: u64,
    file_name: String,
    input: String,
    wrong_attempt: bool,
}

pub struct PdfShrinkApp {
    workers: BackgroundWorkers,
    next_id: u64,
    files: Vec<PdfEntry>,
    selected_id: Option<u64>,
    preview_page: u16,
    preview_compressed: bool,
    /// `None` = Fit to preview stage; `Some(factor)` = explicit zoom multiplier relative to fit size.
    preview_zoom: Option<f32>,
    preview: PreviewState,
    preview_cache: HashMap<PreviewKey, (egui::TextureHandle, u16)>,

    compression_level: u8,
    compression_mode: CompressionMode,
    use_zopfli: bool,
    custom_output_dir: Option<PathBuf>,
    dark_mode: bool,

    is_compressing: bool,
    cancel_token: Option<CancelToken>,
    password_prompt: Option<PasswordPrompt>,
    status_banner: Option<(bool, String)>,
    logo_texture: Option<egui::TextureHandle>,
}

impl PdfShrinkApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let dark_mode = false;
        apply_theme(&cc.egui_ctx, dark_mode);

        let logo_texture = crate::load_header_logo().map(|img| {
            cc.egui_ctx
                .load_texture("app_logo", img, egui::TextureOptions::LINEAR)
        });

        Self {
            workers: BackgroundWorkers::spawn(cc.egui_ctx.clone()),
            next_id: 1,
            files: Vec::new(),
            selected_id: None,
            preview_page: 0,
            preview_compressed: false,
            preview_zoom: None,
            preview: PreviewState::default(),
            preview_cache: HashMap::new(),
            compression_level: 60,
            compression_mode: CompressionMode::PreserveText,
            use_zopfli: false,
            custom_output_dir: None,
            dark_mode,
            is_compressing: false,
            cancel_token: None,
            password_prompt: None,
            status_banner: None,
            logo_texture,
        }
    }

    fn drain_worker_events(&mut self, ctx: &egui::Context) {
        while let Some(event) = self.workers.try_recv() {
            match event {
                WorkerEvent::Inspected { file_id, result } => {
                    if let Some(entry) = self.files.iter_mut().find(|f| f.id == file_id) {
                        match result {
                            Ok(info) => {
                                entry.original_size = info.file_size;
                                entry.warnings = info.warnings.clone();
                                entry.info = Some(info);
                                entry.status = FileStatus::Ready;
                                if self.selected_id == Some(file_id) {
                                    self.preview_page = 0;
                                    self.request_active_preview();
                                }
                            }
                            Err(CompressionError::PasswordRequired) => {
                                entry.status = FileStatus::NeedsPassword {
                                    wrong_attempt: false,
                                };
                                self.open_password_prompt(file_id, false);
                            }
                            Err(CompressionError::IncorrectPassword) => {
                                entry.status = FileStatus::NeedsPassword {
                                    wrong_attempt: true,
                                };
                                self.open_password_prompt(file_id, true);
                            }
                            Err(err) => {
                                entry.status = FileStatus::Failed(err.to_string());
                            }
                        }
                    }
                }
                WorkerEvent::PreviewReady { key, result } => match result {
                    Ok((color_img, total_pages)) => {
                        let tex = ctx.load_texture(
                            format!(
                                "preview_{}_{}_{}",
                                key.file_id, key.is_compressed, key.page_index
                            ),
                            color_img,
                            egui::TextureOptions::LINEAR,
                        );
                        self.preview_cache
                            .insert(key.clone(), (tex.clone(), total_pages));
                        if self.preview.key.as_ref() == Some(&key) {
                            self.preview.texture = Some(tex);
                            self.preview.total_pages = total_pages;
                            self.preview.loading = false;
                            self.preview.error = None;
                        }
                    }
                    Err(err) => {
                        if self.preview.key.as_ref() == Some(&key) {
                            self.preview.loading = false;
                            self.preview.error = Some(err);
                        }
                    }
                },
                WorkerEvent::FileStarted { file_id } => {
                    if let Some(entry) = self.files.iter_mut().find(|f| f.id == file_id) {
                        entry.status = FileStatus::Compressing {
                            fraction: 0,
                            message: "Memulai...".to_string(),
                        };
                    }
                }
                WorkerEvent::FileProgress { file_id, progress } => {
                    if let Some(entry) = self.files.iter_mut().find(|f| f.id == file_id) {
                        entry.status = FileStatus::Compressing {
                            fraction: (progress.fraction.clamp(0.0, 1.0) * 1000.0) as u16,
                            message: progress.message,
                        };
                    }
                }
                WorkerEvent::FileFinished {
                    file_id,
                    output_path,
                    result,
                } => {
                    if let Some(entry) = self.files.iter_mut().find(|f| f.id == file_id) {
                        match result {
                            Ok(res) => {
                                entry.warnings = res.warnings.clone();
                                entry.output_path = Some(output_path);
                                entry.status = if res.used_original_fallback {
                                    FileStatus::KeptOriginal
                                } else {
                                    FileStatus::Done
                                };
                                entry.result = Some(res);
                                self.preview_cache
                                    .retain(|k, _| !(k.file_id == file_id && k.is_compressed));
                                if self.selected_id == Some(file_id) && self.preview_compressed {
                                    self.request_active_preview();
                                }
                            }
                            Err(CompressionError::Cancelled) => {
                                entry.status = FileStatus::Cancelled;
                            }
                            Err(err) => {
                                entry.status = FileStatus::Failed(err.to_string());
                            }
                        }
                    }
                }
                WorkerEvent::BatchFinished { cancelled } => {
                    self.is_compressing = false;
                    self.cancel_token = None;
                    if cancelled {
                        for entry in &mut self.files {
                            if matches!(entry.status, FileStatus::Compressing { .. }) {
                                entry.status = FileStatus::Cancelled;
                            }
                        }
                        self.status_banner = Some((false, "Kompresi dibatalkan.".to_string()));
                    } else {
                        self.status_banner =
                            Some((true, "Semua file selesai diproses.".to_string()));
                    }
                }
                WorkerEvent::ZipFinished { output_zip, result } => match result {
                    Ok(()) => {
                        self.status_banner = Some((
                            true,
                            format!("ZIP berhasil disimpan ke {}", output_zip.display()),
                        ));
                    }
                    Err(err) => {
                        self.status_banner =
                            Some((false, format!("Gagal mengekspor ZIP: {err}")));
                    }
                },
            }
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut added_any = false;
        for path in paths {
            if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| !e.eq_ignore_ascii_case("pdf"))
                .unwrap_or(true)
            {
                continue;
            }
            if self.files.iter().any(|f| f.input_path == path) {
                continue;
            }

            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("dokumen.pdf")
                .to_string();
            let original_size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let id = self.next_id;
            self.next_id += 1;

            self.files.push(PdfEntry {
                id,
                input_path: path.clone(),
                file_name,
                original_size,
                info: None,
                password: None,
                status: FileStatus::Inspecting,
                output_path: None,
                result: None,
                warnings: Vec::new(),
            });

            self.workers.inspect(id, path, None);
            if self.selected_id.is_none() {
                self.selected_id = Some(id);
            }
            added_any = true;
        }

        if added_any {
            self.status_banner = None;
        }
    }

    fn open_password_prompt(&mut self, file_id: u64, wrong_attempt: bool) {
        if let Some(entry) = self.files.iter().find(|f| f.id == file_id) {
            self.password_prompt = Some(PasswordPrompt {
                file_id,
                file_name: entry.file_name.clone(),
                input: String::new(),
                wrong_attempt,
            });
        }
    }

    fn request_active_preview(&mut self) {
        let Some(selected_id) = self.selected_id else {
            self.preview = PreviewState::default();
            return;
        };
        let Some(entry) = self.files.iter().find(|f| f.id == selected_id) else {
            self.preview = PreviewState::default();
            return;
        };

        if matches!(
            entry.status,
            FileStatus::Inspecting | FileStatus::NeedsPassword { .. }
        ) {
            self.preview = PreviewState::default();
            return;
        }

        let use_compressed = self.preview_compressed && entry.output_path.is_some();
        let path = if use_compressed {
            entry.output_path.clone().unwrap()
        } else {
            entry.input_path.clone()
        };

        let key = PreviewKey {
            file_id: entry.id,
            is_compressed: use_compressed,
            page_index: self.preview_page,
        };

        if let Some((tex, total_pages)) = self.preview_cache.get(&key) {
            self.preview = PreviewState {
                key: Some(key),
                texture: Some(tex.clone()),
                total_pages: *total_pages,
                loading: false,
                error: None,
            };
            return;
        }

        if self.preview.key.as_ref().map(|k| k.file_id) != Some(entry.id) {
            self.preview.texture = None;
        }
        self.preview.key = Some(key.clone());
        self.preview.loading = true;
        self.preview.error = None;
        let pw = if use_compressed {
            None
        } else {
            entry.password.clone()
        };
        self.workers
            .request_preview(key, path, self.preview_page, 1520, pw);
    }

    fn start_compression(&mut self) {
        if self.is_compressing {
            return;
        }

        let mut jobs = Vec::new();
        for entry in &mut self.files {
            if matches!(
                entry.status,
                FileStatus::NeedsPassword { .. } | FileStatus::Inspecting
            ) {
                continue;
            }
            let out_path =
                compute_output_path(&entry.input_path, self.custom_output_dir.as_deref());
            let base_warnings = entry
                .info
                .as_ref()
                .map(|i| i.warnings.clone())
                .unwrap_or_default();
            jobs.push(CompressJob {
                file_id: entry.id,
                input_path: entry.input_path.clone(),
                output_path: out_path,
                password: entry.password.clone(),
                base_warnings,
            });
        }

        if jobs.is_empty() {
            self.status_banner = Some((
                false,
                "Tidak ada file siap dikompres (periksa file berpassword atau yang masih dimuat)."
                    .to_string(),
            ));
            return;
        }

        let cancel = CancelToken::new();
        self.cancel_token = Some(cancel.clone());
        self.is_compressing = true;
        self.status_banner = None;
        self.workers.compress_batch(
            jobs,
            self.compression_level,
            self.compression_mode,
            self.use_zopfli,
            cancel,
        );
    }

    fn trigger_zip_export(&mut self) {
        let entries: Vec<ZipEntry> = self
            .files
            .iter()
            .filter_map(|f| {
                let out = f.output_path.as_ref()?;
                if !out.exists() {
                    return None;
                }
                let archive_name = out
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("compressed.pdf")
                    .to_string();
                Some(ZipEntry {
                    source_path: out.clone(),
                    archive_name,
                })
            })
            .collect();

        if entries.is_empty() {
            self.status_banner = Some((
                false,
                "Belum ada file hasil kompresi untuk diekspor ke ZIP.".to_string(),
            ));
            return;
        }

        if let Some(zip_path) = rfd::FileDialog::new()
            .add_filter("ZIP Archive", &["zip"])
            .set_file_name("pdf_compressed_bundle.zip")
            .save_file()
        {
            self.workers.export_zip(entries, zip_path);
        }
    }

    fn handle_drag_and_drop(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        if !dropped.is_empty() {
            let paths: Vec<PathBuf> = dropped.into_iter().map(|f| f.path().to_path_buf()).collect();
            self.add_paths(paths);
        }
    }
}

impl eframe::App for PdfShrinkApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.drain_worker_events(&ctx);
        self.handle_drag_and_drop(&ctx);

        let p = Palette::for_mode(self.dark_mode);

        // Top Command Bar
        let top_bg = if self.dark_mode {
            p.surface_container_low
        } else {
            p.surface_container_lowest
        };
        egui::Panel::top("top_command_bar")
            .frame(
                egui::Frame::new()
                    .fill(top_bg)
                    .stroke(Stroke::new(1.0, p.outline_variant))
                    .inner_margin(egui::Margin::symmetric(16, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Brand block with logo.png
                    if let Some(logo) = &self.logo_texture {
                        let logo_res = logo.resolution_vec2();
                        let h = 36.0;
                        let w = h * (logo_res.x / logo_res.y.max(1.0));
                        ui.image(egui::load::SizedTexture::new(
                            logo.id(),
                            egui::vec2(w, h),
                        ));
                    } else {
                        let (badge_rect, _) =
                            ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::hover());
                        ui.painter()
                            .rect_filled(badge_rect, CornerRadius::same(4), p.primary);
                        ui.painter().text(
                            badge_rect.center(),
                            egui::Align2::CENTER_CENTER,
                            "><",
                            egui::FontId::monospace(14.0),
                            p.on_primary,
                        );
                    }

                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(
                            egui::RichText::new("PdfShrink")
                                .color(p.on_surface)
                                .size(16.0)
                                .strong(),
                        );
                        ui.label(
                            egui::RichText::new("Kompres PDF Offline")
                                .color(p.on_surface_variant)
                                .size(11.0),
                        );
                    });

                    ui.add_space(6.0);
                    ui.separator();
                    ui.add_space(6.0);

                    // Primary file actions
                    if ui
                        .add_enabled(!self.is_compressing, primary_button("+ Tambah PDF", p))
                        .clicked()
                        && let Some(paths) = rfd::FileDialog::new()
                            .add_filter("PDF Documents", &["pdf", "PDF"])
                            .pick_files()
                    {
                        self.add_paths(paths);
                    }

                    if ui
                        .add_enabled(
                            !self.is_compressing && !self.files.is_empty(),
                            secondary_button("Hapus Semua", p, self.dark_mode),
                        )
                        .clicked()
                    {
                        self.files.clear();
                        self.selected_id = None;
                        self.preview = PreviewState::default();
                        self.preview_cache.clear();
                        self.status_banner = None;
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let theme_icon = if self.dark_mode {
                            IconKind::Sun
                        } else {
                            IconKind::Moon
                        };
                        let theme_tip = if self.dark_mode {
                            "Ganti ke Tema Terang"
                        } else {
                            "Ganti ke Tema Gelap"
                        };
                        if icon_button(ui, theme_icon, p, self.dark_mode, false)
                            .on_hover_text(theme_tip)
                            .clicked()
                        {
                            self.dark_mode = !self.dark_mode;
                            apply_theme(&ctx, self.dark_mode);
                        }

                        // Output folder pill
                        let pill_bg = if self.dark_mode {
                            p.surface_container
                        } else {
                            p.surface_container_low
                        };
                        egui::Frame::new()
                            .fill(pill_bg)
                            .stroke(Stroke::new(1.0, p.outline_variant))
                            .corner_radius(CornerRadius::same(4))
                            .inner_margin(egui::Margin::symmetric(10, 4))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    if self.custom_output_dir.is_some()
                                        && ui
                                            .add_enabled(
                                                !self.is_compressing,
                                                secondary_button("Reset", p, self.dark_mode),
                                            )
                                            .clicked()
                                    {
                                        self.custom_output_dir = None;
                                    }
                                    if ui
                                        .add_enabled(
                                            !self.is_compressing,
                                            secondary_button("Ubah Folder...", p, self.dark_mode),
                                        )
                                        .clicked()
                                        && let Some(dir) = rfd::FileDialog::new().pick_folder()
                                    {
                                        self.custom_output_dir = Some(dir);
                                    }

                                    let folder_val = match &self.custom_output_dir {
                                        Some(dir) => dir.display().to_string(),
                                        None => "Sama dengan file asli".to_string(),
                                    };
                                    ui.label(
                                        egui::RichText::new(folder_val)
                                            .color(p.on_surface)
                                            .size(12.0),
                                    );
                                    ui.label(
                                        egui::RichText::new("Folder Output:")
                                            .color(p.on_surface_variant)
                                            .size(12.0),
                                    );
                                });
                            });
                    });
                });
            });

        // Main 2-Column Workspace
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ui, |ui| {
                if let Some((ok, msg)) = &self.status_banner {
                    let (bg, fg) = if *ok {
                        (p.success_container, p.on_success_container)
                    } else {
                        (p.error_container, p.on_error_container)
                    };
                    egui::Frame::new()
                        .fill(bg)
                        .stroke(Stroke::new(1.0, p.outline_variant))
                        .corner_radius(CornerRadius::same(4))
                        .inner_margin(egui::Margin::symmetric(12, 8))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(egui::RichText::new(msg).color(fg).size(12.0).strong());
                        });
                    ui.add_space(12.0);
                }

                let avail_w = ui.available_width();
                let avail_h = ui.available_height();
                let gap = 16.0;
                let left_w = ((avail_w - gap) * 0.52).max(320.0);
                let right_w = (avail_w - gap - left_w).max(300.0);

                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    // Left Column: File Queue (52%)
                    ui.allocate_ui_with_layout(
                        egui::vec2(left_w, avail_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            self.render_left_column(ui, p, avail_h);
                        },
                    );

                    // Right Column: Compression Inspector + Live PDF Preview (48%)
                    ui.allocate_ui_with_layout(
                        egui::vec2(right_w, avail_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            self.render_right_column(ui, p);
                        },
                    );
                });
            });

        // Drag-and-drop overlay indicator
        let hovering_files = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if hovering_files {
            egui::Area::new(ui.make_persistent_id("drop_overlay"))
                .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
                .show(&ctx, |ui| {
                    egui::Frame::new()
                        .fill(p.primary)
                        .stroke(Stroke::new(2.0, p.on_primary))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(24, 18))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new("Lepaskan file PDF di sini untuk ditambahkan")
                                    .color(p.on_primary)
                                    .size(16.0)
                                    .strong(),
                            );
                        });
                });
        }

        self.render_password_modal(&ctx, p);
    }
}

impl PdfShrinkApp {
    fn render_left_column(&mut self, ui: &mut egui::Ui, p: Palette, avail_h: f32) {
        card_frame(p, self.dark_mode).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Subtract card_frame vertical inner_margin (16*2) + stroke (1*2) = 34px so outer card fits avail_h.
            ui.set_min_height((avail_h - 34.0).max(200.0));

            // Queue Summary Header
            let total_orig: u64 = self.files.iter().map(|f| f.original_size).sum();
            let completed: Vec<&PdfEntry> =
                self.files.iter().filter(|f| f.result.is_some()).collect();

            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Antrean Dokumen")
                        .color(p.on_surface)
                        .size(14.0)
                        .strong(),
                );
                pill_badge(
                    ui,
                    &format!("{} file · {}", self.files.len(), format_bytes(total_orig)),
                    p.surface_container,
                    p.on_surface_variant,
                    None,
                );

                if !completed.is_empty() {
                    let comp_orig: u64 = completed.iter().map(|f| f.original_size).sum();
                    let comp_new: u64 = completed
                        .iter()
                        .filter_map(|f| f.result.as_ref().map(|r| r.compressed_size))
                        .sum();
                    let saved_pct = if comp_orig > 0 && comp_new < comp_orig {
                        ((comp_orig - comp_new) as f64 / comp_orig as f64) * 100.0
                    } else {
                        0.0
                    };
                    pill_badge(
                        ui,
                        &format!("{} (-{:.1}%)", format_bytes(comp_new), saved_pct),
                        p.success_container,
                        p.on_success_container,
                        None,
                    );
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new("100% offline")
                            .color(p.primary)
                            .size(11.0)
                            .strong(),
                    );
                });
            });

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            let dropzone_reserve = 92.0;
            let list_max_h = (ui.available_height() - dropzone_reserve).max(120.0);

            let mut remove_id: Option<u64> = None;
            let mut select_id: Option<u64> = None;
            let mut ask_pw_id: Option<(u64, bool)> = None;
            let mut save_as_target: Option<(PathBuf, String)> = None;

            egui::ScrollArea::vertical()
                .max_height(list_max_h)
                .show(ui, |ui| {
                    if self.files.is_empty() {
                        ui.add_space(28.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                egui::RichText::new("Belum ada file PDF di antrean")
                                    .color(p.on_surface_variant)
                                    .size(13.0)
                                    .strong(),
                            );
                            ui.label(
                                egui::RichText::new(
                                    "Klik '+ Tambah PDF' atau seret file ke area di bawah.",
                                )
                                .color(p.on_surface_variant)
                                .size(12.0),
                            );
                        });
                        ui.add_space(28.0);
                    } else {
                        for entry in &self.files {
                            let is_selected = self.selected_id == Some(entry.id);
                            let card_bg = if is_selected {
                                p.surface_variant
                            } else if self.dark_mode {
                                p.surface_container
                            } else {
                                p.surface_container_lowest
                            };
                            let card_border = if is_selected {
                                Stroke::new(1.5, p.primary)
                            } else {
                                Stroke::new(1.0, p.outline_variant)
                            };

                            let card_scope = ui.scope_builder(
                                egui::UiBuilder::new()
                                    .id_salt(("pdf_card", entry.id))
                                    .sense(egui::Sense::click()),
                                |ui| {
                                    egui::Frame::new()
                                        .fill(card_bg)
                                        .stroke(card_border)
                                        .corner_radius(CornerRadius::same(4))
                                        .inner_margin(egui::Margin::same(12))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());

                                            ui.horizontal(|ui| {
                                                // Left 36x36 PDF icon badge
                                                let (icon_rect, _) = ui.allocate_exact_size(
                                                    egui::vec2(36.0, 36.0),
                                                    egui::Sense::hover(),
                                                );
                                                let (icon_bg, icon_fg) = if is_selected {
                                                    (p.primary, p.on_primary)
                                                } else {
                                                    (
                                                        if self.dark_mode {
                                                            p.surface_container_high
                                                        } else {
                                                            p.surface_container
                                                        },
                                                        p.on_surface_variant,
                                                    )
                                                };
                                                ui.painter().rect_filled(
                                                    icon_rect,
                                                    CornerRadius::same(4),
                                                    icon_bg,
                                                );
                                                ui.painter().text(
                                                    icon_rect.center(),
                                                    egui::Align2::CENTER_CENTER,
                                                    "PDF",
                                                    egui::FontId::monospace(10.0),
                                                    icon_fg,
                                                );

                                                ui.vertical(|ui| {
                                                    ui.horizontal(|ui| {
                                                        let name_w =
                                                            (ui.available_width() - 36.0).max(80.0);
                                                        ui.allocate_ui(
                                                            egui::vec2(name_w, 22.0),
                                                            |ui| {
                                                                ui.add(
                                                                    egui::Label::new(
                                                                        egui::RichText::new(
                                                                            &entry.file_name,
                                                                        )
                                                                        .color(p.on_surface)
                                                                        .size(13.0)
                                                                        .strong(),
                                                                    )
                                                                    .truncate(),
                                                                );
                                                            },
                                                        );
                                                        ui.with_layout(
                                                            egui::Layout::right_to_left(
                                                                egui::Align::Center,
                                                            ),
                                                            |ui| {
                                                                let trash_resp = ui.add_enabled_ui(
                                                                    !self.is_compressing,
                                                                    |ui| {
                                                                        icon_button(
                                                                            ui,
                                                                            IconKind::Trash,
                                                                            p,
                                                                            self.dark_mode,
                                                                            true,
                                                                        )
                                                                        .on_hover_text(
                                                                            "Hapus dari antrean",
                                                                        )
                                                                    },
                                                                );
                                                                if trash_resp.inner.clicked() {
                                                                    remove_id = Some(entry.id);
                                                                }
                                                            },
                                                        );
                                                    });

                                                    ui.horizontal_wrapped(|ui| {
                                                        let pages_text = entry
                                                            .info
                                                            .as_ref()
                                                            .map(|i| {
                                                                format!("{} halaman", i.page_count)
                                                            })
                                                            .unwrap_or_else(|| {
                                                                "- halaman".to_string()
                                                            });
                                                        ui.label(
                                                            egui::RichText::new(format!(
                                                                "{} · {}",
                                                                format_bytes(entry.original_size),
                                                                pages_text
                                                            ))
                                                            .color(p.on_surface_variant)
                                                            .size(11.0)
                                                            .monospace(),
                                                        );

                                                        render_status_badge(
                                                            ui,
                                                            entry,
                                                            p,
                                                            is_selected,
                                                            self.dark_mode,
                                                        );
                                                    });
                                                });
                                            });

                                            let needs_pw_btn = matches!(
                                                entry.status,
                                                FileStatus::NeedsPassword { .. }
                                            );
                                            if entry.output_path.is_some() || needs_pw_btn {
                                                ui.add_space(6.0);
                                                ui.horizontal(|ui| {
                                                    if let FileStatus::NeedsPassword {
                                                        wrong_attempt,
                                                    } = entry.status
                                                        && ui
                                                            .add(primary_button(
                                                                "Masukkan Password",
                                                                p,
                                                            ))
                                                            .clicked()
                                                    {
                                                        ask_pw_id = Some((entry.id, wrong_attempt));
                                                    }

                                                    if let Some(out_path) = &entry.output_path
                                                        && ui
                                                            .add(secondary_button(
                                                                "Simpan Sebagai...",
                                                                p,
                                                                self.dark_mode,
                                                            ))
                                                            .clicked()
                                                    {
                                                        let default_name = out_path
                                                            .file_name()
                                                            .and_then(|n| n.to_str())
                                                            .unwrap_or("compressed.pdf")
                                                            .to_string();
                                                        save_as_target =
                                                            Some((out_path.clone(), default_name));
                                                    }
                                                });
                                            }

                                            if !entry.warnings.is_empty() {
                                                ui.add_space(6.0);
                                                for warn in &entry.warnings {
                                                    warning_alert(ui, warn, p);
                                                }
                                            }
                                        });
                                },
                            );

                            if card_scope
                                .response
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                select_id = Some(entry.id);
                            }
                            ui.add_space(10.0);
                        }
                    }
                });

            if let Some((src_path, default_name)) = save_as_target
                && let Some(dest) = rfd::FileDialog::new()
                    .add_filter("PDF Document", &["pdf"])
                    .set_file_name(&default_name)
                    .save_file()
            {
                match std::fs::copy(&src_path, &dest) {
                    Ok(_) => {
                        self.status_banner =
                            Some((true, format!("Disimpan ke {}", dest.display())));
                    }
                    Err(err) => {
                        self.status_banner =
                            Some((false, format!("Gagal menyimpan file: {err}")));
                    }
                }
            }

            if let Some((fid, wrong)) = ask_pw_id {
                self.open_password_prompt(fid, wrong);
            }

            if let Some(id) = remove_id {
                self.files.retain(|f| f.id != id);
                self.preview_cache.retain(|k, _| k.file_id != id);
                if self.selected_id == Some(id) {
                    self.selected_id = self.files.first().map(|f| f.id);
                    self.preview_page = 0;
                    self.preview_compressed = false;
                    self.request_active_preview();
                }
            } else if let Some(id) = select_id {
                let needs_reload = self.selected_id != Some(id)
                    || self.preview.key.as_ref().map(|k| k.file_id) != Some(id);
                if needs_reload {
                    self.selected_id = Some(id);
                    self.preview_page = 0;
                    self.preview_compressed = false;
                    self.preview_zoom = None;
                    self.request_active_preview();
                }
            }

            // Compact Dropzone Footer
            ui.add_space(6.0);
            let drop_bg = if self.dark_mode {
                p.surface_container
            } else {
                p.surface_container_low
            };
            let drop_resp = egui::Frame::new()
                .fill(drop_bg)
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::symmetric(12, 14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new("Seret & lepas file PDF di sini untuk menambahkan")
                                .color(p.on_surface)
                                .size(13.0),
                        );
                        ui.label(
                            egui::RichText::new(
                                "Semua proses berjalan 100% offline di komputer Anda.",
                            )
                            .color(p.on_surface_variant)
                            .size(12.0),
                        );
                    });
                });
            draw_dashed_rect(
                ui.painter(),
                drop_resp.response.rect,
                Stroke::new(1.0, p.outline_variant),
                4.0,
            );
        });
    }

    fn render_right_column(&mut self, ui: &mut egui::Ui, p: Palette) {
        // Panel 1: Pengaturan Kompresi
        card_frame(p, self.dark_mode).show(ui, |ui| {
            ui.set_width(ui.available_width());

            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Pengaturan Kompresi")
                        .color(p.on_surface)
                        .size(14.0)
                        .strong(),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mode_tag = match self.compression_mode {
                        CompressionMode::PreserveText => "Mode: Standar",
                        CompressionMode::RasterizePages => "Mode: Raster 11zon",
                    };
                    ui.label(
                        egui::RichText::new(mode_tag)
                            .color(p.on_surface_variant)
                            .size(11.0)
                            .monospace(),
                    );
                });
            });
            ui.separator();

            // Mode Selector (2-column segmented control)
            ui.label(
                egui::RichText::new("Mode Kompresi")
                    .color(p.on_surface_variant)
                    .size(12.0),
            );
            egui::Frame::new()
                .fill(p.surface_container)
                .stroke(Stroke::new(1.0, p.outline_variant))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(4))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let seg_w = (ui.available_width() - 4.0) * 0.5;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.add_enabled_ui(!self.is_compressing, |ui| {
                            for (mode, label) in [
                                (CompressionMode::PreserveText, "Standar (Teks Utuh)"),
                                (CompressionMode::RasterizePages, "Raster ala 11zon"),
                            ] {
                                let active = self.compression_mode == mode;
                                let btn = if active {
                                    egui::Button::new(
                                        egui::RichText::new(label)
                                            .color(p.on_primary)
                                            .size(12.0)
                                            .strong(),
                                    )
                                    .fill(p.primary)
                                    .stroke(Stroke::NONE)
                                } else {
                                    egui::Button::new(
                                        egui::RichText::new(label)
                                            .color(p.on_surface_variant)
                                            .size(12.0),
                                    )
                                    .fill(egui::Color32::TRANSPARENT)
                                    .stroke(Stroke::NONE)
                                };
                                if ui
                                    .add_sized(egui::vec2(seg_w, 28.0), btn)
                                    .clicked()
                                {
                                    self.compression_mode = mode;
                                }
                            }
                        });
                    });
                });

            // Compression Strength Slider
            let params = match self.compression_mode {
                CompressionMode::PreserveText => slider_to_params(self.compression_level),
                CompressionMode::RasterizePages => raster_slider_to_params(self.compression_level),
            };

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Kekuatan kompresi")
                        .color(p.on_surface_variant)
                        .size(12.0),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    pill_badge(
                        ui,
                        &format!("{}%", self.compression_level),
                        if self.dark_mode {
                            p.surface_container
                        } else {
                            p.surface_container_low
                        },
                        p.on_surface,
                        Some(p.outline_variant),
                    );
                });
            });

            ui.style_mut().spacing.slider_width = ui.available_width();
            ui.add_enabled(
                !self.is_compressing,
                egui::Slider::new(&mut self.compression_level, 0..=100).show_value(false),
            );

            match self.compression_mode {
                CompressionMode::PreserveText => {
                    ui.label(
                        egui::RichText::new(format!(
                            "Target gambar: ~{:.0} DPI · JPEG Q{} · teks tetap bisa diseleksi",
                            params.target_dpi, params.jpeg_quality
                        ))
                        .color(p.on_surface_variant)
                        .size(11.0)
                        .monospace(),
                    );
                }
                CompressionMode::RasterizePages => {
                    ui.label(
                        egui::RichText::new(format!(
                            "Raster halaman: ~{:.0} DPI · JPEG Q{} (ukuran terkecil, teks jadi gambar)",
                            params.target_dpi, params.jpeg_quality
                        ))
                        .color(p.warning)
                        .size(11.0)
                        .monospace(),
                    );
                }
            }

            // Preset Cepat (4-column grid)
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Preset Cepat")
                    .color(p.on_surface_variant)
                    .size(12.0),
            );
            let presets = [
                ("Ringan (25%)", 25u8),
                ("Seimbang (35%)", 35),
                ("Kuat (60%)", 60),
                ("Maksimal (85%)", 85),
            ];
            let btn_w = ((ui.available_width() - 12.0) / 4.0).max(72.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                for (label, lvl) in presets {
                    let active = self.compression_level == lvl;
                    let btn = if active {
                        primary_button(label, p)
                    } else {
                        secondary_button(label, p, self.dark_mode)
                    };
                    if ui
                        .add_enabled_ui(!self.is_compressing, |ui| {
                            ui.add_sized(egui::vec2(btn_w, 28.0), btn)
                        })
                        .inner
                        .clicked()
                    {
                        self.compression_level = lvl;
                    }
                }
            });

            if self.compression_mode == CompressionMode::PreserveText {
                ui.add_space(2.0);
                ui.add_enabled(
                    !self.is_compressing,
                    egui::Checkbox::new(
                        &mut self.use_zopfli,
                        "Kompresi Zopfli (lebih kecil, lebih lama)",
                    ),
                );
            }

            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);

            // Primary & Secondary Action Buttons (2 columns)
            let act_w = ((ui.available_width() - 8.0) * 0.5).max(120.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if self.is_compressing {
                    if ui
                        .add_sized(egui::vec2(act_w, 34.0), danger_button("Batalkan", p))
                        .clicked()
                        && let Some(token) = &self.cancel_token
                    {
                        token.cancel();
                    }
                } else {
                    let can_compress = self.files.iter().any(|f| {
                        !matches!(
                            f.status,
                            FileStatus::Inspecting | FileStatus::NeedsPassword { .. }
                        )
                    });
                    if ui
                        .add_enabled_ui(can_compress, |ui| {
                            ui.add_sized(egui::vec2(act_w, 34.0), primary_button("Kompres Semua", p))
                        })
                        .inner
                        .clicked()
                    {
                        self.start_compression();
                    }
                }

                let has_outputs = self.files.iter().any(|f| f.output_path.is_some());
                if ui
                    .add_enabled_ui(!self.is_compressing && has_outputs, |ui| {
                        ui.add_sized(
                            egui::vec2(act_w, 34.0),
                            secondary_button("Ekspor ZIP", p, self.dark_mode),
                        )
                    })
                    .inner
                    .clicked()
                {
                    self.trigger_zip_export();
                }
            });
        });

        ui.add_space(12.0);

        // Panel 2: Pratinjau PDF
        let outer_rem_h = ui.available_height();
        card_frame(p, self.dark_mode).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Subtract card_frame vertical inner_margin (16*2) + stroke (1*2) = 34px.
            ui.set_min_height((outer_rem_h - 34.0).max(200.0));

            let selected = self
                .selected_id
                .and_then(|id| self.files.iter().find(|f| f.id == id));

            let Some(entry) = selected else {
                ui.label(
                    egui::RichText::new("Pratinjau PDF")
                        .color(p.on_surface)
                        .size(14.0)
                        .strong(),
                );
                ui.separator();
                let empty_stage_h = (ui.available_height() - 26.0).max(140.0);
                egui::Frame::new()
                    .fill(p.surface_container)
                    .stroke(Stroke::new(1.0, p.outline_variant))
                    .corner_radius(CornerRadius::same(4))
                    .inner_margin(egui::Margin::same(12))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.set_min_height(empty_stage_h);
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                egui::RichText::new(
                                    "Pilih file PDF dari daftar untuk melihat pratinjau.",
                                )
                                .color(p.on_surface_variant)
                                .size(12.0),
                            );
                        });
                    });
                return;
            };

            let status_hint = match entry.status {
                FileStatus::Inspecting => "Sedang memeriksa PDF...",
                FileStatus::NeedsPassword { .. } => {
                    "Masukkan password untuk menampilkan pratinjau."
                }
                _ => "Pratinjau belum tersedia.",
            };
            let entry_file_name = entry.file_name.clone();
            let has_compressed = entry.output_path.is_some();
            let known_pages = entry
                .info
                .as_ref()
                .map(|i| i.page_count as u16)
                .unwrap_or(self.preview.total_pages)
                .max(1);

            let mut need_refresh = false;
            // Row 1: Title + zoom controls + pagination (< Hal 1 / 3 >)
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new("Pratinjau PDF")
                        .color(p.on_surface)
                        .size(14.0)
                        .strong(),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(
                            self.preview_page + 1 < known_pages,
                            secondary_button(">", p, self.dark_mode),
                        )
                        .clicked()
                    {
                        self.preview_page += 1;
                        need_refresh = true;
                    }

                    pill_badge(
                        ui,
                        &format!("Hal {} / {}", self.preview_page + 1, known_pages),
                        if self.dark_mode {
                            p.surface_container
                        } else {
                            p.surface_container_low
                        },
                        p.on_surface,
                        None,
                    );

                    if ui
                        .add_enabled(
                            self.preview_page > 0,
                            secondary_button("<", p, self.dark_mode),
                        )
                        .clicked()
                    {
                        self.preview_page = self.preview_page.saturating_sub(1);
                        need_refresh = true;
                    }

                    ui.separator();

                    let current_zoom = self.preview_zoom.unwrap_or(1.0);
                    if ui
                        .add_enabled(current_zoom < 4.0, secondary_button("+", p, self.dark_mode))
                        .on_hover_text("Perbesar (Ctrl + Scroll)")
                        .clicked()
                    {
                        self.preview_zoom = Some((current_zoom * 1.25).min(4.0));
                    }

                    let zoom_label = match self.preview_zoom {
                        None => "Fit".to_string(),
                        Some(z) => format!("{:.0}%", z * 100.0),
                    };
                    if ui
                        .add(secondary_button(&zoom_label, p, self.dark_mode))
                        .on_hover_text("Reset zoom ke Fit")
                        .clicked()
                    {
                        self.preview_zoom = None;
                    }

                    if ui
                        .add_enabled(current_zoom > 0.5, secondary_button("-", p, self.dark_mode))
                        .on_hover_text("Perkecil (Ctrl + Scroll)")
                        .clicked()
                    {
                        self.preview_zoom = Some((current_zoom / 1.25).max(0.5));
                    }
                });
            });

            // Row 2: Active filename + Asli/Hasil toggle (never overlaps filename)
            ui.horizontal(|ui| {
                if has_compressed {
                    let toggle_reserve = 128.0;
                    let name_max_w = (ui.available_width() - toggle_reserve).max(80.0);
                    ui.allocate_ui(egui::vec2(name_max_w, 24.0), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&entry_file_name)
                                    .color(p.on_surface_variant)
                                    .size(12.0),
                            )
                            .truncate(),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let res_btn = if self.preview_compressed {
                            primary_button("Hasil", p)
                        } else {
                            secondary_button("Hasil", p, self.dark_mode)
                        };
                        if ui.add(res_btn).clicked() {
                            self.preview_compressed = true;
                            need_refresh = true;
                        }

                        let orig_btn = if !self.preview_compressed {
                            primary_button("Asli", p)
                        } else {
                            secondary_button("Asli", p, self.dark_mode)
                        };
                        if ui.add(orig_btn).clicked() {
                            self.preview_compressed = false;
                            need_refresh = true;
                        }
                    });
                } else {
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&entry_file_name)
                                .color(p.on_surface_variant)
                                .size(12.0),
                        )
                        .truncate(),
                    );
                }
            });

            if need_refresh {
                self.request_active_preview();
            }

            ui.separator();

            // Document Preview Stage (with zoom + scroll/drag panning)
            // Subtract inner stage frame vertical margin (12*2) + stroke (1*2) = 26px.
            let stage_h = (ui.available_height() - 26.0).max(160.0);
            let stage_resp = egui::Frame::new()
                .fill(p.surface_container)
                .stroke(Stroke::new(1.0, p.outline_variant))
                .corner_radius(CornerRadius::same(4))
                .inner_margin(egui::Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.set_min_height(stage_h);
                    ui.set_max_height(stage_h);

                    if self.preview.loading {
                        ui.centered_and_justified(|ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    egui::RichText::new("Merender pratinjau dengan PDFium...")
                                        .color(p.on_surface_variant)
                                        .size(12.0),
                                );
                            });
                        });
                    } else if let Some(err) = &self.preview.error {
                        ui.centered_and_justified(|ui| {
                            ui.label(egui::RichText::new(err).color(p.error).size(12.0));
                        });
                    } else if let Some(tex) = &self.preview.texture {
                        let avail = ui.available_size();
                        let tex_size = tex.resolution_vec2();
                        let fit_scale = (avail.x / tex_size.x)
                            .min(avail.y / tex_size.y)
                            .min(1.0)
                            .max(0.05);
                        let zoom_factor = self.preview_zoom.unwrap_or(1.0);
                        let display_size = tex_size * (fit_scale * zoom_factor);

                        egui::ScrollArea::both()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                let pad_x = ((avail.x - display_size.x) * 0.5).max(0.0);
                                let pad_y = ((avail.y - display_size.y) * 0.5).max(0.0);
                                ui.add_space(pad_y);
                                ui.horizontal(|ui| {
                                    ui.add_space(pad_x);
                                    ui.image(egui::load::SizedTexture::new(tex.id(), display_size));
                                });
                            });
                    } else {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                egui::RichText::new(status_hint)
                                    .color(p.on_surface_variant)
                                    .size(12.0),
                            );
                        });
                    }
                });

            if stage_resp.response.contains_pointer() {
                let zoom_delta = ui.ctx().input(|i| i.zoom_delta());
                if (zoom_delta - 1.0).abs() > 0.001 {
                    let cur = self.preview_zoom.unwrap_or(1.0);
                    self.preview_zoom = Some((cur * zoom_delta).clamp(0.5, 4.0));
                }
            }
        });
    }

    fn render_password_modal(&mut self, ctx: &egui::Context, p: Palette) {
        let Some(mut prompt) = self.password_prompt.take() else {
            return;
        };

        let mut keep_open = true;
        let mut submit = false;
        let mut cancel = false;

        egui::Window::new("Password PDF Diperlukan")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .open(&mut keep_open)
            .show(ctx, |ui| {
                ui.label(format!("File '{}' terenkripsi.", prompt.file_name));
                if prompt.wrong_attempt {
                    ui.label(
                        egui::RichText::new("Password sebelumnya salah. Silakan coba lagi.")
                            .color(p.error)
                            .size(12.0),
                    );
                }
                ui.add_space(6.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut prompt.input)
                        .password(true)
                        .hint_text("Masukkan password PDF"),
                );
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    submit = true;
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(primary_button("Buka", p)).clicked() {
                        submit = true;
                    }
                    if ui
                        .add(secondary_button("Batal", p, self.dark_mode))
                        .clicked()
                    {
                        cancel = true;
                    }
                });
            });

        if submit {
            let pw = prompt.input.clone();
            if let Some(entry) = self.files.iter_mut().find(|f| f.id == prompt.file_id) {
                entry.password = Some(pw.clone());
                entry.status = FileStatus::Inspecting;
                self.workers
                    .inspect(entry.id, entry.input_path.clone(), Some(pw));
            }
        } else if keep_open && !cancel {
            self.password_prompt = Some(prompt);
        }
    }
}

fn render_status_badge(
    ui: &mut egui::Ui,
    entry: &PdfEntry,
    p: Palette,
    is_selected: bool,
    dark_mode: bool,
) {
    let neutral_bg = if dark_mode {
        p.surface_container_high
    } else if is_selected {
        p.surface_container_lowest
    } else {
        p.surface_container_low
    };
    let neutral_fg = if is_selected {
        p.primary
    } else {
        p.on_surface_variant
    };

    match &entry.status {
        FileStatus::Inspecting => {
            pill_badge(
                ui,
                "Memeriksa...",
                neutral_bg,
                neutral_fg,
                Some(p.outline_variant),
            );
        }
        FileStatus::NeedsPassword { wrong_attempt } => {
            let msg = if *wrong_attempt {
                "Password salah"
            } else {
                "Butuh password"
            };
            pill_badge(
                ui,
                msg,
                p.warning_container,
                p.on_warning_container,
                Some(p.outline_variant),
            );
        }
        FileStatus::Ready => {
            pill_badge(
                ui,
                "Siap dikompres",
                neutral_bg,
                neutral_fg,
                Some(p.outline_variant),
            );
        }
        FileStatus::Compressing { fraction, message } => {
            let frac = (*fraction as f32) / 1000.0;
            ui.add(
                egui::ProgressBar::new(frac)
                    .desired_width(130.0)
                    .text(format!("{:.0}%", frac * 100.0)),
            );
            ui.label(
                egui::RichText::new(message)
                    .color(p.on_surface_variant)
                    .size(11.0),
            );
        }
        FileStatus::Done => {
            if let Some(res) = &entry.result {
                pill_badge(
                    ui,
                    &format!(
                        "Selesai: {} (-{:.1}%)",
                        format_bytes(res.compressed_size),
                        res.savings_percent()
                    ),
                    p.success_container,
                    p.on_success_container,
                    None,
                );
            }
        }
        FileStatus::KeptOriginal => {
            pill_badge(
                ui,
                "Sudah optimal — file asli dipertahankan",
                p.warning_container,
                p.on_warning_container,
                Some(p.outline_variant),
            );
        }
        FileStatus::Cancelled => {
            pill_badge(
                ui,
                "Dibatalkan",
                neutral_bg,
                p.on_surface_variant,
                Some(p.outline_variant),
            );
        }
        FileStatus::Failed(err) => {
            pill_badge(
                ui,
                &format!("Gagal: {err}"),
                p.error_container,
                p.on_error_container,
                None,
            );
        }
    }
}

fn compute_output_path(input_path: &Path, custom_dir: Option<&Path>) -> PathBuf {
    let dir = custom_dir
        .or_else(|| input_path.parent())
        .unwrap_or_else(|| Path::new("."));
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("document");
    let mut candidate = dir.join(format!("{stem}_compressed.pdf"));

    // Never overwrite the original file (F-08).
    if candidate == input_path {
        candidate = dir.join(format!("{stem}_compressed_out.pdf"));
    }
    candidate
}

fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.2} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}
