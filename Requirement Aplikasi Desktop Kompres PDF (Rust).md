# Requirement Aplikasi Desktop Kompres PDF (Rust)

Dokumen kebutuhan untuk aplikasi desktop pengompres PDF yang berjalan sepenuhnya offline, meniru fitur dan alur kompres dari layanan online sejenis.

## 1. Ringkasan

**Tujuan.** Membuat aplikasi desktop (Windows, Linux, macOS) untuk memperkecil ukuran file PDF dengan kontrol tingkat kompresi, bisa memproses banyak file sekaligus, dan semua proses berjalan lokal tanpa mengunggah file ke server.

**Nilai tambah dibanding layanan online.** Privasi (file tidak keluar dari komputer), tanpa batas ukuran dari server, tanpa antrean unggah/unduh, dan bisa dipakai tanpa internet.

**Catatan penting.** Layanan acuan tidak mempublikasikan metode kompresinya. Teknik pada dokumen ini adalah teknik standar industri (downsampling gambar, re-encode JPEG, kompresi stream, optimasi struktur). Hasilnya perlu diukur dan disetel lewat benchmark terhadap hasil layanan acuan, bukan diasumsikan sama. Jangan menyalin merek, teks, atau aset visual layanan acuan.

## 2. Ruang Lingkup

**Termasuk (MVP):**

- Kompres PDF dengan slider tingkat kompresi
- Tambah banyak file, hapus per file, hapus semua
- Pratinjau PDF sebelum dikompres
- Tampilan ukuran sebelum/sesudah dan persentase penghematan
- Simpan per file atau semua sekaligus dalam ZIP
- Dukungan PDF berpassword (pengguna memasukkan password)

**Fase 2:**

- Mode target ukuran (misalnya "kompres ke ≤ 100 KB")
- Subsetting font dan pembersihan metadata
- Antarmuka baris perintah (CLI)
- Bahasa Indonesia dan Inggris

**Di luar lingkup:** edit PDF, OCR, konversi format, fitur cloud/akun.

## 3. Kebutuhan Fungsional

| ID | Kebutuhan | Prioritas |
| --- | --- | --- |
| F-01 | Tambah file lewat tombol pilih file dan drag-and-drop, bisa banyak file | Wajib |
| F-02 | Daftar file menampilkan nama, ukuran asli, jumlah halaman, status | Wajib |
| F-03 | Pratinjau halaman PDF yang dipilih | Wajib |
| F-04 | Slider tingkat kompresi 0–100%, default 60% | Wajib |
| F-05 | Tombol Kompres memproses semua file di daftar, dengan progress per file dan tombol batal | Wajib |
| F-06 | Hasil menampilkan ukuran baru dan persentase penghematan | Wajib |
| F-07 | Hapus satu file dari daftar dan tombol Hapus Semua | Wajib |
| F-08 | Simpan hasil ke folder pilihan; nama default `namafile_compressed.pdf`; tidak menimpa file asli | Wajib |
| F-09 | Ekspor semua hasil sebagai satu ZIP | Wajib |
| F-10 | PDF berpassword: minta password, buka, lalu kompres | Wajib |
| F-11 | Jika hasil kompresi lebih besar dari aslinya, simpan file asli dan beri tahu pengguna | Wajib |
| F-12 | Mode target ukuran (KB/MB) dengan pencarian otomatis level yang sesuai | Fase 2 |
| F-13 | Opsi hapus metadata dan subset font | Fase 2 |
| F-14 | CLI: `pdfshrink input.pdf -l 60 -o output.pdf` | Fase 2 |
| F-15 | Pengaturan: folder keluaran default, tema gelap/terang, bahasa | Fase 2 |

## 4. Teknik Kompresi

Pipeline per file, berurutan:

