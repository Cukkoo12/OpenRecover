# OpenRecover

[![Build & Release](https://github.com/Cukkoo12/OpenRecover/actions/workflows/release.yml/badge.svg)](https://github.com/Cukkoo12/OpenRecover/actions/workflows/release.yml)
[![Latest Release](https://img.shields.io/github/v/release/Cukkoo12/OpenRecover?label=Release&color=ea580c)](https://github.com/Cukkoo12/OpenRecover/releases/latest)
[![Microsoft Store](https://img.shields.io/badge/Microsoft%20Store-Install-ea580c?logo=microsoft&logoColor=white)](https://apps.microsoft.com/detail/9p7107gzt7rv)
[![License: MIT](https://img.shields.io/badge/License-MIT-ea580c.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Built%20with-Pure%20Rust-18181b.svg)](Cargo.toml)
[![Buy Me A Coffee](https://img.shields.io/badge/Buy%20Me%20A%20Coffee-Cukkoo-ea580c?logo=buy-me-a-coffee&logoColor=white)](https://buymeacoffee.com/Cukkoo)

**[English](#english) · [Türkçe](#türkçe) · [Microsoft Store](https://apps.microsoft.com/detail/9p7107gzt7rv) · [Download Windows x64 (`openrecover.exe`)](https://github.com/Cukkoo12/OpenRecover/releases/latest/download/openrecover.exe)**

Free, fast, open-source data recovery for **SSDs, HDDs, USB flash drives, SD/microSD cards, and disk images** — a lightweight, zero-paywall open-source alternative to paid recovery software (built in Pure Rust with `eframe` / `egui`).  
**SSD, HDD, USB bellek, SD/microSD kart ve disk imajları** için ücretsiz, kotasız ve açık kaynak veri/dosya kurtarma uygulaması.

---

## English

**Zero paywalls. Zero 500 MB / 4,000-file limits.**  
Full folder-tree reconstruction + sector-level signature carving + live preview before recovery — a free open-source alternative to paid data recovery tools.

### Why I built it

The recovery tools I tried started charging past a size limit, so I wrote my own. The first real run was on my own PC's SSD: OpenRecover recovered **268,000+ deleted files (~40 GB)**.

I built it with AI assistance (Claude) and I don't hide that. The code is open, tests are in the repo, and bug reports are welcome.

### Screenshots (English UI)

| Drive Selection                                                  | Results & Live Preview                                                    |
|:----------------------------------------------------------------:|:-------------------------------------------------------------------------:|
| ![OpenRecover English Home Screen](docs/screenshots/home_en.png) | ![OpenRecover English Results & Preview](docs/screenshots/results_en.png) |

### Download

<a href="https://apps.microsoft.com/detail/9p7107gzt7rv?launch=true&mode=full">
  <img src="https://get.microsoft.com/images/en-us%20dark.svg" width="200" alt="Get it from Microsoft" />
</a>

- **Microsoft Store:** Install with one click and automatic updates from the **[Microsoft Store](https://apps.microsoft.com/detail/9p7107gzt7rv)**.
- **Portable (No Installer):** Grab the standalone **[openrecover.exe](https://github.com/Cukkoo12/OpenRecover/releases/latest/download/openrecover.exe)** (`~7 MB`) or the full archive from **[GitHub Releases](https://github.com/Cukkoo12/OpenRecover/releases/latest)**.
- **Linux (first release, experimental):** The same page has `OpenRecover-v0.5.2-x86_64.AppImage` and `OpenRecover-v0.5.2-linux-x86_64.tar.gz`. Make the AppImage executable (`chmod +x`) and run it; reading disks needs root, and the **"Run as Admin"** button asks for your password through `pkexec`. From 0.4.0 on there is also a Debian / Ubuntu package: `sudo apt install ./OpenRecover-v0.5.2-amd64.deb`. There is no Flatpak, because a Flatpak's sandbox can't run as root, which reading a disk needs. Please open an issue if something doesn't work.

### Features

#### Safety

- **The drive you scan is opened read-only.** OpenRecover doesn't write to it: no repair, no partition table changes. The one exception is a shadow copy you agree to (offered for BitLocker drives that Windows won't let it read): Windows stores that snapshot on the drive itself.
- **Nothing is saved onto what you are recovering from.** Recovered files, disk images, saved scans, scan progress and partition table backups are refused on the volume being scanned, and on every volume of a physical disk when the whole disk is scanned. When it can't tell (Storage Spaces, dynamic disks, network folders) it warns you first. Scanning one volume, another partition of the same disk is allowed.
- **Failing drive? Image it first.** **Create disk image** (CLI: `image`) makes an exact copy (`.img`) on another drive; scan the copy, so the sick drive is read as little as possible. Healthy parts are read first; on a read error the area is skipped and revisited in later passes (small blocks, then sector by sector, then retries), ddrescue-style. Unreadable bytes stay zero in the image. Progress is saved to `<image>.map`; if it stops, pick the same image (or run the same CLI command, optionally with `--resume`) to continue.
- **Bad Sector Handling:** Unreadable sectors are skipped and zero-filled; scans keep going and affected files show up as "partial" in the report.
- **What it can't do for you:** Windows and other programs keep writing to a mounted drive, above all the system drive. If the files were there, stop using the PC for other things and run the portable `openrecover.exe` from another drive, such as a USB stick. The program's own small files (language, crash log) live in your user folder; once you work on that drive, they are held in memory and written when you close the program.

#### Everything else

- **Multi-Device Support:** Internal SSD/HDD (`NVMe`, `SATA`), removable `USB` flash drives, `SD/microSD` memory cards, raw unmounted `PhysicalDrive` partitions (MBR & GPT), `.img` / `.dd` / `.raw` / `.bin` disk images, and `VHD` / `VHDX` / `E01` images (opened as the disk they hold). Windows and (experimentally) Linux.
- **Multi-Filesystem Engine (Pure Rust):**
  - **NTFS:** High-speed buffered `$MFT` parser with USA fixup, `$ATTRIBUTE_LIST`, resident inline data, variable-length signed dataruns, sparse & LZNT1 compressed streams, and deleted directory `SequenceNumber + 1` folder-tree reconstruction.
  - **exFAT:** Deleted `0x05 / 0x40 / 0x41` directory entries with UTF-16LE filenames and recursive deleted-subfolder traversal.
  - **FAT32:** Deleted `0xE5` entries with Long File Name (`LFN`) UCS-2 reconstruction and FAT-chain / contiguous recovery. Deleting clears the FAT links, so H.264/H.265 `MP4`/`MOV` videos stored in pieces are put back together from the video's own index.
  - **ReFS (experimental):** Lists the volume and finds deleted files, with their names and folders, in the old copies of folder pages that ReFS leaves behind when it writes new ones. The quick scan reads the metadata areas; **"Find files from before a format"** reads the whole drive. Tried with ReFS 3.14 (Windows 11 Dev Drive, 4 KB and 64 KB clusters); compressed files, snapshots and reformatted ReFS volumes aren't handled.
  - **ext2/3/4:** Deleted names left in the slack of directory blocks, the inode table, and older directory / inode copies in the journal (jbd2, the `extundelete` technique; since Linux 5.10 the kernel wipes a deleted name and block map, so on ext2 or `^has_journal` volumes neither names nor content come back and only Deep Carving helps); reads 64-bit group descriptors, `flex_bg`, extent trees, indirect blocks, inline data and htree directories. If the primary superblock or group descriptor table is wiped or corrupt, a backup superblock and its descriptors are used instead (best effort: they are as old as the last `mkfs` / resize / `fsck`, and a volume that was reformatted with `mkfs` shows the new, empty file system). `bigalloc`, encrypted files and external journals are not supported.
  - **HFS+ / HFSX (Mac OS Extended):** Lists the volume and finds deleted files in older copies of catalog nodes in the journal, in the free space left in catalog nodes and in catalog nodes no longer in use, with their names (Unicode composed again, so `ö` stays one letter), folders, dates and blocks; a deleted file whose blocks now belong to another file is marked "Overwritten". Volumes inside an HFS wrapper and hard links are read. Files compressed by macOS (`decmpfs`) are skipped.
  - **APFS:** Lists every volume of a container and finds deleted files in the trees of the older checkpoints the container keeps and in snapshots; with **"Find files from before a format"** also in old tree nodes left in free space, where APFS's copy-on-write leaves most of them. A deleted file whose blocks are in use again (by the space manager) is marked "Overwritten". Encrypted (FileVault) volumes and files compressed by macOS are skipped.
  - **Deep Scan (signature carving, multi-core):** photos `JPG`, `PNG`, `GIF`, `BMP`, `WEBP`, `HEIC/AVIF`, `PSD`, `ICO`, camera RAW `CR2/CR3/NEF/ARW/DNG`; video/audio `MP4`, `MOV`, `MKV/WebM`, `AVI`, `WMV/WMA`, `FLV`, `WAV`, `MP3`, `FLAC`, `OGG/Opus`, `M4A`, `MIDI`, `3GP`; documents `PDF`, `DOCX/XLSX/PPTX`, `DOC/XLS/PPT`, `ODT/ODS/ODP`, `EPUB`, `RTF`; archives `ZIP`, `RAR`, `7z`, `APK`; plus `SQLite`, Windows programs (`EXE`/`DLL`), `ISO` and `VHDX` images, and text files (`TXT`, `CSV`, `HTML`, `XML`, `JSON`, scripts and C source). Each file's size is read from its own structure, so files come back neither cut short nor padded. You can limit the scan to some kinds of files (e.g. photos only). Videos and archives over 4 GB are found too, and all volumes of a split RAR set get the same base name (`carved_000001.part1.rar`, `carved_000001.part2.rar`, ...), so WinRAR / 7-Zip open the set without renaming. PNG photos and MP4/MOV (H.264/HEVC) videos split into two pieces on disk, and JPEG photos split into up to four, are recovered by finding and joining the pieces (verified by decoding the JPEG data, the PNG chunk CRCs and the video's sample table).
- **Formatted Drives (NTFS, FAT32, exFAT):** **"Find files from before a format"** (CLI: `--old-records`) reads the whole drive for what the earlier file system left behind: NTFS file records, and FAT32 / exFAT folders, which bring names and folders back after a quick format. On FAT32 and exFAT the old root folder is overwritten by the format, so its files need Deep Carving and the folders that were in it come back as `Folder_<cluster>`; files stored in pieces are put back together from the old FAT, which an exFAT format leaves on the drive. A FAT32 format, or deleting the folder before the format, clears it: H.264/H.265 `MP4`/`MOV` videos are then put back together from their own index, other files are read as one piece from their first cluster. Files that can't be placed for sure, or don't start the way their type should, are marked partial.
- **Deletion Traces (NTFS):** with the name-only option, names and deletion times are also read from the change journal (`$UsnJrnl`) and `$LogFile`.
- **Honest File Status:** Reads the NTFS `$Bitmap`, the FAT table and the exFAT allocation bitmap; deleted files whose space was handed to another file are marked **Overwritten**. TRIM-zeroed files are separated into `_TRIM_Zeroed`.
- **Virtual RAID:** the disks or images of a RAID or NAS can be read as the one volume they make up: JBOD, RAID 0, RAID 1 and RAID 5 (all four parity layouts), and RAID 5 with one disk missing is rebuilt from the others. Linux software RAID (md), which most NAS boxes use, is set up from the superblocks on the disks with one click (CLI: `md:disk1,disk2,disk3`); other arrays take the level, chunk size and order by hand (CLI: `raid5:64k:ls:disk1,disk2,missing`). Storage Spaces is not supported yet.
- **Disk Viewer:** a read-only hex view of any drive or image, a sector at a time, that names what the sector holds (MBR, GPT, NTFS / FAT32 / exFAT boot sectors, NTFS file records, FAT and exFAT folder entries, ext superblocks), shows the picked byte as numbers, jumps to a byte, sector or partition, and searches for text or hex bytes. "Show on disk" in the preview opens it where a found file starts.
- **Lost Partition Search:** Finds NTFS, FAT32 and exFAT partitions on disks with a deleted or damaged partition table, from their boot sectors (for NTFS also from the backup at the partition's end).
- **Files on Lost / RAW Partitions:** Found partitions also list files that were never deleted. A damaged boot sector is read from its backup (NTFS: last sector, FAT32: sector 6, exFAT: sector 12) and a damaged `$MFT` through `$MFTMirr`.
- **Partition Table Backup:** With a whole physical disk selected, **"Save Partition Table"** (CLI: `backup-table <source> <out.txt> [--search]`) writes a `.txt` report: table type (MBR/GPT), partitions, lost partitions found by a search, and where each saved piece came from on the disk. Next to it goes a `.bin` with raw copies of the disk's first and last 1 MB and every EBR sector. It never writes to the disk; the report explains how a piece could be put back by hand. It's the safe half of TestDisk's "write".
- **Recycle Bin:** Files from an emptied Recycle Bin (`$R…`) get their original names and folders back.
- **Shadow Copies (Previous Versions):** The dated snapshots Windows takes of C: are listed on the home screen. Scanning one lists the files deleted or changed since it was taken; even files TRIM wiped on an SSD can be intact there. (Needs Administrator.)
- **BitLocker Unlock:** Reads a BitLocker-encrypted volume or image (BitLocker To Go included) with its password or 48-digit recovery key, without Windows: **Unlock BitLocker** on the start screen, or just start a scan and it asks. A suspended volume opens by itself. The key stays in memory only. Volumes unlocked by TPM or a startup key alone, and Vista-era volumes, aren't supported. CLI: `--bitlocker`.
- **BitLocker Drives:** Some Windows builds refuse raw reads of BitLocker-encrypted volumes. OpenRecover detects this and offers to scan through a temporary shadow copy (snapshot) of the drive, taken with your OK and deleted when the program closes. CLI: `--snapshot`. (Needs Administrator.)
- **Recovery Report & Verification:** Every recovery writes a CSV to the destination with per-file status, size and error reason. With "Verify" on, each file is opened and tested (does the photo decode, do the ZIP/Office CRCs match, is the PDF / MP4 structure whole) and its SHA-256 goes into the report. Earlier recoveries are never overwritten.
- **Thumbnail View:** Results can be shown as a photo grid, which makes finding the right one among thousands of `carved_…jpg` files much easier.
- **Free-Space-Only Deep Scan:** The deep scan can skip space used by files that aren't deleted (NTFS, FAT32, exFAT, ext4, HFS+, APFS): faster, and no copies of existing files in the results.
- **Name-Only Files (NTFS, ext4):** The **"Also find files only their name is left of (NTFS, ext4)"** option (CLI: `--names`) reads leftover entries in the unused part of NTFS folder indexes (`$I30`) and ext4 directory blocks. These files' data now belongs to other files, so they can't be recovered, but their name, size and date are listed as "this file was here". Off by default because it makes the scan longer. Shown with the status **"Name Only"**; recovery never writes empty files for them.
- **Light on Your PC:** Uses about half the memory on drives with millions of files, and scans/recoveries run at low priority so a game or video in the foreground doesn't stutter.
- **Dates & Sorting:** "Modified" column, sort by any column; recovered files keep their original modified time.
- **Scan a Folder:** Pick a folder (e.g. Desktop); its drive gets a quick scan and the results open filtered to that folder and its subfolders. You can also browse folder by folder in the results' folder tree.
- **Save / Open Scans:** Long scans can be saved as `.orscan` and reopened later.
- **Resume Interrupted Scans:** Deep / Combined scan progress is saved about every 30 s; after the app was closed, crashed, the scan was stopped or the PC restarted, scanning the same source with the same settings offers "Continue the previous scan" (CLI: `--resume`). The saved progress is deleted when the scan completes or after 30 days; scans through a temporary shadow copy (`--snapshot`) can't be resumed.
- **Live Preview Before Recovery:** Renders recovered photos (`PNG`, `JPG`, `GIF`, `BMP`, `WEBP`), UTF-8 text/JSON/code files, and Hex/ASCII headers inside the UI.
- **7 UI languages:** English, Türkçe, Deutsch, Español, Português (Brasil), Français and Русский; picked from your system language on first run, switchable live in the app, and your choice is remembered.
- **CLI (`openrecover-cli`):** A small (~1 MB) tool to scan, recover, find lost partitions, back up the partition table and create images from scripts (`--verify`, `--free-space`, `--types`, `--include-existing`, `--names`, `--snapshot`, `--resume`, `--partition`). In the CLI, `--verify` checks photo structure (PNG chunk CRCs, JPEG/GIF markers, BMP/WebP sizes); the GUI's "Verify" also fully decodes photos.

### Compared with PhotoRec and TestDisk

[PhotoRec and TestDisk](https://www.cgsecurity.org/) are the long-established free tools for this, and for some jobs they are the better choice. Their column is based on the CGSecurity documentation for version 7.2.

| | OpenRecover | PhotoRec | TestDisk |
|---|---|---|---|
| Original names and folders | Yes, from the file system; Deep Scan finds content without names | No (recovers by content) | Yes, when undeleting on FAT, exFAT, NTFS, ext2 |
| Deleted files read from | NTFS, exFAT, FAT32, ext2/3/4 (often little on newer Linux kernels), HFS+, APFS, ReFS (experimental) | any: it ignores the file system | FAT, exFAT, NTFS, ext2 (not ext3/ext4) |
| Recovery by content | About 60 file extensions | More than 480 extensions (about 300 families) | No |
| Interface | Graphical app (7 languages) and command line | Text menus; QPhotoRec is a graphical version | Text menus |
| Runs on | Windows; Linux (experimental) | Windows, macOS, Linux, BSD, DOS | Windows, macOS, Linux, BSD, DOS |
| Disk imaging | Yes: skips bad areas, retries them later, can continue | Not a documented feature | Yes: raw image of a partition |
| Disk images it reads | raw, VHD, VHDX, E01 | raw, E01 | raw, E01 |
| Repairs partition tables and boot sectors | No (finds lost partitions, backs up the table) | No | **Yes**, its main strength |
| RAID | Builds JBOD, RAID 0 / 1 / 5 and Linux md from the disks | No (works on arrays the system has assembled) | No assembly; finds Linux RAID member partitions |
| BitLocker | Unlocks with password or recovery key | Unlock it first, e.g. in Windows | Unlock it first, e.g. in Windows |
| License | MIT | GPL v2+ | GPL v2+ |

**Where they are ahead:** PhotoRec knows far more file types and has many years of real-world use behind it; OpenRecover is young and much of it has only been tried on test disks. TestDisk can put a damaged partition table or boot sector back, which OpenRecover deliberately doesn't do. Both run on macOS, BSD and DOS. If OpenRecover doesn't find your file, try PhotoRec on an image of the drive.

### Building from Source

```bash
cargo test --locked
cargo build --release --locked
```

Binaries are output to `target/release/openrecover.exe` and `target/release/openrecover-cli.exe`.

> **Windows Note:** Reading live `C:`, `D:`, USB, or SD card block devices requires Administrator privileges (click **"Run as Admin / Yönetici Olarak Aç"** in the top bar). Opening `.img` / `.dd` disk image files works without Admin privileges — you can also launch `openrecover.exe path\to\disk.img --scan` directly.

### CLI Usage

```bash
# List detected volumes & physical drives
openrecover-cli list

# Scan C: for deleted AppData/Roaming files and extract safely to D:\Restored
openrecover-cli scan C: --mode quick --filter AppData/Roaming --out D:\Restored

# Combined tree + deep carving on an SD card image, and save the scan
openrecover-cli scan sdcard.img --mode combined --out D:\SD_Recovered --save D:\sd.orscan

# Find partitions on a disk whose partition table was wiped, then scan one
openrecover-cli find-partitions phys:1
openrecover-cli scan phys:1 --at 1048576 --out D:\Lost_Partition

# Image a failing disk first (progress in E:\failing_disk.img.map; re-run the same command to continue)
openrecover-cli image phys:1 E:\failing_disk.img --retries 3

# Back up a disk's partition table (and lost partitions) to a file; never writes to the disk
openrecover-cli backup-table phys:1 D:\disk1_partitions.txt --search

# Scan a BitLocker drive through a temporary shadow copy (needs Administrator)
openrecover-cli scan C: --mode quick --snapshot --out D:\Restored

# Unlock a BitLocker image with its recovery key and scan it
openrecover-cli scan E:\bitlocker.img --mode quick --bitlocker 111111-222222-333333-444444-555555-111111-222222-333333 --out D:\Restored
```

---

## Türkçe

**Ücretsiz, sınırsız ve açık kaynak dosya kurtarma programı.**  
500 MB sınırı, dosya sayısı kotası veya abonelik yok. Klasör ağacını koruyarak kurtarma, derin sektör taraması ve kurtarma öncesi canlı önizleme sunar.

### Neden yaptım?

Kullandığım veri kurtarma programları belli bir boyuttan sonra ücret istiyordu, ben de kendi aracımı yazdım. OpenRecover'ı ilk olarak kendi bilgisayarımın SSD'sinde kullandım ve silinen **268.000'den fazla dosyayı (~40 GB)** kurtardım.

Geliştirirken yapay zekâ desteği (Claude) kullandım ve bunu saklamıyorum. Kod açık; testler depoda, sorun bildirimlerine de açığım.

### Ekran Görüntüleri (Türkçe Arayüz)

| Kaynak Seçimi                                                 | Sonuçlar & Canlı Önizleme                                                   |
|:-------------------------------------------------------------:|:---------------------------------------------------------------------------:|
| ![OpenRecover Türkçe Ana Ekran](docs/screenshots/home_tr.png) | ![OpenRecover Türkçe Sonuçlar ve Önizleme](docs/screenshots/results_tr.png) |

### İndirme

<a href="https://apps.microsoft.com/detail/9p7107gzt7rv?launch=true&mode=full">
  <img src="https://get.microsoft.com/images/en-us%20dark.svg" width="200" alt="Microsoft Store'dan İndir" />
</a>

- **Microsoft Store:** Tek tıkla kurulum ve otomatik güncellemeler için **[Microsoft Store sayfasından](https://apps.microsoft.com/detail/9p7107gzt7rv)** yükleyebilirsiniz.
- **Taşınabilir Sürüm (Kurulum Gerektirmez):** **[GitHub Releases (v0.5.2)](https://github.com/Cukkoo12/OpenRecover/releases/latest)** sayfasından tek başına çalışan **[openrecover.exe](https://github.com/Cukkoo12/OpenRecover/releases/latest/download/openrecover.exe)** (`~7 MB`) dosyasını veya `OpenRecover-v0.5.2-windows-x64.zip` paketini indirebilirsiniz.
- **Linux (ilk sürüm, deneysel):** Aynı sayfada `OpenRecover-v0.5.2-x86_64.AppImage` ve `OpenRecover-v0.5.2-linux-x86_64.tar.gz` var. AppImage'ı çalıştırılabilir yapıp açın (`chmod +x`); diskleri okumak için uygulamadaki **"Yönetici Olarak Aç"** düğmesi `pkexec` ile şifre ister. 0.4.0'dan itibaren Debian / Ubuntu paketi de var: `sudo apt install ./OpenRecover-v0.5.2-amd64.deb`. Flatpak yok, çünkü Flatpak'ın korumalı alanı diski okumak için gereken root yetkisiyle çalışamaz. Sorun görürseniz lütfen bir issue açın.

### Özellikler

#### Güvenlik

- **Taranan disk salt okunur açılır.** OpenRecover ona yazmaz: onarım yapmaz, bölüm tablosunu değiştirmez. Tek istisna sizin onayladığınız gölge kopyadır (Windows'un okutmadığı BitLocker sürücülerinde önerilir): Windows bu anlık görüntüyü sürücünün kendisinde saklar.
- **Kurtardığınız yerin üzerine hiçbir şey kaydedilmez.** Kurtarılan dosyalar, disk imajları, kayıtlı taramalar, tarama ilerlemesi ve bölüm tablosu yedekleri taranan birime kaydedilemez; fiziksel diskin tamamı taranıyorsa o diskteki hiçbir birime. Bunu belirleyemediğinde (Storage Spaces, dinamik disk, ağ klasörü) önce uyarır. Tek bir birim taranırken aynı diskin başka bir bölümüne kaydedebilirsiniz.
- **Disk arızalıysa önce imajını alın.** **Disk İmajı Al** (CLI: `image`) diskin birebir kopyasını (`.img`) başka bir diske alır; kopyayı tarayın, böylece arızalı disk olabildiğince az okunur. Önce sağlam bölümler okunur; okuma hatasında o alan atlanıp sonraki turlarda küçük bloklarla ve sektör sektör yeniden denenir (ddrescue gibi), okunamayanlar imajda sıfır kalır. İlerleme `<imaj>.map` dosyasına düzenli kaydedilir; yarım kalırsa aynı imaj seçilerek kaldığı yerden devam edilir.
- **Bozuk Sektör Desteği:** Okunamayan sektörler atlanıp sıfırla doldurulur; tarama durmaz, etkilenen dosyalar raporda "eksik" olarak görünür.
- **Sizin yerinize yapamayacağı:** Windows ve diğer programlar bağlı bir sürücüye, en çok da sistem sürücüsüne yazmaya devam eder. Dosyalar oradaysa bilgisayarı başka iş için kullanmayın ve taşınabilir `openrecover.exe` dosyasını başka bir sürücüden (örneğin USB bellek) çalıştırın. Programın kendi küçük dosyaları (dil ayarı, hata günlüğü) kullanıcı klasörünüzdedir; o sürücüde çalışmaya başlayınca bellekte tutulur, programı kapatınca yazılır.

#### Diğer özellikler

- **Çoklu Cihaz & İmaj Desteği:** Dahili SSD/HDD (`NVMe`, `SATA`), çıkarılabilir `USB` bellekler, `SD/microSD` kartlar, ham `PhysicalDrive` bölümleri (MBR & GPT) `.img` / `.dd` / `.raw` / `.bin`, `VHD` / `VHDX` / `E01` disk imajları. Windows ve (deneysel olarak) Linux.
- **Saf Rust Dosya Sistemi Motoru:**
  - **NTFS:** Tamponlu hızlı `$MFT` tarayıcı, USA fixup, `$ATTRIBUTE_LIST`, yerleşik (resident) dosyalar, işaretli datarun ve sparse/LZNT1 sıkıştırılmış akışlar, silinen klasörlerde `SequenceNumber + 1` ile ağaç kurma.
  - **exFAT:** `0x05 / 0x40 / 0x41` silinmiş dizin kayıtları, UTF-16LE dosya adları ve alt klasör taraması.
  - **FAT32:** `0xE5` silinmiş kayıtlar ve UCS-2 uzun dosya adı (`LFN`) geri yükleme. Silme, FAT bağlantılarını temizler; parçalı H.264/H.265 `MP4`/`MOV` videolar bu yüzden videonun kendi dizininden birleştirilir.
  - **ReFS (deneysel):** Birimi listeler; silinen dosyaları, ReFS'in yenisini yazarken geride bıraktığı eski klasör sayfalarında adları ve klasörleriyle bulur. Hızlı tarama metadata alanlarını okur; **"Biçimlendirme öncesi dosyaları da bul"** tüm sürücüyü okur. ReFS 3.14 ile denendi (Windows 11 Dev Drive, 4 KB ve 64 KB küme); sıkıştırılmış dosyalar, anlık görüntüler ve yeniden biçimlendirilmiş ReFS birimleri desteklenmiyor.
  - **ext2/3/4:** Dizin bloklarının artık alanında kalan silinmiş adlar, inode tablosu ve günlükteki (jbd2) eski dizin/inode kopyaları (`extundelete` yöntemi; Linux 5.10'dan beri çekirdek silinen adı ve blok haritasını sıfırladığı için günlüksüz ext2 / `^has_journal` birimlerinde ad ve içerik geri gelmez, Derin Tarama kalır); 64-bit grup tanımlayıcıları, `flex_bg`, extent ağaçları, dolaylı bloklar, satır içi (inline) veri ve htree dizinleri okunur. Birincil süper blok veya grup tanımlayıcı tablosu silinmiş/bozulmuşsa yedek süper blok ve tanımlayıcılar kullanılır (en iyi çaba: yedekler son `mkfs` / yeniden boyutlandırma / `fsck` anındaki durumu taşır; yeniden `mkfs` yapılmış birimde yeni, boş dosya sistemi görünür). `bigalloc`, şifreli dosyalar ve harici günlük desteklenmez.
  - **HFS+ / HFSX (Mac OS Genişletilmiş):** Birimi listeler; silinen dosyaları günlükteki eski katalog düğümü kopyalarında, katalog düğümlerinin boş alanında ve artık kullanılmayan katalog düğümlerinde bulur: adları (Unicode yeniden birleştirilir, `ö` tek harf kalır), klasörleri, tarihleri ve blokları ile. Blokları artık başka bir dosyaya ait olan silinmiş dosya "Üzerine Yazılmış" olarak işaretlenir. HFS sarmalayıcı içindeki birimler ve sabit bağlantılar okunur. macOS'un sıkıştırdığı (`decmpfs`) dosyalar atlanır.
  - **APFS:** Bir kapsayıcının tüm birimlerini listeler; silinen dosyaları kapsayıcının sakladığı eski kontrol noktalarının ağaçlarında ve anlık görüntülerde (snapshot) bulur; **"Biçimlendirme öncesi dosyaları da bul"** seçiliyse boş alanda kalan eski ağaç düğümlerinde de arar (APFS'in yazma sırasında kopyalama yöntemi silinen dosyaların çoğunu orada bırakır). Blokları yeniden kullanılan silinmiş dosya (alan yöneticisine göre) "Üzerine Yazılmış" olarak işaretlenir. Şifreli (FileVault) birimler ve macOS'un sıkıştırdığı dosyalar atlanır.
  - **Derin Tarama (Raw Carving, çok çekirdekli):** Fotoğraf `JPG`, `PNG`, `GIF`, `BMP`, `WEBP`, `HEIC/AVIF`, `PSD`, `ICO`, kamera RAW `CR2/CR3/NEF/ARW/DNG`; video/ses `MP4`, `MOV`, `MKV/WebM`, `AVI`, `WMV/WMA`, `FLV`, `WAV`, `MP3`, `FLAC`, `OGG/Opus`, `M4A`, `MIDI`, `3GP`; belge `PDF`, `DOCX/XLSX/PPTX`, `DOC/XLS/PPT`, `ODT/ODS/ODP`, `EPUB`, `RTF`; arşiv `ZIP`, `RAR`, `7z`, `APK`; ayrıca `SQLite`. Her dosyanın boyutu kendi yapısından hesaplanır, dosyalar eksik ya da fazlalıklı çıkmaz. Hangi türlerin aranacağı seçilebilir (ör. yalnızca fotoğraflar). 4 GB'tan büyük videolar ve arşivler de bulunur; bölünmüş RAR setlerinin tüm parçaları aynı temel adı alır (`carved_000001.part1.rar`, `carved_000001.part2.rar`, ...), böylece WinRAR / 7-Zip seti yeniden adlandırmadan açar. Diskte iki parçaya bölünmüş PNG fotoğraflar ile MP4/MOV (H.264/HEVC) videolar ve dört parçaya kadar bölünmüş JPEG fotoğraflar da parçaları bulunup birleştirilerek kurtarılır (JPEG verisi çözülerek, PNG parça CRC'leri ve videonun örnek tablosuyla doğrulanır).
- **Biçimlendirilmiş Sürücüler (NTFS, FAT32, exFAT):** **"Biçimlendirme öncesi dosyaları da bul"** (CLI: `--old-records`) önceki dosya sisteminden kalanlar için tüm sürücüyü okur: NTFS dosya kayıtları ile FAT32 / exFAT klasörleri; hızlı biçimlendirmeden sonra adları ve klasörleri geri getirir. FAT32 ve exFAT'te eski kök klasörün üzerine biçimlendirme yazar: oradaki dosyalar için Derin Tarama gerekir, içindeki klasörler `Folder_<küme>` adıyla gelir. Parçalı dosyalar, exFAT biçimlendirmesinin sürücüde bıraktığı eski FAT'ten birleştirilir. FAT32 biçimlendirmesi ya da klasörün biçimlendirmeden önce silinmesi bunu temizler: o zaman H.264/H.265 `MP4`/`MOV` videolar kendi dizinlerinden birleştirilir, diğer dosyalar ilk kümelerinden tek parça okunur. Yeri kesin bilinmeyenler ve türüne uygun başlamayanlar eksik olarak işaretlenir.
- **Silinme İzleri (NTFS):** yalnızca adı kalmış dosyalar seçeneğiyle, adlar ve silinme zamanları değişiklik günlüğünden (`$UsnJrnl`) ve `$LogFile`'dan da okunur. Derin tarama artık Windows programlarını (`EXE`/`DLL`), `ISO` ve `VHDX` imajlarını ve metin dosyalarını da bulur.
- **Dürüst Dosya Durumu:** NTFS `$Bitmap`, FAT tablosu ve exFAT ayırma haritası okunur; silindikten sonra alanı başka dosyaya verilmiş dosyalar **"Üzerine Yazılmış"** olarak işaretlenir. TRIM ile sıfırlanmış dosyalar `_TRIM_Zeroed` altına ayrılır.
- **Sanal RAID:** bir RAID ya da NAS'ın diskleri veya imajları, oluşturdukları tek birim olarak okunabilir: JBOD, RAID 0, RAID 1 ve RAID 5 (dört eşlik düzeninin hepsi); bir diski eksik RAID 5 diğerlerinden yeniden kurulur. Çoğu NAS'ın kullandığı Linux yazılım RAID'i (md) disklerdeki üst bloklardan tek tıkla kurulur (CLI: `md:disk1,disk2,disk3`); diğer diziler için seviye, parça boyutu ve sıra elle girilir (CLI: `raid5:64k:ls:disk1,disk2,missing`). Storage Spaces henüz desteklenmiyor.
- **Disk Görüntüleyici:** herhangi bir sürücüyü ya da imajı sektör sektör gösteren salt okunur hex görünümü; sektörde ne olduğunu adlandırır (MBR, GPT, NTFS / FAT32 / exFAT önyükleme sektörleri, NTFS dosya kayıtları, FAT ve exFAT klasör girdileri, ext süper blokları), seçilen baytı sayı olarak gösterir, bayta, sektöre ya da bölüme gider, metin veya hex bayt arar. Önizlemedeki "Diskte göster" bulunan dosyanın başladığı yeri açar.
- **Kayıp Bölüm Arama:** Bölüm tablosu silinmiş veya bozulmuş disklerde NTFS, FAT32 ve exFAT bölümlerini önyükleme sektörlerinden (NTFS'te bölüm sonundaki yedekten de) bulur.
- **Kayıp / RAW Bölümdeki Dosyalar:** Bulunan kayıp bölümlerde silinmemiş dosyalar da listelenir. Önyükleme sektörü bozuksa yedeği (NTFS: son sektör, FAT32: 6. sektör, exFAT: 12. sektör), `$MFT` bozuksa `$MFTMirr` kullanılır.
- **Bölüm Tablosu Yedeği:** Tüm bir fiziksel disk seçiliyken **"Bölüm Tablosunu Kaydet"** (CLI: `backup-table <kaynak> <çıktı.txt> [--search]`) bir `.txt` rapor yazar: tablo türü (MBR/GPT), bölümler, aramayla bulunan kayıp bölümler ve kaydedilen her parçanın diskte nereden alındığı. Yanına diskin ilk ve son 1 MB'ının ve tüm EBR sektörlerinin ham kopyasını içeren bir `.bin` yazar. Diske hiçbir şey yazmaz; rapor bir parçanın elle nasıl geri konabileceğini anlatır. TestDisk'in "yazma" özelliğinin güvenli yarısıdır.
- **Geri Dönüşüm Kutusu:** Boşaltılmış Geri Dönüşüm Kutusundaki `$R…` dosyalarına orijinal adları ve klasörleri geri verilir.
- **Gölge Kopyalar (Önceki Sürümler):** Windows'un C: için aldığı tarihli anlık görüntüler ana ekranda listelenir. Birini taradığınızda o tarihten sonra silinen ya da değişen dosyalar gösterilir; SSD'de TRIM ile silinmiş dosyalar bile burada sağlam durabilir. (Yönetici yetkisi gerekir.)
- **BitLocker Kilidini Açma:** BitLocker ile şifrelenmiş bir birimi ya da imajı (BitLocker To Go dahil) Windows olmadan, parolası veya 48 haneli kurtarma anahtarıyla okur: ana ekranda **BitLocker kilidini aç**'a basın ya da taramayı başlatın, program sorar. Askıya alınmış birim kendiliğinden açılır. Anahtar yalnızca bellekte kalır. Yalnızca TPM ya da başlangıç anahtarıyla açılan birimler ve Vista dönemi birimler desteklenmez. CLI: `--bitlocker`.
- **BitLocker'lı Sürücüler:** Bazı Windows sürümleri BitLocker ile şifreli birimlerin ham okunmasını reddeder. OpenRecover bunu algılar ve sürücünün geçici bir gölge kopyası (anlık görüntüsü) üzerinden taramayı önerir; kopya onayınızla alınır ve program kapanınca silinir. CLI: `--snapshot`. (Yönetici yetkisi gerekir.)
- **Kurtarma Raporu ve Doğrulama:** Her kurtarmada hedef klasöre dosya dosya durum, boyut ve hata nedenini içeren bir CSV rapor yazılır. "Doğrula" açıkken her dosya açılıp denenir (fotoğraf çözülüyor mu, ZIP/Office CRC'leri tutuyor mu, PDF ve MP4 yapısı tam mı) ve SHA-256 özeti rapora yazılır. Önceki kurtarmaların üzerine asla yazılmaz.
- **Küçük Resim Görünümü:** Sonuçlar fotoğraf ızgarası olarak da görüntülenebilir; binlerce `carved_…jpg` arasında aradığınızı bulmak kolaylaşır.
- **Yalnızca Boş Alanı Tara:** Derin tarama, silinmemiş dosyaların kapladığı alanı atlayabilir (NTFS, FAT32, exFAT, ext4, HFS+, APFS): daha hızlıdır ve mevcut dosyaların kopyaları sonuçlara karışmaz.
- **Yalnızca Adı Kalmış Dosyalar (NTFS, ext4):** **"Yalnızca adı kalmış dosyaları da bul (NTFS, ext4)"** seçeneği (CLI: `--names`) NTFS klasör indekslerinin (`$I30`) ve ext4 dizin bloklarının kullanılmayan kısmında kalan kayıtları okur. Bu dosyaların verisi artık başka dosyalara ait olduğundan kurtarılamaz, ama adı, boyutu ve tarihi "bu dosya buradaydı" diye listelenir. Tarama süresini uzattığı için varsayılan olarak kapalıdır. **"Yalnızca Ad"** durumuyla gösterilir; kurtarma bunlar için boş dosya yazmaz.
- **Hafif ve Arka Plan Dostu:** Milyonlarca dosyalı sürücülerde daha az bellek kullanır; tarama ve kurtarma düşük öncelikle çalışır, böylece arka planda çalışırken oyun ya da video takılmaz.
- **Tarihler ve Sıralama:** "Değiştirilme" sütunu, tüm sütunlara göre sıralama; kurtarılan dosyalar orijinal tarihlerini korur.
- **Klasör Tara:** Bir klasör seçin (ör. Masaüstü); klasörün sürücüsü hızlı taranır ve sonuçlar doğrudan o klasör ve alt klasörleriyle açılır. Sonuç ekranındaki klasör ağacında da klasör klasör gezinebilirsiniz.
- **Taramayı Kaydet / Aç:** Uzun taramalar `.orscan` dosyasına kaydedilip sonra yeniden açılabilir.
- **Yarım Kalan Taramaya Devam:** Derin / Birleşik tarama ilerlemesi yaklaşık 30 sn'de bir kaydedilir; uygulama kapansa, çökse, tarama durdurulsa ya da bilgisayar yeniden başlasa bile aynı kaynağı aynı ayarlarla tekrar taradığınızda "Kaldığı yerden devam et" seçeneği sunulur (CLI: `--resume`). Kayıt tarama bitince ya da 30 gün sonra silinir; geçici gölge kopya (`--snapshot`) taramaları devam ettirilemez.
- **Kurtarma Öncesi Canlı Önizleme:** Fotoğraflar (`PNG`, `JPG`, `GIF`, `BMP`, `WEBP`), UTF-8 metin/JSON/kod dosyaları ve Hex dökümü uygulama içinden canlı görüntülenir.
- **Modern Turuncu-Beyaz Arayüz & 7 Dil:** Türkçe, İngilizce, Almanca, İspanyolca, Brezilya Portekizcesi, Fransızca ve Rusça arayüz; ilk açılışta sistem dilinden seçilir, uygulama içinden anlık değiştirilir ve seçiminiz hatırlanır.
- **Otomasyon İçin CLI (`openrecover-cli`):** Tarama, kurtarma, kayıp bölüm arama, bölüm tablosu yedeği ve imaj alma için küçük (~1 MB) komut satırı aracı (`--verify`, `--free-space`, `--types`, `--include-existing`, `--names`, `--snapshot`, `--resume`, `--partition`). CLI'daki `--verify` fotoğrafların yapısını kontrol eder (PNG parça CRC'leri, JPEG/GIF işaretleri, BMP/WebP boyutları); arayüzdeki "Doğrula" fotoğrafları ayrıca tamamen çözerek dener.

### PhotoRec ve TestDisk ile Karşılaştırma

[PhotoRec ve TestDisk](https://www.cgsecurity.org/) bu işin köklü ücretsiz araçlarıdır ve bazı işlerde daha iyi seçimdir. Onlarla ilgili sütunlar CGSecurity'nin 7.2 sürümü belgelerine dayanır.

| | OpenRecover | PhotoRec | TestDisk |
|---|---|---|---|
| Özgün ad ve klasörler | Evet, dosya sisteminden; Derin Tarama içeriği adsız bulur | Hayır (içeriğe göre kurtarır) | Evet, FAT, exFAT, NTFS, ext2'de silineni geri alırken |
| Silinen dosyaları okuduğu sistemler | NTFS, exFAT, FAT32, ext2/3/4 (yeni Linux çekirdeklerinde çoğu kez az), HFS+, APFS, ReFS (deneysel) | fark etmez: dosya sistemine bakmaz | FAT, exFAT, NTFS, ext2 (ext3/ext4 değil) |
| İçeriğe göre kurtarma | Yaklaşık 60 dosya uzantısı | 480'den fazla uzantı (yaklaşık 300 aile) | Yok |
| Arayüz | Grafik arayüz (7 dil) ve komut satırı | Metin menüleri; grafik sürümü QPhotoRec | Metin menüleri |
| Çalıştığı sistemler | Windows; Linux (deneysel) | Windows, macOS, Linux, BSD, DOS | Windows, macOS, Linux, BSD, DOS |
| Disk imajı alma | Var: bozuk alanı atlar, sonra yeniden dener, kaldığı yerden sürer | Belgelenmiş bir özellik değil | Var: bir bölümün ham imajı |
| Okuduğu disk imajları | ham, VHD, VHDX, E01 | ham, E01 | ham, E01 |
| Bölüm tablosu ve önyükleme sektörü onarımı | Yok (kayıp bölümleri bulur, tabloyu yedekler) | Yok | **Var**, asıl gücü bu |
| RAID | JBOD, RAID 0 / 1 / 5 ve Linux md'yi disklerden kurar | Yok (sistemin kurduğu dizide çalışır) | Dizi kurmaz; Linux RAID üyesi bölümleri bulur |
| BitLocker | Parola veya kurtarma anahtarıyla açar | Önce açılmalı (ör. Windows'ta) | Önce açılmalı (ör. Windows'ta) |
| Lisans | MIT | GPL v2+ | GPL v2+ |

**Onların önde olduğu yerler:** PhotoRec çok daha fazla dosya türü tanır ve arkasında uzun yılların gerçek kullanımı var; OpenRecover genç bir program ve birçok özelliği yalnız test disklerinde denendi. TestDisk bozulmuş bölüm tablosunu veya önyükleme sektörünü yerine yazabilir; OpenRecover bunu bilerek yapmaz. İkisi de macOS, BSD ve DOS'ta çalışır. OpenRecover dosyanızı bulamazsa diskin imajında PhotoRec'i deneyin.

### Kaynaktan Derleme

```bash
cargo test --locked
cargo build --release --locked
```

Çıktılar `target/release/openrecover.exe` (GUI) ve `target/release/openrecover-cli.exe` (CLI) konumunda oluşur.

> **Windows Notu:** Canlı `C:`, `D:`, USB bellek veya SD kart blok cihazlarını okumak için Yönetici yetkisi gerekir (üst çubuktan **"Yönetici Olarak Aç"** butonuna tıklayın). `.img` / `.dd` / `.raw` disk imajları yönetici izni olmadan açılır; isterseniz doğrudan şu şekilde başlatabilirsiniz:
> 
> ```powershell
> openrecover.exe disk_imaji.img --scan
> ```

### CLI Kullanımı

```powershell
# Algılanan diskleri ve bölümleri listele
openrecover-cli list

# C: diskinde silinen AppData/Roaming dosyalarını tara ve güvenle D:\Restored içine çıkar
openrecover-cli scan C: --mode quick --filter AppData/Roaming --out D:\Restored

# Bir SD kart imajında Hızlı + Derin (birleşik) tarama yap ve taramayı kaydet
openrecover-cli scan sdcard.img --mode combined --out D:\SD_Recovered --save D:\sd.orscan

# Bölüm tablosu silinmiş diskte kayıp bölümleri bul, sonra bulunan bölümü tara
openrecover-cli find-partitions phys:1
openrecover-cli scan phys:1 --at 1048576 --out D:\Kayip_Bolum

# Arızalı diskin önce imajını al (ilerleme E:\arizali_disk.img.map dosyasında; yarım kalırsa aynı komutla devam eder)
openrecover-cli image phys:1 E:\arizali_disk.img --retries 3

# Diskin bölüm tablosunu (ve kayıp bölümleri) bir dosyaya yedekle; diske yazmaz
openrecover-cli backup-table phys:1 D:\disk1_bolumler.txt --search

# BitLocker'lı sürücüyü geçici gölge kopya üzerinden tara (Yönetici gerekir)
openrecover-cli scan C: --mode quick --snapshot --out D:\Restored

# BitLocker'lı bir imajın kilidini kurtarma anahtarıyla açıp tara
openrecover-cli scan E:\bitlocker.img --mode quick --bitlocker 111111-222222-333333-444444-555555-111111-222222-333333 --out D:\Restored
```

---

## Support / Destek

OpenRecover is 100% free with no paywalls or quotas. If it helped you recover important files, you can optionally support the project:  
OpenRecover tamamen ücretsiz ve kotasızdır. Önemli dosyalarınızı kurtarmanıza yardımcı olduysa projeye destek olabilirsiniz:

[![Buy Me A Coffee](https://img.shields.io/badge/Buy%20Me%20A%20Coffee-Cukkoo-ea580c?style=for-the-badge&logo=buy-me-a-coffee&logoColor=white)](https://buymeacoffee.com/Cukkoo)

---

## License & Privacy / Lisans & Gizlilik

- [MIT License](LICENSE)
- [Privacy Policy / Gizlilik Politikası](PRIVACY.md) (100% offline, zero telemetry)
