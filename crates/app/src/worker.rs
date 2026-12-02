use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use compresspdf_core::{
    CancelToken, CompressionError, CompressionMode, CompressionOptions, CompressionResult,
    CompressionStage, PdfInfo, ProgressUpdate, ZipEntry, build_rasterized_pdf, compress_pdf,
    export_zip, inspect_pdf, raster_slider_to_params,
};
use eframe::egui;

use crate::pdfium_preview::{rasterize_pdf_pages, render_pdf_page};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PreviewKey {
    pub file_id: u64,
    pub is_compressed: bool,
    pub page_index: u16,
}

pub struct CompressJob {
    pub file_id: u64,
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    pub password: Option<String>,
    pub base_warnings: Vec<String>,
}

pub enum WorkerEvent {
    Inspected {
        file_id: u64,
        result: Result<PdfInfo, CompressionError>,
    },
    PreviewReady {
        key: PreviewKey,
        result: Result<(egui::ColorImage, u16), String>,
    },
    FileStarted {
        file_id: u64,
    },
    FileProgress {
        file_id: u64,
        progress: ProgressUpdate,
    },
    FileFinished {
        file_id: u64,
        output_path: PathBuf,
        result: Result<CompressionResult, CompressionError>,
    },
    BatchFinished {
        cancelled: bool,
    },
    ZipFinished {
        output_zip: PathBuf,
        result: Result<(), CompressionError>,
    },
}

enum PreviewTask {
    Render {
        key: PreviewKey,
        path: PathBuf,
        page_index: u16,
        max_width_px: i32,
        password: Option<String>,
    },
}

enum BatchTask {
    Inspect {
        file_id: u64,
        path: PathBuf,
        password: Option<String>,
    },
    CompressBatch {
        jobs: Vec<CompressJob>,
        level: u8,
        mode: CompressionMode,
        use_zopfli: bool,
        cancel: CancelToken,
    },
    ExportZip {
        entries: Vec<ZipEntry>,
        output_zip: PathBuf,
    },
}

pub struct BackgroundWorkers {
    batch_tx: Sender<BatchTask>,
    preview_tx: Sender<PreviewTask>,
    event_rx: Receiver<WorkerEvent>,
}