1. **Parse dan inventaris.** Baca struktur PDF, daftar semua objek gambar (image XObject), catat resolusi efektif (piksel gambar dibanding ukuran tampil di halaman), filter (DCT, Flate, JPX, JBIG2), dan color space.
2. **Downsampling gambar.** Jika resolusi efektif di atas target dpi, perkecil gambar. Jangan pernah memperbesar (upscale). Gunakan filter resampling berkualitas (Lanczos3).
3. **Re-encode gambar.** Gambar berwarna dan abu-abu diencode ulang sebagai JPEG dengan kualitas sesuai level. Gambar yang memakai transparansi (SMask) tetap dipertahankan maskanya. Gambar monokrom hasil scan tidak diubah ke JPEG; cukup downsample dan kompres Flate/CCITT.
4. **Kompresi stream (lossless).** Stream konten, font, dan objek lain dikompres ulang dengan Flate level maksimum. Opsi Zopfli untuk hasil lebih kecil dengan waktu lebih lama.
5. **Optimasi struktur.** Gabungkan objek duplikat (deteksi lewat hash isi), buang objek tak terpakai, pakai object streams dan cross-reference stream (PDF 1.5+) untuk mengurangi overhead.
6. **Tulis dan validasi.** Tulis PDF baru, lalu validasi bahwa file bisa dibuka ulang dan jumlah halaman sama.

### Pemetaan slider ke parameter (nilai awal, wajib disetel lewat benchmark)

| Level | DPI target gambar warna/abu-abu | Kualitas JPEG |
| --- | --- | --- |
| 0–20% | 200 | 85 |
| 21–40% | 150 | 75 |
| 41–60% (default) | 130 | 65 |
| 61–80% | 100 | 50 |
| 81–100% | 72 | 35 |

Interpolasi linear di antara titik-titik ini agar slider terasa mulus.

### Aturan keamanan hasil

- Teks dan vektor tidak boleh berubah (tetap bisa dicari dan dipilih).
- Anotasi, tautan, bookmark, dan form dipertahankan.
- Gambar yang sudah di bawah dpi target dibiarkan apa adanya.
- Gambar CMYK dan ICC profile ditangani tanpa pergeseran warna yang mencolok, atau dilewati jika tidak didukung.

## 5. Arsitektur dan Pustaka (Rust)

Pemisahan modul:

- `core`: logika kompresi (crate library, tanpa dependensi GUI sehingga bisa dipakai CLI dan GUI)
- `app`: antarmuka desktop
- `cli`: antarmuka baris perintah (Fase 2)

| Kebutuhan | Kandidat crate | Catatan |
| --- | --- | --- |
| Baca/ubah struktur PDF | `lopdf` | Verifikasi dukungan dekripsi (RC4/AES) dan object streams pada versi yang dipakai |
| Decode/resize gambar | `image`, `fast_image_resize` | Resize cepat dengan SIMD |
| Encode JPEG | `mozjpeg` atau `jpeg-encoder` | mozjpeg memberi ukuran lebih kecil di kualitas sama |
| Flate | `flate2`, opsional `zopfli` | Zopfli lambat tapi lebih kecil |
| Paralelisme | `rayon` | Proses gambar dan file secara paralel |
| ZIP | `zip` | Ekspor banyak hasil |
| Pratinjau halaman | `pdfium-render` | Perlu membundel library PDFium; periksa lisensi dan ukuran distribusi |
| Subset font (Fase 2) | `subsetter` | Hanya jika perlu |
| GUI | Pilihan A: `tauri` v2 (UI web, pratinjau lebih mudah). Pilihan B: `egui`/`eframe` (satu binary murni Rust) | Putuskan di awal; saran awal: Tauri jika pratinjau dan tampilan rapi jadi prioritas |

Keputusan terbuka yang perlu dijawab sebelum implementasi: pilihan GUI (A atau B), apakah PDFium boleh dibundel, dan dukungan format gambar JPX/JBIG2 (dilewati atau didekode).

## 6. Kebutuhan Non-Fungsional

