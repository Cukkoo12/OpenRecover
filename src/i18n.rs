use crate::core::imaging::ImageSummary;
use crate::core::types::format_bytes;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Tr,
    En,
}

impl Lang {
    pub fn is_tr(self) -> bool {
        matches!(self, Self::Tr)
    }

    pub fn title_admin_ok(self) -> &'static str {
        if self.is_tr() {
            "Yönetici"
        } else {
            "Admin"
        }
    }

    pub fn btn_elevate(self) -> &'static str {
        if self.is_tr() {
            "Yönetici Olarak Aç"
        } else {
            "Run as Admin"
        }
    }

    #[cfg(feature = "donate-link")]
    pub fn btn_support(self) -> &'static str {
        if self.is_tr() {
            "♥ Destek Ol"
        } else {
            "♥ Support"
        }
    }

    #[cfg(feature = "donate-link")]
    pub fn support_tooltip(self) -> &'static str {
        if self.is_tr() {
            "Buy Me a Coffee üzerinden OpenRecover'a destek olun (buymeacoffee.com/Cukkoo)"
        } else {
            "Support OpenRecover on Buy Me a Coffee (buymeacoffee.com/Cukkoo)"
        }
    }

    pub fn btn_refresh(self) -> &'static str {
        if self.is_tr() {
            "Yenile"
        } else {
            "Refresh"
        }
    }

    pub fn btn_open_img(self) -> &'static str {
        if self.is_tr() {
            "İmaj Aç (.img)"
        } else {
            "Open Image"
        }
    }

    pub fn open_img_card(self) -> &'static str {
        if self.is_tr() {
            "+ Disk İmajı Seç (.img / .dd / .raw)"
        } else {
            "+ Select Disk Image (.img / .dd / .raw)"
        }
    }

    pub fn home_title(self) -> &'static str {
        if self.is_tr() {
            "Hangi diskten veri kurtarmak istersiniz?"
        } else {
            "Choose a source to recover"
        }
    }

    pub fn home_subtitle(self) -> &'static str {
        if self.is_tr() {
            "SSD, HDD, USB bellek, SD kart ve disk imajlarında verilerin üzerine yazmadan güvenli tarama."
        } else {
            "Safe read-only recovery across SSDs, HDDs, USB drives, SD cards & disk images."
        }
    }

    pub fn sec_removable(self) -> &'static str {
        if self.is_tr() {
            "USB, SD Kart ve İmajlar"
        } else {
            "USB, SD Card & Images"
        }
    }

    pub fn sec_fixed(self) -> &'static str {
        if self.is_tr() {
            "Dahili Diskler"
        } else {
            "Internal Drives"
        }
    }

    pub fn sec_physical(self) -> &'static str {
        if self.is_tr() {
            "Ham fiziksel bölümleri de göster"
        } else {
            "Show raw physical partitions"
        }
    }

    pub fn sec_scan_mode(self) -> &'static str {
        if self.is_tr() {
            "Tarama Modu"
        } else {
            "Scan Method"
        }
    }

    pub fn mode_quick(self) -> &'static str {
        if self.is_tr() {
            "Hızlı Tarama"
        } else {
            "Quick Scan"
        }
    }

    pub fn mode_quick_hint(self) -> &'static str {
        if self.is_tr() {
            "Silinmiş dosya ve klasörleri dosya sisteminden (NTFS / exFAT / FAT32 / ext4) saniyeler içinde bulur."
        } else {
            "Finds deleted files & folder trees from NTFS, exFAT, FAT32 & ext4 metadata in seconds."
        }
    }

    pub fn mode_carve(self) -> &'static str {
        if self.is_tr() {
            "Derin Tarama"
        } else {
            "Deep Scan"
        }
    }

    pub fn mode_carve_hint(self) -> &'static str {
        if self.is_tr() {
            "Sektör sektör dosya imzalarını tarar; biçimlendirilmiş veya hasarlı disklerde önerilir."
        } else {
            "Sector-level signature scan; best for formatted or damaged volumes."
        }
    }

    pub fn mode_combined(self) -> &'static str {
        if self.is_tr() {
            "Hızlı + Derin"
        } else {
            "Quick + Deep"
        }
    }

    pub fn opt_include_existing(self) -> &'static str {
        if self.is_tr() {
            "Silinmemiş dosyaları da listele"
        } else {
            "Also list files that are not deleted"
        }
    }

    pub fn opt_include_existing_hint(self) -> &'static str {
        if self.is_tr() {
            "Kayıp, bozulmuş ya da RAW görünen bölümler için: dosyalar silinmemiş ama Windows bölümü açamıyor. Bulunan kayıp bölümlerde ve boot sektörü yedekten okunan birimlerde kendiliğinden açılır."
        } else {
            "For lost, damaged or RAW partitions: the files are not deleted, Windows just cannot open the partition. Turned on automatically for found lost partitions and for volumes read through a backup boot sector."
        }
    }

    pub fn sec_shadow_copies(self) -> &'static str {
        if self.is_tr() {
            "Gölge Kopyalar (Önceki Sürümler)"
        } else {
            "Shadow Copies (Previous Versions)"
        }
    }

    pub fn shadow_copies_hint(self) -> &'static str {
        if self.is_tr() {
            "Windows'un tarihli anlık görüntüleri. Taranınca o tarihten sonra silinen ya da değişen dosyalar listelenir; SSD'de TRIM ile silinmiş dosyalar bile burada sağlam olabilir."
        } else {
            "Dated snapshots Windows took of the drive. Scanning one lists the files deleted or changed since then; even files TRIM wiped on an SSD can be intact here."
        }
    }

    pub fn volume_blocked_title(self) -> &'static str {
        if self.is_tr() {
            "Sürücü doğrudan okunamıyor"
        } else {
            "This drive can't be read directly"
        }
    }

    pub fn volume_blocked_body(self, drive: &str) -> String {
        if self.is_tr() {
            format!(
                "Windows {} sürücüsünün ham okunmasına izin vermiyor. Bu, BitLocker ile şifrelenmiş sürücülerde olur.\n\nOpenRecover sürücünün geçici bir gölge kopyasını (anlık görüntüsünü) alıp onu tarayabilir. Silinmiş dosyalar dahil her şey onda bulunur. Birkaç saniyede oluşur, neredeyse yer kaplamaz ve program kapanınca silinir.",
                drive
            )
        } else {
            format!(
                "Windows won't let {} be read raw. This happens on drives encrypted with BitLocker.\n\nOpenRecover can take a temporary shadow copy (snapshot) of the drive and scan that instead. It has everything, deleted files included. It takes a few seconds, uses almost no space and is deleted when the program closes.",
                drive
            )
        }
    }

    pub fn volume_blocked_accept(self) -> &'static str {
        if self.is_tr() {
            "Geçici gölge kopya ile tara"
        } else {
            "Scan through a temporary snapshot"
        }
    }

    pub fn volume_blocked_cancel(self) -> &'static str {
        if self.is_tr() {
            "Vazgeç"
        } else {
            "Cancel"
        }
    }

    pub fn volume_blocked_working(self) -> &'static str {
        if self.is_tr() {
            "Geçici gölge kopya oluşturuluyor..."
        } else {
            "Taking a temporary snapshot..."
        }
    }

    pub fn volume_blocked_declined(self) -> &'static str {
        if self.is_tr() {
            "gölge kopya istenmedi"
        } else {
            "no snapshot was wanted"
        }
    }

    pub fn volume_blocked_failed(self, drive: &str, why: &str) -> String {
        if self.is_tr() {
            format!(
                "{} taranamadı: Windows bu sürücünün (büyük ihtimalle BitLocker ile şifreli) ham okunmasına izin vermiyor ve geçici gölge kopya kullanılamadı ({}). Bunun yerine var olan bir gölge kopyayı (Önceki Sürümler) tarayabilirsiniz.",
                drive, why
            )
        } else {
            format!(
                "{} couldn't be scanned: Windows won't read this drive raw (it is most likely encrypted with BitLocker) and a temporary snapshot couldn't be used ({}). You can scan an existing shadow copy (Previous Versions) instead.",
                drive, why
            )
        }
    }

    pub fn resume_title(self) -> &'static str {
        if self.is_tr() {
            "Yarım kalmış bir tarama var"
        } else {
            "Unfinished scan found"
        }
    }

    pub fn resume_body(self, name: &str, percent: u32, found: usize, saved: &str) -> String {
        if self.is_tr() {
            format!(
                "{} için yapılan bir tarama %{} noktasında yarım kalmış ({} dosya bulundu, kayıt: {}).\n\nKaldığı yerden devam edebilir ya da baştan başlayabilirsiniz.",
                name, percent, found, saved
            )
        } else {
            format!(
                "A scan of {} stopped at {}% ({} files found so far, saved {}).\n\nContinue where it left off, or start over?",
                name, percent, found, saved
            )
        }
    }

    pub fn resume_continue(self, percent: u32, found: usize) -> String {
        if self.is_tr() {
            format!("Önceki taramaya devam et (%{}, {} dosya)", percent, found)
        } else {
            format!(
                "Continue the previous scan ({}% done, {} files found)",
                percent, found
            )
        }
    }

    pub fn resume_start_over(self) -> &'static str {
        if self.is_tr() {
            "Baştan başla"
        } else {
            "Start over"
        }
    }

    pub fn resume_cancel(self) -> &'static str {
        if self.is_tr() {
            "Vazgeç"
        } else {
            "Cancel"
        }
    }

    pub fn resume_home_notice(self, name: &str, percent: u32) -> String {
        if self.is_tr() {
            format!(
                "Yarım kalmış bir tarama var: {} (%{}). Bu kaynağı seçip aynı ayarlarla taramayı başlatınca kaldığı yerden devam edebilirsiniz.",
                name, percent
            )
        } else {
            format!(
                "An unfinished scan of {} ({}% done) can be continued: select that source and start the scan again with the same settings.",
                name, percent
            )
        }
    }

    pub fn opt_index_names(self) -> &'static str {
        if self.is_tr() {
            "Yalnızca adı kalmış dosyaları da bul (NTFS, ext4)"
        } else {
            "Also find files only their name is left of (NTFS, ext4)"
        }
    }

    pub fn opt_index_names_hint(self) -> &'static str {
        if self.is_tr() {
            "Klasör indekslerinde kalan eski kayıtları okur. Bu dosyaların verisi başka dosyalara geçmiştir, kurtarılamazlar; ama adı, boyutu ve tarihi 'bu dosya buradaydı' diye listelenir. Taramayı uzatır."
        } else {
            "Reads leftovers in folder indexes. These files' data now belongs to other files, so they can't be recovered, but their name, size and date are listed to show the file was there. Makes the scan longer."
        }
    }

    pub fn opt_free_space_only(self) -> &'static str {
        if self.is_tr() {
            "Derin taramada yalnızca boş alanı tara"
        } else {
            "Deep scan only the free space"
        }
    }

    pub fn opt_free_space_only_hint(self) -> &'static str {
        if self.is_tr() {
            "Silinmemiş dosyaların kapladığı alanı atlar: tarama hızlanır, mevcut dosyaların kopyaları sonuçlara karışmaz. Dosya sistemi okunamazsa tüm disk taranır."
        } else {
            "Skips the space used by files that are not deleted: faster, and no copies of existing files in the results. If the file system can't be read, the whole disk is scanned."
        }
    }

    pub fn carve_types_label(self) -> &'static str {
        if self.is_tr() {
            "Derin taramada aranacak türler:"
        } else {
            "Deep scan looks for:"
        }
    }

    pub fn mode_combined_hint(self) -> &'static str {
        if self.is_tr() {
            "Önce klasör yapısını çıkarır, ardından derin sektör taramasıyla kalan dosyaları bulur."
        } else {
            "Runs fast folder-tree recovery followed by sector-level deep carving in one pass."
        }
    }

    pub fn btn_scan_folder(self) -> &'static str {
        if self.is_tr() {
            "Klasör Tara"
        } else {
            "Scan a Folder"
        }
    }

    pub fn scan_folder_hint(self) -> &'static str {
        if self.is_tr() {
            "Bir klasör seçin: klasörün bulunduğu sürücü hızlı taranır ve sonuçlar yalnızca o klasör ve alt klasörleriyle açılır. Silinen dosyalar sürücü genelindeki kayıtlarda tutulduğu için tarama sürücünün kayıtlarının tamamını okur."
        } else {
            "Pick a folder: its drive gets a quick scan and the results open filtered to that folder and its subfolders. Deleted files are recorded drive-wide, so the scan reads all of the drive's records."
        }
    }

    pub fn btn_find_partitions(self) -> &'static str {
        if self.is_tr() {
            "Kayıp Bölüm Ara"
        } else {
            "Find Lost Partitions"
        }
    }

    pub fn find_partitions_hint(self) -> &'static str {
        if self.is_tr() {
            "Bölüm tablosu silinmiş veya bozulmuş disklerde NTFS, FAT32 ve exFAT bölümlerini bulur. Fiziksel diski veya disk imajını seçin."
        } else {
            "Finds NTFS, FAT32 and exFAT partitions on disks whose partition table was deleted or damaged. Select the physical disk or a disk image."
        }
    }

    pub fn btn_save_partition_table(self) -> &'static str {
        if self.is_tr() {
            "Bölüm Tablosunu Kaydet"
        } else {
            "Save Partition Table"
        }
    }

    pub fn save_partition_table_hint(self) -> &'static str {
        if self.is_tr() {
            "Diskin bölüm düzenini (MBR / GPT ve mantıksal bölümler) bir dosyaya yedekler; diske hiçbir şey yazılmaz. Kayıp bölüm araması yaptıysanız bulunanlar da rapora eklenir. Tüm fiziksel diski seçin."
        } else {
            "Backs up the disk's partition layout (MBR / GPT and logical partitions) to a file; nothing is written to the disk. Partitions found by a lost-partition search are added to the report. Select the whole physical disk."
        }
    }

    pub fn btn_create_image(self) -> &'static str {
        if self.is_tr() {
            "Disk İmajı Al"
        } else {
            "Create Disk Image"
        }
    }

    pub fn create_image_hint(self) -> &'static str {
        if self.is_tr() {
            "Seçili diskin birebir kopyasını (.img) başka bir diske kaydeder. Arızalı disklerde önce imaj alıp imajı taramak en güvenlisidir: sağlam bölümler önce okunur, bozuk alanlar atlanıp sonraki turlarda yeniden denenir, okunamayanlar sıfırla doldurulur ve .map dosyasına yazılır. Yarım kalırsa aynı imajı seçerek devam edebilirsiniz."
        } else {
            "Saves an exact copy (.img) of the selected disk to another drive. On failing disks, image first and scan the image: healthy parts are read first, bad areas are skipped and retried in later passes, unreadable bytes are zero-filled and listed in a .map file. If it stops, pick the same image again to continue."
        }
    }

    pub fn img_pass_label(self, pass: u8, round: u32, rounds: u32) -> String {
        match (self.is_tr(), pass) {
            (true, 1) => "Tur 1/3: kopyalama".to_string(),
            (false, 1) => "Pass 1/3: copying".to_string(),
            (true, 2) => "Tur 2/3: atlanan alanlar".to_string(),
            (false, 2) => "Pass 2/3: skipped areas".to_string(),
            (true, _) => format!(
                "Tur 3/3: bozuk sektörleri yeniden dene ({}/{})",
                round, rounds
            ),
            (false, _) => format!("Pass 3/3: retrying bad sectors ({}/{})", round, rounds),
        }
    }

    /// Imaging progress line; the sizes are already formatted.
    pub fn img_detail(self, pass: &str, good: &str, left: &str, speed: &str) -> String {
        if self.is_tr() {
            format!("{} · {} okundu · {} kaldı · {}/sn", pass, good, left, speed)
        } else {
            format!("{} · {} read · {} left · {}/s", pass, good, left, speed)
        }
    }

    pub fn img_bad_pill(self, bad: &str) -> String {
        if self.is_tr() {
            format!("Okunamayan: {}", bad)
        } else {
            format!("Unreadable: {}", bad)
        }
    }

    pub fn img_resume_notice(self, good: &str) -> String {
        if self.is_tr() {
            format!("Önceki imaj alma sürüyor ({} zaten okunmuş).", good)
        } else {
            format!("Continuing an earlier imaging run ({} already read).", good)
        }
    }

    pub fn img_exists_no_map(self, path: &str) -> String {
        if self.is_tr() {
            format!(
                "{} zaten var ve yanında .map dosyası yok; üzerine yazılmaz. Başka bir ad seçin.",
                path
            )
        } else {
            format!(
                "{} already exists without a .map file and will not be overwritten. Pick another name.",
                path
            )
        }
    }

    /// Final notice after imaging; the sizes are already formatted.
    pub fn img_summary(self, s: &ImageSummary, out: &str) -> String {
        let tr = self.is_tr();
        let (read, total) = (format_bytes(s.good_bytes), format_bytes(s.total_bytes));
        let mut t = match (s.complete(), tr) {
            (true, true) => format!("İmaj hazır: {}. {} / {} okundu", out, read, total),
            (true, false) => format!("Image ready: {}. {} of {} read", out, read, total),
            (false, true) => format!(
                "İmaj alma durdu (eksik imaj): {}. {} / {} okundu",
                out, read, total
            ),
            (false, false) => format!(
                "Imaging stopped (partial image): {}. {} of {} read",
                out, read, total
            ),
        };
        let bad = format_bytes(s.bad_bytes);
        t.push_str(&if tr {
            format!(", {} okunamadı (imajda sıfır)", bad)
        } else {
            format!(", {} unreadable (zeros in the image)", bad)
        });
        if !s.complete() {
            let left = format_bytes(s.remaining_bytes);
            t.push_str(&if tr {
                format!(
                    ", {} henüz okunmadı; devam etmek için aynı imajı seçin",
                    left
                )
            } else {
                format!(", {} not read yet; pick the same image to continue", left)
            });
        }
        if s.slow_events > 0 {
            t.push_str(&if tr {
                format!(", {} yavaş okuma", s.slow_events)
            } else {
                format!(", {} slow reads", s.slow_events)
            });
        }
        let map = s.map_path.display();
        t.push_str(&if tr {
            format!(". Harita: {}.", map)
        } else {
            format!(". Map: {}.", map)
        });
        if s.complete() {
            t.push_str(if tr {
                " Kaynak listesine eklendi ve seçildi; şimdi taratabilirsiniz."
            } else {
                " It was added to the sources and selected; scan it now."
            });
        }
        t
    }

    pub fn btn_start_scan(self) -> &'static str {
        if self.is_tr() {
            "Taramayı Başlat  →"
        } else {
            "Start Scan  →"
        }
    }

    pub fn btn_stop_scan(self) -> &'static str {
        if self.is_tr() {
            "Durdur"
        } else {
            "Stop"
        }
    }

    pub fn btn_back_sources(self) -> &'static str {
        if self.is_tr() {
            "← Sürücüler"
        } else {
            "← Sources"
        }
    }

    pub fn btn_back_results(self) -> &'static str {
        if self.is_tr() {
            "Sonuçlara Dön →"
        } else {
            "Back to Results →"
        }
    }

    pub fn btn_thumbnails(self) -> &'static str {
        if self.is_tr() {
            "Küçük Resimler"
        } else {
            "Thumbnails"
        }
    }

    pub fn btn_folders(self) -> &'static str {
        if self.is_tr() {
            "Klasörler"
        } else {
            "Folders"
        }
    }

    pub fn root_folder_name(self) -> &'static str {
        if self.is_tr() {
            "Tüm Klasörler"
        } else {
            "All Folders"
        }
    }

    pub fn search_hint(self) -> &'static str {
        if self.is_tr() {
            "Dosya veya klasör ara..."
        } else {
            "Search files or paths..."
        }
    }

    pub fn hide_trimmed(self) -> &'static str {
        // Hides TRIM-zeroed and overwritten files: neither has usable content.
        if self.is_tr() {
            "Bozukları Gizle"
        } else {
            "Hide Unusable"
        }
    }

    pub fn btn_select_visible(self) -> &'static str {
        if self.is_tr() {
            "Görünenleri Seç"
        } else {
            "Select Shown"
        }
    }

    pub fn btn_clear_sel(self) -> &'static str {
        if self.is_tr() {
            "Temizle"
        } else {
            "Clear"
        }
    }

    pub fn folders_title(self) -> &'static str {
        if self.is_tr() {
            "Klasör Ağacı"
        } else {
            "Folders"
        }
    }

    pub fn col_name(self) -> &'static str {
        if self.is_tr() {
            "Dosya Adı"
        } else {
            "Name"
        }
    }

    pub fn col_size(self) -> &'static str {
        if self.is_tr() {
            "Boyut"
        } else {
            "Size"
        }
    }

    pub fn col_health(self) -> &'static str {
        if self.is_tr() {
            "Durum"
        } else {
            "Health"
        }
    }

    pub fn col_source(self) -> &'static str {
        if self.is_tr() {
            "Kaynak"
        } else {
            "Source"
        }
    }

    pub fn col_path(self) -> &'static str {
        if self.is_tr() {
            "Klasör Yolu"
        } else {
            "Path"
        }
    }

    pub fn preview_title(self) -> &'static str {
        if self.is_tr() {
            "Önizleme"
        } else {
            "Preview"
        }
    }

    pub fn dest_label(self) -> &'static str {
        if self.is_tr() {
            "Hedef:"
        } else {
            "Save to:"
        }
    }

    pub fn btn_browse(self) -> &'static str {
        if self.is_tr() {
            "Klasör Seç"
        } else {
            "Browse..."
        }
    }

    pub fn separate_trim_opt(self) -> &'static str {
        if self.is_tr() {
            "Boş (TRIM) dosyaları ayır"
        } else {
            "Separate TRIM"
        }
    }

    pub fn verify_opt(self) -> &'static str {
        if self.is_tr() {
            "Doğrula"
        } else {
            "Verify"
        }
    }

    pub fn verify_opt_hint(self) -> &'static str {
        if self.is_tr() {
            "Kurtarılan her dosyayı açıp dener: fotoğraf çözülüyor mu, ZIP/Office içindeki CRC'ler tutuyor mu, PDF ve MP4 yapısı tam mı. Sonuç ve her dosyanın SHA-256 özeti rapora yazılır."
        } else {
            "Opens every recovered file to test it: does the photo decode, do the ZIP/Office CRCs match, is the PDF / MP4 structure whole. The result and each file's SHA-256 go into the report."
        }
    }

    pub fn btn_recover(self) -> &'static str {
        if self.is_tr() {
            "Kurtar"
        } else {
            "Recover"
        }
    }

    pub fn same_drive_warning(self) -> &'static str {
        if self.is_tr() {
            "Uyarı: Hedef klasör taranan sürücü ile aynı diskte olamaz!"
        } else {
            "Warning: Destination cannot be on the scanned source drive!"
        }
    }

    pub fn admin_hint(self) -> &'static str {
        if self.is_tr() {
            "Canlı C:/D:/USB/SD taraması için Yönetici yetkisi gerekir; .img dosyaları doğrudan açılır."
        } else {
            "Live C:/D:/USB/SD volumes require Admin privileges; disk images (.img) open without Admin."
        }
    }

    pub fn admin_elevate_hint(self) -> &'static str {
        if self.is_tr() {
            "Yönetici yükseltmesi başlatılamadı. Başlat menüsünden OpenRecover'a sağ tıklayıp 'Yönetici olarak çalıştır' seçin veya Yönetici terminalinden 'openrecover' yazın."
        } else {
            "Direct elevation could not start. Right-click OpenRecover in Start Menu -> Run as administrator, or launch 'openrecover' from an Admin terminal."
        }
    }

    pub fn btn_open_dest(self) -> &'static str {
        if self.is_tr() {
            "Klasörü Aç"
        } else {
            "Open Folder"
        }
    }

    pub fn empty_title(self) -> &'static str {
        if self.is_tr() {
            "Silinmiş dosya bulunamadı"
        } else {
            "No deleted files found"
        }
    }

    pub fn empty_shadow_title(self) -> &'static str {
        if self.is_tr() {
            "Bu anlık görüntüden sonra değişen dosya yok"
        } else {
            "Nothing changed since this snapshot"
        }
    }

    pub fn empty_shadow_hint(self) -> &'static str {
        if self.is_tr() {
            "Anlık görüntüdeki dosyalar bugün de aynı. Aradığınız dosya bu tarihten önce silindiyse daha eski bir gölge kopyayı ya da sürücünün kendisini tarayın."
        } else {
            "Its files are the same on the drive today. If the file you need was deleted before this date, scan an older shadow copy or the drive itself."
        }
    }

    pub fn empty_hint(self) -> &'static str {
        if self.is_tr() {
            "Dosya sistemi kaydı silinmişse 'Derin Tarama' modunu deneyebilir veya başka bir kaynak seçebilirsiniz."
        } else {
            "Try 'Deep Scan' if filesystem records were overwritten, or pick another source drive."
        }
    }

    pub fn starting_stage(self) -> &'static str {
        if self.is_tr() {
            "Tarama başlatılıyor..."
        } else {
            "Starting scan..."
        }
    }

    pub fn err_open_reader(self) -> &'static str {
        if self.is_tr() {
            "Kaynak disk okuyucusu açılamadı"
        } else {
            "Cannot open source device reader"
        }
    }

    pub fn err_no_reader(self) -> &'static str {
        if self.is_tr() {
            "Aktif disk okuyucu bulunamadı"
        } else {
            "No active device reader"
        }
    }

    pub fn localize_stage(self, stage: &str) -> String {
        if !self.is_tr() {
            return match stage {
                "MFT" => "Reading $MFT".to_string(),
                "NTFS Tree" => "Building NTFS Tree".to_string(),
                "Deep Carving" => "Deep Scan".to_string(),
                "exFAT" => "Scanning exFAT".to_string(),
                "FAT32" => "Scanning FAT32".to_string(),
                "Lost Partition Search" => "Searching for Lost Partitions".to_string(),
                "Imaging" => "Creating Disk Image".to_string(),
                "Comparing" => "Comparing with the drive today".to_string(),
                "NTFS Index" => "Reading Folder Indexes".to_string(),
                "ext4" => "Scanning ext4 Folders".to_string(),
                "ext4 Journal" => "Reading ext4 Journal".to_string(),
                "ext4 Inodes" => "Scanning ext4 Inode Tables".to_string(),
                _ => stage.to_string(),
            };
        }
        match stage {
            "MFT" => "$MFT Kayıtları Okunuyor".to_string(),
            "NTFS Tree" => "NTFS Klasör Ağacı Kuruluyor".to_string(),
            "Deep Carving" => "Derin Tarama Yapılıyor".to_string(),
            "exFAT" => "exFAT Dizinleri Taranıyor".to_string(),
            "FAT32" => "FAT32 Dizinleri Taranıyor".to_string(),
            "Lost Partition Search" => "Kayıp Bölümler Aranıyor".to_string(),
            "Imaging" => "Disk İmajı Alınıyor".to_string(),
            "Comparing" => "Sürücünün Bugünkü Haliyle Karşılaştırılıyor".to_string(),
            "NTFS Index" => "Klasör İndeksleri Okunuyor".to_string(),
            "ext4" => "ext4 Klasörleri Taranıyor".to_string(),
            "ext4 Journal" => "ext4 Günlüğü Okunuyor".to_string(),
            "ext4 Inodes" => "ext4 İnode Tabloları Taranıyor".to_string(),
            _ => stage.to_string(),
        }
    }

    pub fn localize_detail(self, detail: &str) -> String {
        if !self.is_tr() {
            return detail.to_string();
        }
        if let Some(num) = detail.strip_suffix(" dirs") {
            return format!("{} klasör", num);
        }
        detail.to_string()
    }

    pub fn localize_warning(self, warning: &str) -> String {
        if !self.is_tr() {
            return warning.to_string();
        }
        match warning {
            "No deleted $MFT records with intact data streams were found." => {
                "Sağlam veri akışına sahip silinmiş $MFT kaydı bulunamadı.".to_string()
            }
            "No deleted exFAT directory entries found; try Deep Carving." => {
                "Silinmiş exFAT dizin kaydı bulunamadı; Derin Tarama modunu deneyebilirsiniz.".to_string()
            }
            "No deleted FAT32 directory entries found; try Deep Carving." => {
                "Silinmiş FAT32 dizin kaydı bulunamadı; Derin Tarama modunu deneyebilirsiniz.".to_string()
            }
            "No deleted ext2/3/4 entries found; try Deep Carving." => {
                "Silinmiş ext2/3/4 dizin kaydı bulunamadı; Derin Tarama modunu deneyebilirsiniz.".to_string()
            }
            "Unknown/RAW filesystem: run Deep Carving to recover by file signatures." => {
                "Bilinmeyen / RAW dosya sistemi: dosya imzalarıyla kurtarmak için Derin Tarama çalıştırın.".to_string()
            }
            _ => {
                if let Some(rest) = warning.strip_prefix("NTFS scan note: ") {
                    format!("NTFS tarama notu: {}", rest)
                } else if let Some(group) =
                    warning.strip_prefix("Primary superblock damaged; using backup from group ")
                {
                    format!(
                        "Birincil süper blok hasarlı; {} numaralı gruptaki yedek kullanıldı",
                        group
                    )
                } else if let Some(group) = warning
                    .strip_prefix("Primary group descriptors damaged; using backup from group ")
                {
                    format!(
                        "Birincil grup tanımlayıcıları hasarlı; {} numaralı gruptaki yedek süper blok ve tanımlayıcılar kullanıldı",
                        group
                    )
                } else if let Some(rest) = warning.strip_prefix("ext2/3/4 scan note: ") {
                    format!("ext2/3/4 tarama notu: {}", rest)
                } else if let Some(rest) = warning.strip_prefix("exFAT scan note: ") {
                    format!("exFAT tarama notu: {}", rest)
                } else if let Some(rest) = warning.strip_prefix("FAT32 scan note: ") {
                    format!("FAT32 tarama notu: {}", rest)
                } else if let Some(rest) = warning.strip_prefix("Carving note: ") {
                    format!("Derin tarama notu: {}", rest)
                } else if let Some(rest) = warning.strip_prefix("Carved duplicates hidden: ") {
                    let count = rest.split(' ').next().unwrap_or(rest);
                    format!("Adıyla zaten bulunan {} dosyanın derin tarama kopyası gizlendi", count)
                } else if let Some(rest) = warning.strip_prefix("Shadow copy: ") {
                    let count = rest.split(' ').next().unwrap_or(rest);
                    format!(
                        "Gölge kopya: {} dosya gizlendi (bugün de aynı olanlar, anlık görüntüden önce zaten silinmiş olanlar, Windows/program dosyaları, önbellek ve log dosyaları). Hepsini görmek için \"Silinmemiş dosyaları da listele\" seçeneğini işaretleyin.",
                        count
                    )
                } else if let Some(rest) =
                    warning.strip_prefix("Name-only entries from folder indexes: ")
                {
                    let count = rest.split(' ').next().unwrap_or(rest);
                    // "N shown, M hidden (system/cache files) (...)"; older notes had only N.
                    match rest
                        .split_once(" shown, ")
                        .and_then(|(_, r)| r.split(' ').next())
                        .filter(|h| h.chars().all(|c| c.is_ascii_digit()))
                    {
                        Some(hidden) => format!(
                            "Klasör indekslerinden yalnızca adı kalmış {} dosya bulundu (verileri gitmiş); {} sistem/önbellek dosyası gizlendi",
                            count, hidden
                        ),
                        None => format!(
                            "Klasör indekslerinden yalnızca adı kalmış {} dosya bulundu (verileri gitmiş)",
                            count
                        ),
                    }
                } else if let Some(rest) =
                    warning.strip_prefix("Name-only entries from ext4 directories: ")
                {
                    // "N shown, M hidden (system/cache files) (...)"
                    let count = rest.split(' ').next().unwrap_or(rest);
                    let hidden = rest
                        .split_once(" shown, ")
                        .and_then(|(_, r)| r.split(' ').next())
                        .unwrap_or("0");
                    format!(
                        "ext4 klasörlerinden yalnızca adı kalmış {} dosya bulundu (verileri gitmiş); {} sistem/önbellek dosyası gizlendi",
                        count, hidden
                    )
                } else if let Some(rest) = warning.strip_prefix("ext4 journal: ") {
                    let count = rest.split(' ').next().unwrap_or(rest);
                    if rest.ends_with("older copies of their inodes") {
                        format!(
                            "ext4 günlüğü: {} dosya, inode'larının günlükte kalan eski kopyalarından kurtarıldı",
                            count
                        )
                    } else if rest.starts_with("only the first") {
                        format!(
                            "ext4 günlüğü: günlüğün yalnızca ilk {} MiB'ı okundu",
                            rest.split(' ').nth(3).unwrap_or("?")
                        )
                    } else if rest.starts_with("lookup limit") {
                        "ext4 günlüğü: arama sınırına ulaşıldı; bazı eski kopyalar denetlenmedi".to_string()
                    } else {
                        "ext4 günlüğü: harici günlük desteklenmiyor; silinmiş dosyaların eski kopyaları aranmadı".to_string()
                    }
                } else if let Some(rest) = warning.strip_prefix("ext4: ") {
                    let count = rest.split(' ').next().unwrap_or(rest);
                    if rest.ends_with("encrypted files or folders were skipped") {
                        format!("ext4: {} şifreli dosya veya klasör atlandı", count)
                    } else if rest.starts_with("the device is smaller") {
                        "ext4: aygıt dosya sisteminden küçük; eksik kısım taranmadı".to_string()
                    } else if rest.starts_with("the file system was not cleanly") {
                        "ext4: dosya sistemi düzgün kapatılmamış (günlüğü yeniden oynatılmamış); sonuçlar eski olabilir".to_string()
                    } else if rest.starts_with("the root directory") {
                        "ext4: kök dizin okunamadı; yalnızca inode tablosundan bulunanlar listelendi".to_string()
                    } else {
                        warning.to_string()
                    }
                } else if warning.starts_with("Deep scan stopped early") {
                    "Derin tarama erken durdu (ilerleme kaydedildi): aynı kaynağı aynı ayarlarla yeniden taradığınızda kaldığı yerden devam edebilirsiniz.".to_string()
                } else if warning.starts_with("Free space map unavailable") {
                    "Boş alan haritası okunamadı (bilinmeyen ya da bozuk dosya sistemi); diskin tamamı tarandı.".to_string()
                } else if let Some(rest) = warning.strip_prefix("Unreadable sectors skipped: ") {
                    let count = rest.split(' ').next().unwrap_or(rest);
                    format!("Okunamayan {} sektör atlandı (sıfır olarak okundu)", count)
                } else {
                    warning.to_string()
                }
            }
        }
    }

    pub fn localize_source_desc(self, src: &str) -> String {
        if !self.is_tr() {
            return src.to_string();
        }
        if let Some(rest) = src.strip_prefix("Carved @ ") {
            format!("İmza @ {}", rest)
        } else if let Some(rest) = src.strip_prefix("exFAT clus #") {
            format!("exFAT küme #{}", rest)
        } else if let Some(rest) = src.strip_prefix("FAT32 clus #") {
            format!("FAT32 küme #{}", rest)
        } else if let Some(rest) = src.strip_prefix("ext4 journal inode #") {
            format!("ext4 günlük inode #{}", rest)
        } else if src == "ext4 dir entry" {
            "ext4 dizin kaydı".to_string()
        } else if src == "Index" {
            "Klasör indeksi".to_string()
        } else if let Some(rest) = src.strip_prefix("Index -> MFT #") {
            format!("İndeks -> MFT #{}", rest)
        } else {
            src.to_string()
        }
    }
}
