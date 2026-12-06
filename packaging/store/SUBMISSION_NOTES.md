# Microsoft Store Submission Guide — OpenRecover

This guide summarizes everything prepared in this repository for publishing **OpenRecover** to the Microsoft Store via **Partner Center** (`https://storedeveloper.microsoft.com`).

---

## 1. Register & Reserve App Name (Partner Center)

1. Sign in at https://storedeveloper.microsoft.com with your personal Microsoft Account (free individual developer registration; requires government photo ID + selfie verification).
2. Go to **Apps and games** → **New app** → **MSIX or PWA app**.
3. Reserve the name **`OpenRecover`**.
4. Open **Product management → Product identity** and copy:
   - **`Package/Identity/Name`**
   - **`Package/Identity/Publisher`** (`CN=...`)
   - **`Package/Properties/PublisherDisplayName`**

---

## 2. Build Unsigned Store `.msix`

Run from the repository root (`D:\Ai\OpenRecover`) substituting your Partner Center values:

```powershell
.\packaging\msix\build_msix.ps1 `
    -IdentityName "<Package/Identity/Name>" `
    -Publisher "<CN=...>" `
    -PublisherDisplayName "<PublisherDisplayName>" `
    -Version "0.1.9.0"
```

Output: `dist\OpenRecover-0.1.9.0-x64.msix` (**unsigned**, as required — Microsoft signs Store packages with Microsoft's Store certificate automatically after certification).

> Note: Microsoft Store requires the 4th version segment (revision) to stay `0` (e.g., `0.1.0.0`, `0.2.0.0`).

---

## 3. Store Listing Fields & Assets (Partner Center)

- **Category:** `Utilities & tools` → `File managers` (or `System utilities`)
- **Pricing & Availability:** Free (`$0`), All Markets
- **Privacy Policy URL:**  
  `https://github.com/Cukkoo12/OpenRecover/blob/main/PRIVACY.md`
- **Website:**  
  `https://github.com/Cukkoo12/OpenRecover`
- **Support Contact / URL:**  
  `https://github.com/Cukkoo12/OpenRecover/issues`
- **License Terms:**  
  `https://github.com/Cukkoo12/OpenRecover/blob/main/LICENSE`
- **Voluntary Donation (Policy 10.8.2):** The MSIX includes the optional "Buy Me a Coffee" button, which opens `https://buymeacoffee.com/Cukkoo` in the user's default browser. Donations are fully voluntary and unlock **no** features, content, or ad removal, so the Microsoft Store in-product purchase API is not required (Store Policies 7.20, §10.8.1–10.8.2). Payment is processed entirely by Buy Me a Coffee (a secure third-party provider) on its own website; the app never handles payment data.
  - In Partner Center **Submission options / Properties**, tick the box declaring use of a **secure third-party purchase API** (required by §10.8.2).
  - To ship without the button, build with `-ExcludeDonateButton` (compiles with `--no-default-features`).
- **Store Logo (300x300 PNG):**  
  Upload `packaging/store/StoreLogo_300x300.png`
- **Desktop Screenshots (1493x972 PNG, satisfies >= 1366x768 minimum):**
  - English listing (`en-US`): `docs/screenshots/home_en.png`, `docs/screenshots/results_en.png`
  - Turkish listing (`tr-TR`): `docs/screenshots/home_tr.png`, `docs/screenshots/results_tr.png`

### Listing Descriptions (Copy-Paste Ready)

#### English (`en-US`)
**Short description:**  
Fast, free, open-source file recovery for SSDs, HDDs, USB drives, SD cards, and disk images — with zero paywalls or file-size limits.

**Description:**  
OpenRecover is a free, open-source, 100% offline data recovery application built in Pure Rust. Unlike freemium recovery tools capped at 500 MB or 4,000 files, OpenRecover restores files with full folder hierarchy and zero limits.

Key capabilities:
- NTFS, exFAT and FAT32: deleted files with their original names, folders and dates
- Deep scan for 30+ file types: photos (JPG, PNG, HEIC, camera RAW), videos (MP4, MOV, MKV), audio (MP3, WAV), documents (PDF, Word, Excel, PowerPoint), archives (ZIP, RAR, 7z)
- Marks files that were overwritten after deletion, so you know what is really recoverable
- Keeps going over bad sectors; can image a failing disk first and scan the copy
- Finds lost partitions after a deleted or damaged partition table
- Restores original names of files from an emptied Recycle Bin
- Live preview before recovery, sort by date/size/name, save and reopen scans
- CSV recovery report; never writes onto the disk being scanned
- Command-line tool included (`openrecover-cli.exe`)
- English & Turkish interface (`EN | TR`)

#### Türkçe (`tr-TR`)
**Kısa açıklama:**  
SSD, HDD, USB bellek, SD kart ve disk imajları için ücretsiz, kotasız ve açık kaynaklı dosya kurtarma uygulaması.

**Açıklama:**  
OpenRecover; tamamen Pure Rust ile geliştirilmiş, %100 çevrimdışı çalışan ücretsiz ve açık kaynaklı bir veri kurtarma uygulamasıdır. 500 MB veya dosya sayısı sınırı olmadan klasör yapısını koruyarak kurtarma yapar.

Özellikler:
- NTFS, exFAT ve FAT32: silinen dosyalar orijinal adları, klasörleri ve tarihleriyle
- 30'dan fazla dosya türü için derin tarama: fotoğraf (JPG, PNG, HEIC, kamera RAW), video (MP4, MOV, MKV), ses (MP3, WAV), belge (PDF, Word, Excel, PowerPoint), arşiv (ZIP, RAR, 7z)
- Silindikten sonra üzerine yazılmış dosyaları işaretler; neyin gerçekten kurtarılabileceğini gösterir
- Bozuk sektörlerde durmaz; arızalı diskin önce imajını alıp kopyayı taramanızı sağlar
- Bölüm tablosu silinmiş veya bozulmuş disklerde kayıp bölümleri bulur
- Boşaltılmış Geri Dönüşüm Kutusundaki dosyalara orijinal adlarını geri verir
- Kurtarma öncesi canlı önizleme, tarih/boyut/ada göre sıralama, taramayı kaydetme ve açma
- CSV kurtarma raporu; taranan diskin üzerine asla yazmaz
- Dahili komut satırı aracı (`openrecover-cli`)
- 7 dilde arayüz: Türkçe, İngilizce, Almanca, İspanyolca, Portekizce (Brezilya), Fransızca, Rusça

---

## 4. `runFullTrust` Justification & Notes for Certification

When Partner Center displays the **Restricted capability (`runFullTrust`)** prompt on **Submission options**, paste this explanation:

> OpenRecover is a classic Win32 desktop data recovery utility packaged via MSIX (`openrecover.exe`). It declares `runFullTrust` solely to perform local, read-only filesystem and disk-image recovery operations and save restored files to user-chosen destination folders outside the app container. The application launches as a standard user with zero network activity (`internetClient` is not declared) and collects no user data. Disk image files (`.img`, `.dd`, `.raw`, `.bin`) can be scanned immediately without elevation; only reading live system/USB block devices on Windows requires standard Windows Administrator privileges when initiated by the user.

### Notes for Certification (Testers)
> OpenRecover runs 100% offline with no sign-in required. To test immediately without Administrator privileges, click **"Open Image"** in the top bar (or **"+ Select Disk Image (.img / .dd / .raw)"** on the home screen) and select any `.img`, `.dd`, `.raw`, or `.bin` disk image file (or launch `openrecover.exe path\to\image.img --scan`). Live physical drive recovery requires Windows Administrator privileges for raw volume read access (`\\.\X:`), which users can run via **"Run as Admin"** or Start Menu → **Run as administrator**. The optional "Buy Me a Coffee" button only opens an external voluntary donation page in the default browser; donating unlocks no features, and all app functionality is free and identical with or without a donation.