- **Privasi:** semua pemrosesan lokal; tidak ada koneksi jaringan untuk fungsi inti; file sementara dihapus setelah selesai.
- **Platform:** Windows 10+, macOS 12+, Linux (x86\_64); ARM macOS native.
- **Kinerja (target awal, ukur ulang):** PDF 10 MB diproses di bawah 10 detik pada laptop kelas menengah; PDF 100 MB tidak membuat aplikasi macet (UI tetap responsif, proses di thread terpisah).
- **Memori:** hindari memuat seluruh file ke memori bila bisa; batasi pemakaian saat batch.
- **Keandalan:** file rusak atau tidak didukung ditandai gagal dengan pesan jelas tanpa menghentikan file lain dalam batch; tidak pernah menimpa file asli.
- **Ukuran distribusi:** targetkan di bawah 50 MB (di luar PDFium jika dibundel terpisah).
- **Lisensi:** semua dependensi harus kompatibel dengan lisensi distribusi aplikasi; catat daftar lisensi pihak ketiga.

## 7. Kasus Tepi yang Harus Ditangani

- PDF hasil scan (satu gambar besar per halaman): kasus dengan penghematan terbesar, jadikan skenario uji utama.
- PDF teks murni: penghematan kecil, jangan merusak apa pun.
- PDF dengan tanda tangan digital: kompresi akan membatalkan tanda tangan; tampilkan peringatan sebelum memproses.
- PDF/A atau PDF terenkripsi dengan izin terbatas: beri peringatan bahwa kepatuhan standar bisa hilang.
- Gambar dengan mask, inline image, CMYK, dan color space khusus.
- File sangat besar, banyak halaman, atau struktur rusak sebagian.

## 8. Pengujian dan Kriteria Penerimaan

**Korpus uji:** minimal 5 file tiap jenis: scan, teks murni, campuran teks dan foto, berpassword, rusak.

**Kriteria lulus MVP:**

- File hasil terbuka tanpa error di minimal tiga penampil (misalnya browser, Adobe Reader, pdfium/poppler) dan lolos `qpdf --check`.
- Jumlah halaman dan teks yang bisa diekstrak identik dengan aslinya.
- Pada PDF scan, penghematan pada level default setidaknya mendekati hasil layanan acuan (bandingkan ukuran dan ketajaman pada korpus yang sama).
- Tidak ada kasus hasil lebih besar dari aslinya tanpa penanganan F-11.
- Perbandingan visual (SSIM atau pemeriksaan manual) pada level 60% tidak menunjukkan degradasi yang mengganggu keterbacaan.

**Benchmark:** skrip otomatis yang menjalankan korpus pada semua level slider dan mencatat ukuran, waktu, dan skor kualitas, agar tabel pemetaan di bagian 4 bisa disetel berdasarkan data.

## 9. Tahapan Pengerjaan

1. **Riset dan prototipe `core` (1–2 minggu):** baca PDF, ekstrak dan kompres gambar, tulis ulang; ukur pada korpus uji.
2. **Penyetelan (1 minggu):** setel pemetaan slider dengan benchmark, bandingkan dengan layanan acuan.
3. **GUI MVP (2 minggu):** daftar file, slider, progress, pratinjau, ekspor, ZIP, password.
4. **Penguatan (1–2 minggu):** kasus tepi, peringatan tanda tangan, uji lintas platform, paket instalasi.
5. **Fase 2:** mode target ukuran, subset font, CLI, bahasa.

Estimasi waktu adalah perkiraan kasar untuk satu pengembang dan perlu disesuaikan setelah prototipe `core` selesai.

## 10. Risiko

| Risiko | Dampak | Mitigasi |
| --- | --- | --- |
| Hasil kompresi tidak sebagus layanan acuan | Tujuan utama tidak tercapai | Benchmark sejak awal; pertimbangkan mozjpeg dan Zopfli; evaluasi memanggil Ghostscript sebagai fallback |
| `lopdf` kurang lengkap untuk PDF kompleks | File gagal atau rusak | Uji korpus luas; sediakan jalur lewati-dengan-aman |
| Dukungan JPX/JBIG2 terbatas di ekosistem Rust | Penghematan pada sebagian scan kurang | Tandai sebagai batasan MVP, tangani di Fase 2 |
| Distribusi PDFium menambah ukuran dan kompleksitas lisensi | Paket lebih berat | Gunakan pratinjau sederhana atau bundel opsional |
| Pemetaan slider tidak intuitif | Pengguna bingung | Tampilkan perkiraan ukuran atau pratinjau sebelum/sesudah pada Fase 2 |
