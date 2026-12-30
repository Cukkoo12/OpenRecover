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
    -Version "0.5.1.0"
```

Output: `dist\OpenRecover-0.5.1.0-x64.msix` (**unsigned**, as required — Microsoft signs Store packages with Microsoft's Store certificate automatically after certification).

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
  - German listing (`de-DE`): `docs/screenshots/home_de.png`, `docs/screenshots/results_de.png`
  - Spanish listing (`es-ES`): `docs/screenshots/home_es.png`, `docs/screenshots/results_es.png`
  - Portuguese (Brazil) listing (`pt-BR`): `docs/screenshots/home_pt.png`, `docs/screenshots/results_pt.png`
  - French listing (`fr-FR`): `docs/screenshots/home_fr.png`, `docs/screenshots/results_fr.png`
  - Russian listing (`ru-RU`): `docs/screenshots/home_ru.png`, `docs/screenshots/results_ru.png`

### Listing Descriptions (Copy-Paste Ready)

Each language block has the **Short description**, the **Description**, up to 7 **Product features** (Partner Center "Features" field, max 200 characters each) and 7 **Search keywords** (max 40 characters each, max 21 words in total).

#### English (`en-US`)
**Short description:**  
Fast, free, open-source file recovery for SSDs, HDDs, USB drives, SD cards, and disk images (NTFS, exFAT, FAT32, ext4) — with zero paywalls or file-size limits.

**Description:**  
OpenRecover is a free, open-source, 100% offline data recovery application built in Pure Rust. Unlike freemium recovery tools capped at 500 MB or 4,000 files, OpenRecover restores files with full folder hierarchy and zero limits.

Key capabilities:
- NTFS, exFAT and FAT32: deleted files with their original names, folders and dates
- Formatted NTFS, FAT32 and exFAT drives: can find files from before a quick format, with their names and folders
- Lists names and deletion times of deleted files from the NTFS change journals
- Unlocks BitLocker drives and images with their password or 48-digit recovery key
- Mac drives (HFS+ and APFS): finds deleted files with their names and folders
- ReFS (experimental): finds deleted files; only tested on ReFS 3.14 disks written by Windows 11
- Reads RAID and NAS disks (JBOD, RAID 0, 1, 5, Linux md) as one volume
- Read-only disk viewer that shows any sector in hex and names what it holds
- Deep scan also finds text and code files, Windows programs, ISO and VHDX images
- Opens VHD, VHDX and E01 disk images as well as raw ones
- ext2/3/4 (Linux drives): finds deleted files from leftovers in directory blocks and the journal; uses backup superblocks if the main one is damaged
- Deep scan for 30+ file types: photos (JPG, PNG, HEIC, camera RAW), videos (MP4, MOV, MKV), audio (MP3, WAV), documents (PDF, Word, Excel, PowerPoint), archives (ZIP, RAR, 7z)
- Rejoins JPEG photos split into up to four pieces, and PNG and MP4/MOV files split into two
- Deep scan of the free space only: faster, with no copies of existing files in the results; an interrupted deep scan can be resumed
- Marks files that were overwritten after deletion, so you know what is really recoverable
- Keeps going over bad sectors; safely images a failing drive in several passes (ddrescue-style, resumable through a map file) and scans the copy
- Finds lost partitions after a deleted or damaged partition table, and saves a backup of the partition table (report plus raw copy of the disk's first and last megabyte)
- Scans BitLocker drives through a temporary shadow copy (needs Administrator)
- Scans Windows shadow copies (Previous Versions): files deleted or changed since the snapshot, even ones TRIM wiped on an SSD (needs Administrator)
- Restores original names of files from an emptied Recycle Bin
- Optional "Verify": opens each recovered file to test it and writes its SHA-256 into the report
- Live preview before recovery, thumbnail view, sort by date/size/name, save and reopen scans
- CSV recovery report; opens the scanned drive read-only and won't save onto it
- Command-line tool included (`openrecover-cli.exe`)
- Interface in 7 languages: English, Türkçe, Deutsch, Español, Português (Brasil), Français, Русский

**Product features:**
- Recovers deleted files from NTFS, exFAT, FAT32, ReFS (experimental), ext2/3/4, HFS+ and APFS with names and folders, also from before a quick format on NTFS, FAT32 and exFAT
- Deep Scan for 40+ file types: photos, camera RAW, video, audio, documents, text, programs and archives; rejoins split JPEG, PNG and MP4 files
- Marks files that were overwritten after deletion, so you know what is really recoverable
- Safely images failing drives (ddrescue-style, resumable) and scans the copy; keeps going over bad sectors
- Unlocks BitLocker with its password or recovery key, reads RAID and NAS disks as one volume, and scans Windows shadow copies (Previous Versions)
- Verifies recovered files and writes SHA-256 hashes to a CSV report; opens the scanned drive read-only and won't save onto it
- Free, open source, 100% offline, no file-size limits; interface in 7 languages

**What's new in this version:**
- Files stored in several pieces on exFAT USB sticks and SD cards, often large videos, now come back whole, with their names: deleted ones and ones from before a quick format
- Files whose pieces can't be located for sure are marked as possibly damaged
- Fixed: some files in large folders were missed after a format

**Search keywords:**
- file recovery
- undelete
- data recovery
- SD card recovery
- USB drive recovery
- partition recovery
- disk image recovery

#### Türkçe (`tr-TR`)
**Kısa açıklama:**  
SSD, HDD, USB bellek, SD kart ve disk imajları için ücretsiz, kotasız ve açık kaynaklı dosya kurtarma uygulaması (NTFS, exFAT, FAT32, ext4).

**Açıklama:**  
OpenRecover; tamamen Pure Rust ile geliştirilmiş, %100 çevrimdışı çalışan ücretsiz ve açık kaynaklı bir veri kurtarma uygulamasıdır. 500 MB veya dosya sayısı sınırı olmadan klasör yapısını koruyarak kurtarma yapar.

Özellikler:
- NTFS, exFAT ve FAT32: silinen dosyalar orijinal adları, klasörleri ve tarihleriyle
- Biçimlendirilmiş NTFS, FAT32 ve exFAT sürücüler: hızlı biçimlendirme öncesi dosyaları adları ve klasörleriyle bulabilir
- Silinen dosyaların adlarını ve silinme zamanlarını NTFS değişiklik günlüklerinden listeler
- BitLocker'lı sürücü ve imajların kilidini parola veya 48 haneli kurtarma anahtarıyla açar
- Mac diskleri (HFS+ ve APFS): silinen dosyaları adları ve klasörleriyle bulur
- ReFS (deneysel): silinen dosyaları bulur; yalnız Windows 11'in yazdığı ReFS 3.14 disklerde denendi
- RAID ve NAS disklerini (JBOD, RAID 0, 1, 5, Linux md) tek birim olarak okur
- Her sektörü hex olarak gösteren ve ne olduğunu adlandıran salt okunur disk görüntüleyici
- Derin tarama metin ve kod dosyalarını, Windows programlarını, ISO ve VHDX imajlarını da bulur
- Ham imajların yanında VHD, VHDX ve E01 disk imajlarını da açar
- ext2/3/4 (Linux diskleri): silinen dosyaları dizin bloklarında ve günlükte kalan izlerden bulur; ana süper blok bozuksa yedek süper blokları kullanır
- 30'dan fazla dosya türü için derin tarama: fotoğraf (JPG, PNG, HEIC, kamera RAW), video (MP4, MOV, MKV), ses (MP3, WAV), belge (PDF, Word, Excel, PowerPoint), arşiv (ZIP, RAR, 7z)
- Dört parçaya kadar bölünmüş JPEG fotoğrafları ve ikiye bölünmüş PNG ile MP4/MOV dosyalarını birleştirir
- Yalnızca boş alanı derin tarama: daha hızlıdır, mevcut dosyaların kopyaları sonuçlara karışmaz; yarım kalan derin tarama kaldığı yerden sürdürülebilir
- Silindikten sonra üzerine yazılmış dosyaları işaretler; neyin gerçekten kurtarılabileceğini gösterir
- Bozuk sektörlerde durmaz; arızalı diskin imajını birkaç turda güvenle alır (ddrescue tarzı, harita dosyasıyla kaldığı yerden devam eder) ve kopyayı taramanızı sağlar
- Bölüm tablosu silinmiş veya bozulmuş disklerde kayıp bölümleri bulur; bölüm tablosunun yedeğini kaydeder (rapor ile diskin ilk ve son 1 MB'ının ham kopyası)
- BitLocker'lı sürücüleri geçici gölge kopya üzerinden tarar (Yönetici gerekir)
- Windows gölge kopyalarını (Önceki Sürümler) tarar: anlık görüntüden sonra silinen veya değişen dosyalar, SSD'de TRIM ile silinenler bile (Yönetici gerekir)
- Boşaltılmış Geri Dönüşüm Kutusundaki dosyalara orijinal adlarını geri verir
- İsteğe bağlı "Doğrula": kurtarılan her dosyayı açıp dener ve SHA-256 özetini rapora yazar
- Kurtarma öncesi canlı önizleme, küçük resim görünümü, tarih/boyut/ada göre sıralama, taramayı kaydetme ve açma
- CSV kurtarma raporu; taranan diski salt okunur açar ve üzerine kaydetmez
- Dahili komut satırı aracı (`openrecover-cli`)
- 7 dilde arayüz: Türkçe, İngilizce, Almanca, İspanyolca, Portekizce (Brezilya), Fransızca, Rusça

**Ürün özellikleri:**
- NTFS, exFAT, FAT32, ReFS (deneysel), ext2/3/4, HFS+ ve APFS'ten silinen dosyaları adları ve klasörleriyle kurtarır; NTFS, FAT32, exFAT'te biçimlendirme öncesini de bulur
- 40'tan fazla tür için Derin Tarama: fotoğraf, video, ses, belge, metin, program, arşiv; ikiye bölünmüş JPEG, PNG ve MP4 dosyalarını birleştirir
- Silindikten sonra üzerine yazılmış dosyaları işaretler; neyin gerçekten kurtarılabileceğini gösterir
- Arızalı diskin imajını güvenle alır (ddrescue tarzı, kaldığı yerden devam eder) ve kopyayı tarar; bozuk sektörlerde durmaz
- BitLocker'ı parola veya kurtarma anahtarıyla açar, RAID ve NAS disklerini tek birim okur, Windows gölge kopyalarını (Önceki Sürümler) tarar
- Kurtarılan dosyaları doğrular, SHA-256 özetlerini CSV rapora yazar; taranan diski salt okunur açar ve üzerine kaydetmez
- Ücretsiz, açık kaynaklı, %100 çevrimdışı, dosya boyutu sınırı yok; 7 dilde arayüz

**Bu sürümdeki yenilikler:**
- exFAT USB ve SD kartlarda parçalar halinde duran dosyalar (çoğunlukla büyük videolar) artık adlarıyla ve bütün olarak geliyor: hem silinenler hem hızlı biçimlendirme öncesinden kalanlar
- Parçalarının yeri kesin bulunamayan dosyalar hasarlı olabilir diye işaretleniyor
- Düzeltildi: biçimlendirme sonrası büyük klasörlerdeki bazı dosyalar atlanıyordu

**Arama anahtar kelimeleri:**
- dosya kurtarma
- silinen dosyaları kurtar
- veri kurtarma
- SD kart kurtarma
- USB bellek kurtarma
- bölüm kurtarma
- disk imajı

#### Deutsch (de-DE)
**Kurzbeschreibung:**  
Schnelle, kostenlose Open-Source-Dateiwiederherstellung für SSDs, HDDs, USB-Sticks, SD-Karten und Disk-Images (NTFS, exFAT, FAT32, ext4) – ohne Paywall und ohne Größenlimit.

**Beschreibung:**  
OpenRecover ist eine kostenlose, quelloffene und zu 100 % offline arbeitende Datenrettungs-Anwendung, komplett in Pure Rust entwickelt. Anders als Freemium-Tools, die bei 500 MB oder 4.000 Dateien Schluss machen, stellt OpenRecover Dateien mit vollständiger Ordnerstruktur und ohne jede Begrenzung wieder her.

Die wichtigsten Funktionen:
- NTFS, exFAT und FAT32: gelöschte Dateien mit Originalnamen, Ordnern und Datum
- Formatierte NTFS-, FAT32- und exFAT-Laufwerke: findet auf Wunsch Dateien von vor einer Schnellformatierung mit Namen und Ordnern
- Listet Namen und Löschzeiten gelöschter Dateien aus den NTFS-Änderungsjournalen auf
- Entsperrt BitLocker-Laufwerke und -Abbilder mit Kennwort oder 48-stelligem Wiederherstellungsschlüssel
- Mac-Laufwerke (HFS+ und APFS): findet gelöschte Dateien mit Namen und Ordnern
- ReFS (experimentell): findet gelöschte Dateien; nur mit von Windows 11 geschriebenen ReFS-3.14-Datenträgern getestet
- Liest RAID- und NAS-Datenträger (JBOD, RAID 0, 1, 5, Linux md) als ein Volume
- Nur lesender Datenträger-Betrachter, der jeden Sektor in Hex zeigt und seinen Inhalt benennt
- Der Tiefenscan findet auch Text- und Codedateien, Windows-Programme, ISO- und VHDX-Abbilder
- Öffnet neben Roh-Abbildern auch VHD-, VHDX- und E01-Abbilder
- ext2/3/4 (Linux-Laufwerke): findet gelöschte Dateien anhand von Resten in Verzeichnisblöcken und im Journal; nutzt Backup-Superblöcke, wenn der primäre beschädigt ist
- Tiefenscan für über 30 Dateitypen: Fotos (JPG, PNG, HEIC, Kamera-RAW), Videos (MP4, MOV, MKV), Audio (MP3, WAV), Dokumente (PDF, Word, Excel, PowerPoint), Archive (ZIP, RAR, 7z)
- Fügt in bis zu vier Teile zerlegte JPEG-Fotos und zweigeteilte PNG- und MP4/MOV-Dateien wieder zusammen
- Tiefenscan nur im freien Speicherplatz: schneller und ohne Kopien vorhandener Dateien in den Ergebnissen; ein unterbrochener Tiefenscan lässt sich fortsetzen
- Markiert Dateien, die nach dem Löschen überschrieben wurden – so sehen Sie, was wirklich noch zu retten ist
- Läuft über defekte Sektoren hinweg; erstellt von einem defekten Datenträger in mehreren Durchgängen sicher ein Image (im ddrescue-Stil, über eine Map-Datei fortsetzbar) und scannt die Kopie
- Findet verlorene Partitionen nach gelöschter oder beschädigter Partitionstabelle und sichert die Partitionstabelle (Bericht plus Rohkopie des ersten und letzten Megabytes des Datenträgers)
- Scannt BitLocker-Laufwerke über eine temporäre Schattenkopie (erfordert Administratorrechte)
- Scannt Windows-Schattenkopien (Vorherige Versionen): seit der Momentaufnahme gelöschte oder geänderte Dateien, sogar solche, die TRIM auf einer SSD gelöscht hat (erfordert Administratorrechte)
- Stellt die Originalnamen von Dateien aus einem geleerten Papierkorb wieder her
- Optionales „Prüfen“: Öffnet jede wiederhergestellte Datei zum Test und schreibt ihre SHA-256-Prüfsumme in den Bericht
- Live-Vorschau vor der Wiederherstellung, Vorschaubilder, Sortierung nach Datum/Größe/Name, Scans speichern und wieder öffnen
- CSV-Wiederherstellungsbericht; öffnet das gescannte Laufwerk nur lesend und speichert nicht darauf
- Kommandozeilenprogramm inklusive (`openrecover-cli.exe`)
- Oberfläche in 7 Sprachen: English, Türkçe, Deutsch, Español, Português (Brasil), Français, Русский

**Produktfunktionen:**
- Rettet gelöschte Dateien von NTFS, exFAT, FAT32, ReFS (experimentell), ext2/3/4, HFS+ und APFS mit Namen und Ordnern, bei NTFS, FAT32, exFAT auch von vor einer Formatierung
- Tiefenscan für über 40 Dateitypen: Fotos, Videos, Audio, Dokumente, Text, Programme, Archive; fügt geteilte JPEG-, PNG- und MP4-Dateien zusammen
- Markiert nach dem Löschen überschriebene Dateien – so sehen Sie, was wirklich noch zu retten ist
- Erstellt von defekten Datenträgern sicher ein Image (im ddrescue-Stil, fortsetzbar) und scannt die Kopie; läuft über defekte Sektoren hinweg
- Entsperrt BitLocker mit Kennwort oder Schlüssel, liest RAID- und NAS-Datenträger als ein Volume und scannt Windows-Schattenkopien (Vorherige Versionen)
- Prüft gerettete Dateien und schreibt SHA-256 in einen CSV-Bericht; öffnet das gescannte Laufwerk nur lesend und speichert nicht darauf
- Kostenlos, quelloffen, 100 % offline, ohne Größenlimit; Oberfläche in 7 Sprachen

**Neu in dieser Version:**
- Dateien, die auf exFAT-USB-Sticks und SD-Karten in mehreren Teilen liegen (oft große Videos), kommen jetzt vollständig und mit Namen zurück: gelöschte und solche von vor einer Schnellformatierung
- Dateien, deren Teile sich nicht sicher finden lassen, werden als möglicherweise beschädigt markiert
- Behoben: nach einer Formatierung fehlten einige Dateien aus großen Ordnern

**Suchbegriffe:**
- Datenrettung
- Dateien wiederherstellen
- gelöschte Dateien
- SD-Karte Wiederherstellung
- USB-Stick Datenrettung
- Partition wiederherstellen
- Festplatten-Image

#### Español (es-ES)
**Descripción breve:**  
Recuperación de archivos rápida, gratuita y de código abierto para SSD, HDD, unidades USB, tarjetas SD e imágenes de disco (NTFS, exFAT, FAT32, ext4), sin muros de pago ni límites de tamaño.

**Descripción:**  
OpenRecover es una aplicación de recuperación de datos gratuita, de código abierto y 100 % sin conexión, desarrollada íntegramente en Pure Rust. A diferencia de las herramientas «freemium» limitadas a 500 MB o 4000 archivos, OpenRecover recupera los archivos con toda su estructura de carpetas y sin ningún límite.

Características principales:
- NTFS, exFAT y FAT32: archivos eliminados con sus nombres originales, carpetas y fechas
- Unidades NTFS, FAT32 y exFAT formateadas: puede encontrar archivos anteriores a un formateo rápido, con sus nombres y carpetas
- Lista nombres y fechas de borrado de archivos eliminados desde los diarios de cambios de NTFS
- Desbloquea unidades e imágenes con BitLocker mediante su contraseña o clave de recuperación de 48 dígitos
- Unidades Mac (HFS+ y APFS): encuentra archivos eliminados con sus nombres y carpetas
- ReFS (experimental): encuentra archivos eliminados; solo probado en discos ReFS 3.14 escritos por Windows 11
- Lee discos RAID y NAS (JBOD, RAID 0, 1, 5, Linux md) como un solo volumen
- Visor de disco de solo lectura que muestra cualquier sector en hexadecimal y nombra lo que contiene
- El análisis profundo también encuentra archivos de texto y código, programas de Windows e imágenes ISO y VHDX
- Abre imágenes de disco VHD, VHDX y E01 además de las imágenes sin formato
- ext2/3/4 (unidades de Linux): encuentra archivos eliminados a partir de los restos que quedan en los bloques de directorio y en el diario; usa los superbloques de respaldo si el principal está dañado
- Análisis profundo de más de 30 tipos de archivo: fotos (JPG, PNG, HEIC, RAW de cámara), vídeos (MP4, MOV, MKV), audio (MP3, WAV), documentos (PDF, Word, Excel, PowerPoint), archivos comprimidos (ZIP, RAR, 7z)
- Reúne fotos JPEG divididas en hasta cuatro partes, y archivos PNG y MP4/MOV divididos en dos
- Análisis profundo solo del espacio libre: más rápido y sin copias de archivos existentes en los resultados; un análisis profundo interrumpido se puede reanudar
- Marca los archivos que se sobrescribieron tras eliminarlos, para que sepas qué se puede recuperar de verdad
- Sigue adelante aunque haya sectores defectuosos; crea con seguridad la imagen de un disco que falla en varias pasadas (al estilo ddrescue, reanudable gracias a un archivo de mapa) y analiza la copia
- Encuentra particiones perdidas tras borrarse o dañarse la tabla de particiones y guarda una copia de seguridad de la tabla (informe y copia sin procesar del primer y el último megabyte del disco)
- Analiza unidades con BitLocker mediante una instantánea temporal (requiere administrador)
- Analiza las instantáneas de Windows (Versiones anteriores): archivos eliminados o modificados desde la instantánea, incluso los que TRIM borró en un SSD (requiere administrador)
- Devuelve los nombres originales a los archivos de una Papelera de reciclaje vaciada
- «Verificar» opcional: abre cada archivo recuperado para comprobarlo y anota su SHA-256 en el informe
- Vista previa en directo antes de recuperar, vista de miniaturas, ordenación por fecha, tamaño o nombre, y análisis que se pueden guardar y volver a abrir
- Informe de recuperación en CSV; abre la unidad analizada en solo lectura y no guarda en ella
- Incluye una herramienta de línea de comandos (`openrecover-cli.exe`)
- Interfaz en 7 idiomas: English, Türkçe, Deutsch, Español, Português (Brasil), Français, Русский

**Características del producto:**
- Recupera archivos eliminados de NTFS, exFAT, FAT32, ReFS (experimental), ext2/3/4, HFS+ y APFS con nombres y carpetas; en NTFS, FAT32 y exFAT, también anteriores a un formateo
- Análisis profundo de más de 40 tipos: fotos, vídeo, audio, documentos, texto, programas y comprimidos; reúne JPEG, PNG y MP4 divididos
- Marca los archivos sobrescritos tras eliminarlos, para que sepas qué se puede recuperar de verdad
- Crea con seguridad la imagen de discos que fallan (estilo ddrescue, reanudable) y analiza la copia; sigue adelante con sectores defectuosos
- Desbloquea BitLocker con su contraseña o clave, lee discos RAID y NAS como un volumen y analiza las instantáneas de Windows (Versiones anteriores)
- Verifica los archivos y anota su SHA-256 en un informe CSV; abre la unidad analizada en solo lectura y no guarda en ella
- Gratuito, de código abierto, 100 % sin conexión y sin límite de tamaño; interfaz en 7 idiomas

**Novedades de esta versión:**
- Los archivos guardados en varios fragmentos en memorias USB y tarjetas SD exFAT (a menudo vídeos grandes) ahora se recuperan enteros y con su nombre: los eliminados y los anteriores a un formateo rápido
- Los archivos cuyos fragmentos no se pueden localizar con seguridad se marcan como posiblemente dañados
- Corregido: tras un formateo faltaban algunos archivos de carpetas grandes

**Palabras clave:**
- recuperar archivos
- recuperación de datos
- archivos eliminados
- recuperar tarjeta SD
- recuperar USB
- recuperar partición
- imagen de disco

#### Português (Brasil) (pt-BR)
**Descrição curta:**  
Recuperação de arquivos rápida, gratuita e de código aberto para SSDs, HDDs, unidades USB, cartões SD e imagens de disco (NTFS, exFAT, FAT32, ext4), sem paywall e sem limite de tamanho.

**Descrição:**  
O OpenRecover é um aplicativo de recuperação de dados gratuito, de código aberto e 100% offline, desenvolvido inteiramente em Pure Rust. Diferente das ferramentas "freemium" limitadas a 500 MB ou 4.000 arquivos, o OpenRecover recupera os arquivos com toda a estrutura de pastas e sem nenhum limite.

Principais recursos:
- NTFS, exFAT e FAT32: arquivos excluídos com nomes originais, pastas e datas
- Unidades NTFS, FAT32 e exFAT formatadas: pode achar arquivos de antes de uma formatação rápida, com nomes e pastas
- Lista nomes e horários de exclusão de arquivos apagados a partir dos journals de alterações do NTFS
- Desbloqueia unidades e imagens com BitLocker usando a senha ou a chave de recuperação de 48 dígitos
- Unidades Mac (HFS+ e APFS): encontra arquivos excluídos com nomes e pastas
- ReFS (experimental): encontra arquivos excluídos; testado só em discos ReFS 3.14 gravados pelo Windows 11
- Lê discos RAID e NAS (JBOD, RAID 0, 1, 5, Linux md) como um único volume
- Visualizador de disco somente leitura que mostra qualquer setor em hexadecimal e nomeia o que há nele
- A varredura profunda também acha arquivos de texto e código, programas do Windows e imagens ISO e VHDX
- Abre imagens de disco VHD, VHDX e E01, além das imagens brutas
- ext2/3/4 (unidades Linux): encontra arquivos excluídos a partir de vestígios nos blocos de diretório e no journal; usa superblocos de backup se o principal estiver danificado
- Varredura profunda para mais de 30 tipos de arquivo: fotos (JPG, PNG, HEIC, RAW de câmera), vídeos (MP4, MOV, MKV), áudio (MP3, WAV), documentos (PDF, Word, Excel, PowerPoint), arquivos compactados (ZIP, RAR, 7z)
- Junta fotos JPEG divididas em até quatro partes e arquivos PNG e MP4/MOV divididos em duas
- Varredura profunda só no espaço livre: mais rápida e sem cópias de arquivos existentes nos resultados; uma varredura profunda interrompida pode ser retomada
- Marca os arquivos que foram sobrescritos depois de excluídos, para você saber o que realmente dá para recuperar
- Continua mesmo com setores defeituosos; cria com segurança a imagem de um disco com falhas em várias passagens (no estilo ddrescue, retomável por meio de um arquivo de mapa) e verifica a cópia
- Encontra partições perdidas depois que a tabela de partições é apagada ou danificada e salva um backup da tabela de partições (relatório mais cópia bruta do primeiro e do último megabyte do disco)
- Verifica unidades com BitLocker por meio de uma cópia de sombra temporária (requer administrador)
- Verifica as cópias de sombra do Windows (Versões Anteriores): arquivos excluídos ou alterados desde o instantâneo, até os que o TRIM apagou em um SSD (requer administrador)
- Devolve os nomes originais dos arquivos de uma Lixeira esvaziada
- "Verificar" opcional: abre cada arquivo recuperado para testá-lo e grava o SHA-256 dele no relatório
- Pré-visualização ao vivo antes de recuperar, visualização em miniaturas, ordenação por data, tamanho ou nome, e varreduras que podem ser salvas e reabertas
- Relatório de recuperação em CSV; abre a unidade verificada somente para leitura e não salva nela
- Ferramenta de linha de comando incluída (`openrecover-cli.exe`)
- Interface em 7 idiomas: English, Türkçe, Deutsch, Español, Português (Brasil), Français, Русский

**Recursos do produto:**
- Recupera arquivos excluídos de NTFS, exFAT, FAT32, ReFS (experimental), ext2/3/4, HFS+ e APFS com nomes e pastas; em NTFS, FAT32 e exFAT, também de antes da formatação
- Varredura profunda para mais de 40 tipos: fotos, vídeo, áudio, documentos, texto, programas e compactados; junta JPEG, PNG e MP4 divididos
- Marca os arquivos sobrescritos depois de excluídos, para você saber o que realmente dá para recuperar
- Cria com segurança a imagem de discos com falhas (estilo ddrescue, retomável) e verifica a cópia; continua mesmo com setores defeituosos
- Desbloqueia BitLocker com senha ou chave, lê discos RAID e NAS como um volume e verifica as cópias de sombra do Windows (Versões Anteriores)
- Verifica os arquivos e grava o SHA-256 em um relatório CSV; abre a unidade verificada somente para leitura e não salva nela
- Gratuito, de código aberto, 100% offline e sem limite de tamanho; interface em 7 idiomas

**Novidades desta versão:**
- Arquivos guardados em vários pedaços em pen drives e cartões SD exFAT (geralmente vídeos grandes) agora voltam inteiros e com o nome: os excluídos e os de antes de uma formatação rápida
- Arquivos cujos pedaços não podem ser localizados com certeza são marcados como possivelmente danificados
- Corrigido: após uma formatação, faltavam alguns arquivos de pastas grandes

**Palavras-chave:**
- recuperar arquivos
- recuperação de dados
- arquivos excluídos
- recuperar cartão SD
- recuperar pendrive
- recuperar partição
- imagem de disco

#### Français (fr-FR)
**Description courte :**  
Récupération de fichiers rapide, gratuite et open source pour SSD, disques durs, clés USB, cartes SD et images disque (NTFS, exFAT, FAT32, ext4), sans abonnement ni limite de taille.

**Description :**  
OpenRecover est une application de récupération de données gratuite, open source et 100 % hors ligne, entièrement développée en Pure Rust. Contrairement aux outils « freemium » plafonnés à 500 Mo ou 4 000 fichiers, OpenRecover restaure les fichiers avec toute leur arborescence et sans aucune limite.

Fonctions principales :
- NTFS, exFAT et FAT32 : fichiers supprimés avec leurs noms d'origine, leurs dossiers et leurs dates
- Disques NTFS, FAT32 et exFAT formatés : peut retrouver les fichiers d’avant un formatage rapide, avec leurs noms et dossiers
- Liste les noms et dates de suppression des fichiers effacés d’après les journaux de modifications NTFS
- Déverrouille les lecteurs et images BitLocker avec leur mot de passe ou la clé de récupération à 48 chiffres
- Disques Mac (HFS+ et APFS) : retrouve les fichiers supprimés avec leurs noms et dossiers
- ReFS (expérimental) : retrouve les fichiers supprimés ; testé uniquement sur des disques ReFS 3.14 écrits par Windows 11
- Lit les disques RAID et NAS (JBOD, RAID 0, 1, 5, Linux md) comme un seul volume
- Visionneuse de disque en lecture seule : chaque secteur en hexadécimal, avec ce qu’il contient
- L’analyse approfondie trouve aussi les fichiers texte et code, les programmes Windows et les images ISO et VHDX
- Ouvre les images disque VHD, VHDX et E01 en plus des images brutes
- ext2/3/4 (disques Linux) : retrouve les fichiers supprimés grâce aux traces laissées dans les blocs de répertoire et dans le journal ; utilise les superblocs de secours si le principal est endommagé
- Analyse approfondie de plus de 30 types de fichiers : photos (JPG, PNG, HEIC, RAW d'appareil photo), vidéos (MP4, MOV, MKV), audio (MP3, WAV), documents (PDF, Word, Excel, PowerPoint), archives (ZIP, RAR, 7z)
- Réassemble les photos JPEG coupées en quatre morceaux au plus, et les fichiers PNG et MP4/MOV coupés en deux
- Analyse approfondie de l'espace libre uniquement : plus rapide, sans copies de fichiers existants dans les résultats ; une analyse approfondie interrompue peut être reprise
- Signale les fichiers écrasés après leur suppression, pour savoir ce qui est réellement récupérable
- Continue malgré les secteurs défectueux ; crée en toute sécurité l'image d'un disque défaillant en plusieurs passes (façon ddrescue, reprise possible grâce à un fichier de suivi) et analyse la copie
- Retrouve les partitions perdues après la suppression ou l'altération de la table de partitions, et sauvegarde cette table (rapport et copie brute du premier et du dernier mégaoctet du disque)
- Analyse les lecteurs BitLocker via un cliché instantané temporaire (droits administrateur requis)
- Analyse les clichés instantanés de Windows (Versions précédentes) : fichiers supprimés ou modifiés depuis le cliché, même ceux que TRIM a effacés sur un SSD (droits administrateur requis)
- Redonne leurs noms d'origine aux fichiers d'une Corbeille vidée
- Option « Vérifier » : ouvre chaque fichier récupéré pour le tester et inscrit son SHA-256 dans le rapport
- Aperçu en direct avant la récupération, affichage en miniatures, tri par date, taille ou nom, analyses enregistrables et réouvrables
- Rapport de récupération au format CSV ; ouvre le disque analysé en lecture seule et n’y enregistre rien
- Outil en ligne de commande inclus (`openrecover-cli.exe`)
- Interface en 7 langues : English, Türkçe, Deutsch, Español, Português (Brasil), Français, Русский

**Fonctionnalités du produit :**
- Récupère les fichiers supprimés de NTFS, exFAT, FAT32, ReFS (expérimental), ext2/3/4, HFS+ et APFS avec noms et dossiers ; aussi d’avant un formatage sur NTFS, FAT32, exFAT
- Analyse approfondie de plus de 40 types : photos, vidéo, audio, documents, texte, programmes, archives ; réassemble les JPEG, PNG et MP4 coupés
- Signale les fichiers écrasés après leur suppression, pour savoir ce qui est réellement récupérable
- Crée en toute sécurité l'image d'un disque défaillant (façon ddrescue, reprise possible) et analyse la copie ; continue malgré les secteurs défectueux
- Déverrouille BitLocker avec son mot de passe ou sa clé, lit les disques RAID et NAS comme un volume et analyse les clichés instantanés de Windows
- Vérifie les fichiers et inscrit leur SHA-256 dans un rapport CSV ; ouvre le disque analysé en lecture seule et n’y enregistre rien
- Gratuit, open source, 100 % hors ligne, sans limite de taille ; interface en 7 langues

**Nouveautés de cette version :**
- Les fichiers stockés en plusieurs morceaux sur des clés USB et cartes SD exFAT (souvent de grandes vidéos) reviennent maintenant entiers, avec leur nom : les fichiers supprimés et ceux d’avant un formatage rapide
- Les fichiers dont les morceaux ne peuvent pas être localisés avec certitude sont signalés comme peut-être endommagés
- Corrigé : après un formatage, certains fichiers de grands dossiers manquaient

**Mots-clés de recherche :**
- récupération de fichiers
- récupération de données
- fichiers supprimés
- récupérer carte SD
- récupérer clé USB
- récupérer partition
- image disque

#### Русский (ru-RU)
**Краткое описание:**  
Быстрое, бесплатное восстановление файлов с открытым исходным кодом для SSD, HDD, USB-накопителей, SD-карт и образов дисков (NTFS, exFAT, FAT32, ext4) — без платной подписки и ограничений на размер.

**Описание:**  
OpenRecover — бесплатная программа для восстановления данных с открытым исходным кодом, которая работает полностью офлайн и написана на чистом Rust. В отличие от условно-бесплатных утилит с лимитом 500 МБ или 4000 файлов, OpenRecover восстанавливает файлы вместе со всей структурой папок и без каких-либо ограничений.

Основные возможности:
- NTFS, exFAT и FAT32: удалённые файлы с исходными именами, папками и датами
- Отформатированные диски NTFS, FAT32 и exFAT: может найти файлы, бывшие до быстрого форматирования, с именами и папками
- Показывает имена и время удаления стёртых файлов по журналам изменений NTFS
- Открывает диски и образы с BitLocker по паролю или 48-значному ключу восстановления
- Диски Mac (HFS+ и APFS): находит удалённые файлы с именами и папками
- ReFS (экспериментально): находит удалённые файлы; проверено только на дисках ReFS 3.14, записанных Windows 11
- Читает диски RAID и NAS (JBOD, RAID 0, 1, 5, Linux md) как один том
- Просмотр диска только для чтения: любой сектор в hex с названием того, что в нём лежит
- Глубокое сканирование находит также текстовые файлы и код, программы Windows, образы ISO и VHDX
- Открывает образы дисков VHD, VHDX и E01, а не только «сырые»
- ext2/3/4 (диски Linux): находит удалённые файлы по остаткам в блоках каталогов и в журнале; если основной суперблок повреждён, использует резервные
- Глубокое сканирование более 30 типов файлов: фото (JPG, PNG, HEIC, RAW камер), видео (MP4, MOV, MKV), аудио (MP3, WAV), документы (PDF, Word, Excel, PowerPoint), архивы (ZIP, RAR, 7z)
- Склеивает фото JPEG, разбитые на части (до четырёх), и файлы PNG и MP4/MOV, разбитые на две
- Глубокое сканирование только свободного места: быстрее, и в результатах нет копий существующих файлов; прерванное глубокое сканирование можно продолжить
- Помечает файлы, перезаписанные после удаления, чтобы вы знали, что действительно можно вернуть
- Не останавливается на сбойных секторах; безопасно создаёт образ неисправного диска за несколько проходов (как ddrescue, с возобновлением через файл карты) и сканирует копию
- Находит потерянные разделы после удаления или повреждения таблицы разделов и сохраняет резервную копию таблицы разделов (отчёт и «сырая» копия первого и последнего мегабайта диска)
- Сканирует диски с BitLocker через временный снимок (требуются права администратора)
- Сканирует теневые копии Windows (Предыдущие версии): файлы, удалённые или изменённые после создания снимка, даже стёртые на SSD командой TRIM (требуются права администратора)
- Возвращает исходные имена файлам из очищенной Корзины
- Необязательная проверка («Проверять»): открывает каждый восстановленный файл для теста и записывает его SHA-256 в отчёт
- Предпросмотр перед восстановлением, режим миниатюр, сортировка по дате, размеру и имени, сохранение и повторное открытие результатов сканирования
- Отчёт о восстановлении в формате CSV; сканируемый диск открывается только для чтения, на него ничего не сохраняется
- В комплекте утилита командной строки (`openrecover-cli.exe`)
- Интерфейс на 7 языках: English, Türkçe, Deutsch, Español, Português (Brasil), Français, Русский

**Возможности продукта:**
- Восстанавливает удалённые файлы с NTFS, exFAT, FAT32, ReFS (экспериментально), ext2/3/4, HFS+ и APFS с именами и папками; на NTFS, FAT32, exFAT и до форматирования
- Глубокое сканирование 40+ типов: фото, видео, аудио, документы, текст, программы, архивы; склеивает разбитые JPEG, PNG и MP4
- Помечает перезаписанные после удаления файлы, чтобы вы знали, что действительно можно вернуть
- Безопасно создаёт образ неисправного диска (как ddrescue, с возобновлением) и сканирует копию; не останавливается на сбойных секторах
- Открывает BitLocker по паролю или ключу, читает диски RAID и NAS как один том и сканирует теневые копии Windows (Предыдущие версии)
- Проверяет файлы и пишет SHA-256 в CSV-отчёт; сканируемый диск открывается только для чтения, на него ничего не сохраняется
- Бесплатно, с открытым кодом, полностью офлайн, без ограничений на размер; интерфейс на 7 языках

**Что нового в этой версии:**
- Файлы, записанные на USB-накопителях и SD-картах exFAT по частям (часто это большие видео), теперь восстанавливаются целиком и с именами: удалённые и сохранившиеся до быстрого форматирования
- Файлы, части которых нельзя найти наверняка, помечаются как возможно повреждённые
- Исправлено: после форматирования терялись некоторые файлы из больших папок

**Ключевые слова:**
- восстановление файлов
- восстановление данных
- удалённые файлы
- восстановление SD-карты
- восстановление USB
- восстановление раздела
- образ диска

---

## 4. `runFullTrust` Justification & Notes for Certification

When Partner Center displays the **Restricted capability (`runFullTrust`)** prompt on **Submission options**, paste this explanation:

> OpenRecover is a classic Win32 desktop data recovery utility packaged via MSIX (`openrecover.exe`). It declares `runFullTrust` solely to perform local, read-only filesystem and disk-image recovery operations and save restored files to user-chosen destination folders outside the app container. The application launches as a standard user with zero network activity (`internetClient` is not declared) and collects no user data. Disk image files (`.img`, `.dd`, `.raw`, `.bin`) can be scanned immediately without elevation; only reading live system/USB block devices on Windows requires standard Windows Administrator privileges when initiated by the user.

### Notes for Certification (Testers)
> OpenRecover runs 100% offline with no sign-in required. To test immediately without Administrator privileges, click **"Open Image"** in the top bar (or **"+ Select Disk Image (.img / .vhdx / .e01)"** on the home screen) and select any `.img`, `.dd`, `.raw`, or `.bin` disk image file (or launch `openrecover.exe path\to\image.img --scan`). Live physical drive recovery requires Windows Administrator privileges for raw volume read access (`\\.\X:`), which users can run via **"Run as Admin"** or Start Menu → **Run as administrator**. The optional "Buy Me a Coffee" button only opens an external voluntary donation page in the default browser; donating unlocks no features, and all app functionality is free and identical with or without a donation.
