# PdfShrink — Aplikasi Desktop Kompres PDF Offline (Rust)

Aplikasi desktop lintas platform berbasis Rust (`egui`/`eframe`) untuk memperkecil ukuran file PDF **100% secara offline** tanpa mengunggah dokumen ke server eksternal.

## Fitur Utama

- **100% Offline & Privat**: seluruh proses inspeksi, kompresi, pratinjau, dan ekspor berlangsung di perangkat lokal.
- **Dua Mode Kompresi**:
  - **Standar (Teks Utuh)**: mempertahankan teks, vektor, tautan, anotasi, dan form tetap dapat dicari/diseleksi; melakukan downsampling gambar (Lanczos3, tanpa upscale), re-encode JPEG dengan tabel Huffman teroptimasi, menjaga gambar monokrom 1-bit tetap sebagai `FlateDecode`, mengompres ulang stream (Flate / Zopfli), deduplikasi stream identik (SHA-256), serta menyimpan dengan object streams & cross-reference streams (PDF 1.5+).
  - **Raster ala 11zon**: merender halaman via PDFium menjadi JPEG untuk penghematan ukuran maksimal (teks diubah menjadi gambar).
- **Dekode Format Gambar Lengkap**: mendukung `DCTDecode` (JPEG), `FlateDecode`, `JPXDecode` (JPEG 2000 via `hayro-jpeg2000`), `JBIG2Decode` + `JBIG2Globals` (via `hayro-jbig2`), dan `CCITTFaxDecode` (via `hayro-ccitt`).
- **Pratinjau PDF Interaktif**: rendering halaman menggunakan PDFium dengan navigasi halaman, toggle **Asli / Hasil**, serta kontrol **Zoom** (`50%–400%` / `Ctrl + Scroll` + pan).
- **Pemrosesan Batch & Keamanan**:
  - Tambah banyak file via dialog atau *drag-and-drop*.
  - Progress bar per file dan tombol **Batalkan**.
  - Dukungan PDF berpassword (`F-10`), peringatan tanda tangan digital & PDF/A.
  - Tidak pernah menimpa file asli; otomatis mempertahankan file asli jika hasil kompresi tidak lebih kecil (`F-11`).
  - Simpan per file atau ekspor seluruh hasil ke satu file **ZIP**.
  - Tema **Terang** dan **Gelap**.

## Struktur Workspace

```text
compresspdf/
├── crates/
│   ├── core/          # Library kompresi PDF (independen dari GUI)
│   └── app/           # Aplikasi desktop eframe/egui + integrasi PDFium
├── logo/              # Logo aplikasi & aset ikon
└── vendor/pdfium/     # Tempat meletakkan binary PDFium & lisensi pihak ketiga
```

## Prasyarat & Cara Build

1. **Toolchain Rust** (edisi 2024, Rust `1.85+`).
2. **PDFium Binary** (untuk fitur pratinjau & mode raster):
   - Unduh `pdfium-win-x64.tgz` dari rilis [bblanchon/pdfium-binaries](https://github.com/bblanchon/pdfium-binaries/releases).
   - Ekstrak `pdfium.dll` dan `LICENSE` ke folder:
     ```text
     vendor/pdfium/win-x64/pdfium.dll
     vendor/pdfium/win-x64/LICENSE
     ```

### Menjalankan Pengujian & Build Release

```powershell
# Jalankan seluruh unit & integration test
cargo test --workspace

# Build executable release
cargo build --release --workspace
```

Binary hasil kompilasi akan tersedia di `target/release/compresspdf-app.exe`.

## Lisensi

Proyek ini dirilis dengan lisensi ganda `MIT OR Apache-2.0`. Penggunaan PDFium mengikuti ketentuan lisensi pada `vendor/pdfium/win-x64/LICENSE`.