impl BackgroundWorkers {
    pub fn spawn(ctx: egui::Context) -> Self {
        let (event_tx, event_rx) = mpsc::channel::<WorkerEvent>();
        let (batch_tx, batch_rx) = mpsc::channel::<BatchTask>();
        let (preview_tx, preview_rx) = mpsc::channel::<PreviewTask>();

        // Worker thread for PDF inspection, compression, and ZIP export.
        {
            let event_tx = event_tx.clone();
            let ctx = ctx.clone();
            thread::Builder::new()
                .name("pdfshrink-batch".to_string())
                .spawn(move || {
                    while let Ok(task) = batch_rx.recv() {
                        match task {
                            BatchTask::Inspect {
                                file_id,
                                path,
                                password,
                            } => {
                                let result = inspect_pdf(&path, password.as_deref());
                                let _ = event_tx.send(WorkerEvent::Inspected { file_id, result });
                                ctx.request_repaint();
                            }
                            BatchTask::CompressBatch {
                                jobs,
                                level,
                                mode,
                                use_zopfli,
                                cancel,
                            } => {
                                let mut was_cancelled = false;
                                for job in jobs {
                                    if cancel.is_cancelled() {
                                        was_cancelled = true;
                                        break;
                                    }

                                    let _ = event_tx.send(WorkerEvent::FileStarted {
                                        file_id: job.file_id,
                                    });
                                    ctx.request_repaint();

                                    let res = match mode {
                                        CompressionMode::PreserveText => {
                                            let options = CompressionOptions {
                                                level,
                                                password: job.password.clone(),
                                                use_zopfli,
                                            };
                                            compress_pdf(
                                                &job.input_path,
                                                &job.output_path,
                                                &options,
                                                &cancel,
                                                |progress| {
                                                    let _ = event_tx.send(
                                                        WorkerEvent::FileProgress {
                                                            file_id: job.file_id,
                                                            progress,
                                                        },
                                                    );
                                                    ctx.request_repaint();
                                                },
                                            )
                                        }
                                        CompressionMode::RasterizePages => {
                                            let params = raster_slider_to_params(level);
                                            let rendered = rasterize_pdf_pages(
                                                &job.input_path,
                                                params.target_dpi,
                                                job.password.as_deref(),
                                                &cancel,
                                                |cur, total| {
                                                    let frac = 0.05
                                                        + 0.65 * (f32::from(cur) / f32::from(total.max(1)));
                                                    let _ = event_tx.send(
                                                        WorkerEvent::FileProgress {
                                                            file_id: job.file_id,
                                                            progress: ProgressUpdate {
                                                                stage: CompressionStage::Images,
                                                                fraction: frac,
                                                                message: format!(
                                                                    "Merasterisasi halaman {cur}/{total} ({:.0} DPI)...",
                                                                    params.target_dpi
                                                                ),
                                                            },
                                                        },
                                                    );
                                                    ctx.request_repaint();
                                                },
                                            );
                                            match rendered {
                                                Ok(pages) => build_rasterized_pdf(
                                                    &job.input_path,
                                                    &job.output_path,
                                                    pages,
                                                    params.jpeg_quality,
                                                    job.base_warnings.clone(),
                                                    &cancel,
                                                    |progress| {
                                                        let _ = event_tx.send(
                                                            WorkerEvent::FileProgress {
                                                                file_id: job.file_id,
                                                                progress,
                                                            },
                                                        );
                                                        ctx.request_repaint();
                                                    },
                                                ),
                                                Err(err) => Err(err),
                                            }
                                        }
                                    };

                                    if matches!(res, Err(CompressionError::Cancelled)) {
                                        was_cancelled = true;
                                    }

                                    let _ = event_tx.send(WorkerEvent::FileFinished {
                                        file_id: job.file_id,
                                        output_path: job.output_path,
                                        result: res,
                                    });
                                    ctx.request_repaint();

                                    if was_cancelled {
                                        break;
                                    }
                                }

                                let _ = event_tx.send(WorkerEvent::BatchFinished {
                                    cancelled: was_cancelled,
                                });
                                ctx.request_repaint();
                            }
                            BatchTask::ExportZip {
                                entries,
                                output_zip,
                            } => {
                                let result = export_zip(&entries, &output_zip);
                                let _ = event_tx.send(WorkerEvent::ZipFinished {
                                    output_zip,
                                    result,
                                });
                                ctx.request_repaint();
                            }
                        }
                    }
                })
                .expect("failed to spawn batch worker thread");
        }

        // Dedicated thread for PDFium page rendering so UI & compression remain responsive.
        {
            let event_tx = event_tx;
            thread::Builder::new()
                .name("pdfshrink-preview".to_string())
                .spawn(move || {
                    while let Ok(task) = preview_rx.recv() {
                        match task {
                            PreviewTask::Render {
                                mut key,
                                mut path,
                                mut page_index,
                                mut max_width_px,
                                mut password,
                            } => {
                                // Drain queued preview tasks so rapid page-flipping skips stale renders.
                                while let Ok(newer) = preview_rx.try_recv() {
                                    let PreviewTask::Render {
                                        key: nk,
                                        path: np,
                                        page_index: npage,
                                        max_width_px: nw,
                                        password: npw,
                                    } = newer;
                                    key = nk;
                                    path = np;
                                    page_index = npage;
                                    max_width_px = nw;
                                    password = npw;
                                }

                                let result = render_pdf_page(
                                    &path,
                                    page_index,
                                    max_width_px,
                                    password.as_deref(),
                                );
                                let _ = event_tx.send(WorkerEvent::PreviewReady { key, result });
                                ctx.request_repaint();
                            }
                        }
                    }
                })
                .expect("failed to spawn preview worker thread");
        }

        Self {
            batch_tx,
            preview_tx,
            event_rx,
        }
    }

    pub fn inspect(&self, file_id: u64, path: PathBuf, password: Option<String>) {
        let _ = self.batch_tx.send(BatchTask::Inspect {
            file_id,
            path,
            password,
        });
    }

    pub fn request_preview(
        &self,
        key: PreviewKey,
        path: PathBuf,
        page_index: u16,
        max_width_px: i32,
        password: Option<String>,
    ) {
        let _ = self.preview_tx.send(PreviewTask::Render {
            key,
            path,
            page_index,
            max_width_px,
            password,
        });
    }

    pub fn compress_batch(
        &self,
        jobs: Vec<CompressJob>,
        level: u8,
        mode: CompressionMode,
        use_zopfli: bool,
        cancel: CancelToken,
    ) {
        let _ = self.batch_tx.send(BatchTask::CompressBatch {
            jobs,
            level,
            mode,
            use_zopfli,
            cancel,
        });
    }

    pub fn export_zip(&self, entries: Vec<ZipEntry>, output_zip: PathBuf) {
        let _ = self.batch_tx.send(BatchTask::ExportZip {
            entries,
            output_zip,
        });
    }

    pub fn try_recv(&self) -> Option<WorkerEvent> {
        self.event_rx.try_recv().ok()
    }
}
