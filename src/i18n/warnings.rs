//! Translations of what the scan core reports in English: stage names,
//! progress details, warnings and where an entry was found. A text the core
//! adds later and that is not listed here is shown in English.

use super::{t, tf, Lang, Noun};

/// A warning of the scan core, taken apart so each language only has to
/// word it once. Borrowed fields are the numbers or notes inside the text.
enum Warning<'a> {
    NoMftRecords,
    /// No deleted entries for this file system; try the deep scan.
    NoDeletedEntries(&'static str),
    UnknownFileSystem,
    /// A note from a file system scan: (file system, note).
    ScanNote(&'static str, &'a str),
    CarveNote(&'a str),
    SuperblockBackup(&'a str),
    GroupDescriptorBackup(&'a str),
    CarvedDuplicates(&'a str),
    /// Files listed from records of before a format.
    OldRecords(&'a str),
    /// (files that start as their type should, files checked).
    OldRecordsUnsure(&'a str, &'a str),
    ShadowCopy(&'a str),
    /// Names left in folder indexes: (ext4 directories, shown, hidden).
    NameOnly(bool, &'a str, Option<&'a str>),
    JournalRecovered(&'a str),
    JournalPartlyRead(&'a str),
    JournalLookupLimit,
    JournalExternal,
    EncryptedSkipped(&'a str),
    DeviceSmaller,
    NotCleanlyUnmounted,
    RootUnreadable,
    DeepScanStopped,
    FreeSpaceMapUnavailable,
    UnreadableSectors(&'a str),
    /// The quick scan of ReFS searched its metadata areas only.
    RefsMetadataOnly,
    RefsUnreadFolders(&'a str),
}

/// The number in front of the first space of `rest`.
fn first_word(rest: &str) -> &str {
    rest.split(' ').next().unwrap_or(rest)
}

/// `hidden` of "N shown, M hidden (...)".
fn hidden_count(rest: &str) -> Option<&str> {
    rest.split_once(" shown, ")
        .and_then(|(_, r)| r.split(' ').next())
}

fn parse_warning(warning: &str) -> Option<Warning<'_>> {
    use Warning::*;
    match warning {
        "No deleted $MFT records with intact data streams were found." => {
            return Some(NoMftRecords)
        }
        "No deleted exFAT directory entries found; try Deep Carving." => {
            return Some(NoDeletedEntries("exFAT"))
        }
        "No deleted FAT32 directory entries found; try Deep Carving." => {
            return Some(NoDeletedEntries("FAT32"))
        }
        "No deleted ext2/3/4 entries found; try Deep Carving." => {
            return Some(NoDeletedEntries("ext2/3/4"))
        }
        "Unknown/RAW filesystem: try Find Lost Partitions, or Deep Carving to recover by file signatures." => {
            return Some(UnknownFileSystem)
        }
        _ => {}
    }
    if warning.starts_with("ReFS: deleted files were searched for in the drive's metadata") {
        return Some(RefsMetadataOnly);
    }
    if let Some(rest) = warning.strip_prefix("ReFS: ") {
        if rest.ends_with(" folders could not be read completely") {
            return Some(RefsUnreadFolders(first_word(rest)));
        }
    }
    if let Some(rest) = warning.strip_prefix("Old file records: only ") {
        let mut words = rest.split(' ');
        let agreed = words.next().unwrap_or("?");
        return Some(OldRecordsUnsure(agreed, words.nth(1).unwrap_or("?")));
    }
    if let Some(rest) = warning.strip_prefix("Old file records: ") {
        return Some(OldRecords(first_word(rest)));
    }
    for fs in [
        "NTFS",
        "ext2/3/4",
        "exFAT",
        "FAT32",
        "ReFS",
        "Old file records",
    ] {
        if let Some(rest) = warning
            .strip_prefix(fs)
            .and_then(|r| r.strip_prefix(" scan note: "))
        {
            return Some(ScanNote(fs, rest));
        }
    }
    if let Some(group) =
        warning.strip_prefix("Primary superblock damaged; using backup from group ")
    {
        Some(SuperblockBackup(group))
    } else if let Some(group) =
        warning.strip_prefix("Primary group descriptors damaged; using backup from group ")
    {
        Some(GroupDescriptorBackup(group))
    } else if let Some(rest) = warning.strip_prefix("Carving note: ") {
        Some(CarveNote(rest))
    } else if let Some(rest) = warning.strip_prefix("Carved duplicates hidden: ") {
        Some(CarvedDuplicates(first_word(rest)))
    } else if let Some(rest) = warning.strip_prefix("Shadow copy: ") {
        Some(ShadowCopy(first_word(rest)))
    } else if let Some(rest) = warning.strip_prefix("Name-only entries from folder indexes: ") {
        // "N shown, M hidden (system/cache files) (...)"; older notes had only N.
        let hidden = hidden_count(rest).filter(|h| h.chars().all(|c| c.is_ascii_digit()));
        Some(NameOnly(false, first_word(rest), hidden))
    } else if let Some(rest) = warning.strip_prefix("Name-only entries from ext4 directories: ") {
        Some(NameOnly(
            true,
            first_word(rest),
            Some(hidden_count(rest).unwrap_or("0")),
        ))
    } else if let Some(rest) = warning.strip_prefix("ext4 journal: ") {
        Some(if rest.ends_with("older copies of their inodes") {
            JournalRecovered(first_word(rest))
        } else if rest.starts_with("only the first") {
            JournalPartlyRead(rest.split(' ').nth(3).unwrap_or("?"))
        } else if rest.starts_with("lookup limit") {
            JournalLookupLimit
        } else {
            JournalExternal
        })
    } else if let Some(rest) = warning.strip_prefix("ext4: ") {
        if rest.ends_with("encrypted files or folders were skipped") {
            Some(EncryptedSkipped(first_word(rest)))
        } else if rest.starts_with("the device is smaller") {
            Some(DeviceSmaller)
        } else if rest.starts_with("the file system was not cleanly") {
            Some(NotCleanlyUnmounted)
        } else if rest.starts_with("the root directory") {
            Some(RootUnreadable)
        } else {
            None
        }
    } else if warning.starts_with("Deep scan stopped early") {
        Some(DeepScanStopped)
    } else if warning.starts_with("Free space map unavailable") {
        Some(FreeSpaceMapUnavailable)
    } else {
        warning
            .strip_prefix("Unreadable sectors skipped: ")
            .map(|rest| UnreadableSectors(first_word(rest)))
    }
}

impl Lang {
    pub fn localize_stage(self, stage: &str) -> String {
        let text: &str = match stage {
            "MFT" => t!(self;
                en: "Reading $MFT",
                tr: "$MFT Kayıtları Okunuyor",
                de: "$MFT wird gelesen",
                es: "Leyendo $MFT",
                pt: "Lendo $MFT",
                fr: "Lecture de $MFT",
                ru: "Чтение $MFT",
            ),
            "NTFS Tree" => t!(self;
                en: "Building NTFS Tree",
                tr: "NTFS Klasör Ağacı Kuruluyor",
                de: "NTFS-Ordnerbaum wird aufgebaut",
                es: "Construyendo el árbol de carpetas NTFS",
                pt: "Montando a árvore de pastas NTFS",
                fr: "Construction de l'arborescence NTFS",
                ru: "Построение дерева папок NTFS",
            ),
            "Deep Carving" => self.mode_carve(),
            "exFAT" => t!(self;
                en: "Scanning exFAT",
                tr: "exFAT Dizinleri Taranıyor",
                de: "exFAT wird gescannt",
                es: "Analizando exFAT",
                pt: "Verificando exFAT",
                fr: "Analyse d'exFAT",
                ru: "Сканирование exFAT",
            ),
            "FAT32" => t!(self;
                en: "Scanning FAT32",
                tr: "FAT32 Dizinleri Taranıyor",
                de: "FAT32 wird gescannt",
                es: "Analizando FAT32",
                pt: "Verificando FAT32",
                fr: "Analyse de FAT32",
                ru: "Сканирование FAT32",
            ),
            "Lost Partition Search" => t!(self;
                en: "Searching for Lost Partitions",
                tr: "Kayıp Bölümler Aranıyor",
                de: "Suche nach verlorenen Partitionen",
                es: "Buscando particiones perdidas",
                pt: "Procurando partições perdidas",
                fr: "Recherche de partitions perdues",
                ru: "Поиск потерянных разделов",
            ),
            "Imaging" => t!(self;
                en: "Creating Disk Image",
                tr: "Disk İmajı Alınıyor",
                de: "Disk-Image wird erstellt",
                es: "Creando imagen de disco",
                pt: "Criando imagem de disco",
                fr: "Création de l'image disque",
                ru: "Создание образа диска",
            ),
            "Comparing" => t!(self;
                en: "Comparing with the drive today",
                tr: "Sürücünün Bugünkü Haliyle Karşılaştırılıyor",
                de: "Vergleich mit dem heutigen Stand des Laufwerks",
                es: "Comparando con el estado actual de la unidad",
                pt: "Comparando com o estado atual da unidade",
                fr: "Comparaison avec l'état actuel du lecteur",
                ru: "Сравнение с текущим состоянием диска",
            ),
            "Old Records" => t!(self;
                en: "Searching Old File Records",
                tr: "Eski Dosya Kayıtları Aranıyor",
                de: "Alte Dateieinträge werden gesucht",
                es: "Buscando registros antiguos",
                pt: "Procurando registros antigos",
                fr: "Recherche d’anciens enregistrements",
                ru: "Поиск старых записей о файлах",
            ),
            "Video Pieces" => t!(self;
                en: "Looking for Pieces of Videos",
                tr: "Videoların Parçaları Aranıyor",
                de: "Videoteile werden gesucht",
                es: "Buscando partes de los vídeos",
                pt: "Procurando partes dos vídeos",
                fr: "Recherche des morceaux de vidéos",
                ru: "Поиск частей видео",
            ),
            "NTFS Journal" => t!(self;
                en: "Reading NTFS Journals",
                tr: "NTFS Günlükleri Okunuyor",
                de: "NTFS-Journale werden gelesen",
                es: "Leyendo los diarios NTFS",
                pt: "Lendo os journals NTFS",
                fr: "Lecture des journaux NTFS",
                ru: "Чтение журналов NTFS",
            ),
            "NTFS Index" => t!(self;
                en: "Reading Folder Indexes",
                tr: "Klasör İndeksleri Okunuyor",
                de: "Ordnerindizes werden gelesen",
                es: "Leyendo índices de carpetas",
                pt: "Lendo índices de pastas",
                fr: "Lecture des index de dossiers",
                ru: "Чтение индексов папок",
            ),
            "ext4" => t!(self;
                en: "Scanning ext4 Folders",
                tr: "ext4 Klasörleri Taranıyor",
                de: "ext4-Ordner werden gescannt",
                es: "Analizando carpetas ext4",
                pt: "Verificando pastas ext4",
                fr: "Analyse des dossiers ext4",
                ru: "Сканирование папок ext4",
            ),
            "ext4 Journal" => t!(self;
                en: "Reading ext4 Journal",
                tr: "ext4 Günlüğü Okunuyor",
                de: "ext4-Journal wird gelesen",
                es: "Leyendo el diario de ext4",
                pt: "Lendo o journal do ext4",
                fr: "Lecture du journal ext4",
                ru: "Чтение журнала ext4",
            ),
            "ext4 Inodes" => t!(self;
                en: "Scanning ext4 Inode Tables",
                tr: "ext4 İnode Tabloları Taranıyor",
                de: "ext4-Inode-Tabellen werden gescannt",
                es: "Analizando tablas de inodos ext4",
                pt: "Verificando tabelas de inodes ext4",
                fr: "Analyse des tables d'inodes ext4",
                ru: "Сканирование таблиц inode ext4",
            ),
            _ => return stage.to_string(),
        };
        text.to_string()
    }

    /// Progress detail of the core ("12 dirs"); numbers and sizes need no translation.
    pub fn localize_detail(self, detail: &str) -> String {
        match detail.strip_suffix(" dirs") {
            Some(num) if self != Lang::En => self.count_str(num, Noun::Folder),
            _ => detail.to_string(),
        }
    }

    pub fn localize_warning(self, warning: &str) -> String {
        if self == Lang::En {
            return warning.to_string();
        }
        match parse_warning(warning) {
            Some(w) => self.render_warning(w),
            None => warning.to_string(),
        }
    }

    /// "N shown, M hidden" of a name-only warning: the first half.
    fn name_only_found(self, ext4: bool, n: &str) -> String {
        let files = self.count_str(n, Noun::File);
        match (self, ext4) {
            (Lang::Tr, false) => format!(
                "Klasör indekslerinden ve günlüklerden yalnızca adı kalmış {} bulundu (verileri gitmiş)",
                files
            ),
            (Lang::Tr, true) => format!(
                "ext4 klasörlerinden yalnızca adı kalmış {} bulundu (verileri gitmiş)",
                files
            ),
            (Lang::De, false) => format!(
                "In Ordnerindizes und Journalen gefunden: {}, von denen nur der Name übrig ist (Daten verloren)",
                files
            ),
            (Lang::De, true) => format!(
                "In ext4-Ordnern gefunden: {}, von denen nur der Name übrig ist (Daten verloren)",
                files
            ),
            (Lang::Es, false) => format!(
                "Encontrados en los índices de carpetas y diarios: {}, de los que solo queda el nombre (sus datos ya no están)",
                files
            ),
            (Lang::Es, true) => format!(
                "Encontrados en las carpetas ext4: {}, de los que solo queda el nombre (sus datos ya no están)",
                files
            ),
            (Lang::Pt, false) => format!(
                "Encontrados nos índices de pastas e journals: {}, dos quais só restou o nome (os dados se perderam)",
                files
            ),
            (Lang::Pt, true) => format!(
                "Encontrados nas pastas ext4: {}, dos quais só restou o nome (os dados se perderam)",
                files
            ),
            (Lang::Fr, false) => format!(
                "Trouvés dans les index de dossiers et les journaux\u{a0}: {}, dont il ne reste que le nom (données perdues)",
                files
            ),
            (Lang::Fr, true) => format!(
                "Trouvés dans les dossiers ext4\u{a0}: {}, dont il ne reste que le nom (données perdues)",
                files
            ),
            (Lang::Ru, false) => format!(
                "Найдено в индексах папок файлов, от которых остались только имена (данные утрачены): {}",
                n
            ),
            (Lang::Ru, true) => format!(
                "Найдено в папках ext4 файлов, от которых остались только имена (данные утрачены): {}",
                n
            ),
            // English text is never translated.
            (Lang::En, _) => String::new(),
        }
    }

    /// The second half of a name-only warning: system and cache files left out.
    fn name_only_hidden(self, n: &str) -> String {
        tf!(self, (n);
            en: "{0} system/cache files hidden",
            tr: "{0} sistem/önbellek dosyası gizlendi",
            de: "ausgeblendete System-/Cache-Dateien: {0}",
            es: "archivos de sistema o caché ocultados: {0}",
            pt: "arquivos de sistema ou cache ocultados: {0}",
            fr: "fichiers système ou cache masqués\u{a0}: {0}",
            ru: "скрыто системных файлов и кэша: {0}",
        )
    }

    /// Wording of `w` in this language. `localize_warning` never calls it for
    /// English, whose text is the core's own, so the English arms only keep
    /// the language set complete (and show what each warning says).
    fn render_warning(self, w: Warning<'_>) -> String {
        match w {
            Warning::NoMftRecords => t!(self;
                en: "No deleted $MFT records with intact data streams were found.",
                tr: "Sağlam veri akışına sahip silinmiş $MFT kaydı bulunamadı.",
                de: "Es wurden keine gelöschten $MFT-Einträge mit intakten Datenströmen gefunden.",
                es: "No se encontraron registros $MFT eliminados con flujos de datos intactos.",
                pt: "Nenhum registro $MFT excluído com fluxos de dados íntegros foi encontrado.",
                fr: "Aucun enregistrement $MFT supprimé avec des flux de données intacts n'a été trouvé.",
                ru: "Удалённых записей $MFT с неповреждёнными потоками данных не найдено.",
            )
            .to_string(),
            Warning::NoDeletedEntries(fs) => {
                let mode = self.mode_carve();
                tf!(self, (fs, mode);
                    en: "No deleted {0} entries found; try {1}.",
                    tr: "Silinmiş {0} dizin kaydı bulunamadı; {1} modunu deneyebilirsiniz.",
                    de: "Keine gelöschten {0}-Einträge gefunden; versuchen Sie den Modus „{1}“.",
                    es: "No se encontraron entradas {0} eliminadas; prueba el modo «{1}».",
                    pt: "Nenhuma entrada {0} excluída foi encontrada; experimente o modo “{1}”.",
                    fr: "Aucune entrée {0} supprimée trouvée\u{a0}; essayez le mode «\u{a0}{1}\u{a0}».",
                    ru: "Удалённых записей {0} не найдено; попробуйте режим «{1}».",
                )
            }
            Warning::UnknownFileSystem => {
                let (find, mode) = (self.btn_find_partitions(), self.mode_carve());
                tf!(self, (find, mode);
                    en: "Unknown/RAW filesystem: try {0}, or {1} to recover by file signatures.",
                    tr: "Bilinmeyen / RAW dosya sistemi: {0} seçeneğini deneyin ya da dosya imzalarıyla kurtarmak için {1} çalıştırın.",
                    de: "Unbekanntes / RAW-Dateisystem: Versuchen Sie „{0}“ oder den Modus „{1}“, um Dateien anhand ihrer Signaturen wiederherzustellen.",
                    es: "Sistema de archivos desconocido / RAW: prueba «{0}» o ejecuta el modo «{1}» para recuperar por firmas de archivo.",
                    pt: "Sistema de arquivos desconhecido / RAW: tente “{0}” ou execute o modo “{1}” para recuperar por assinaturas de arquivo.",
                    fr: "Système de fichiers inconnu / RAW\u{a0}: essayez «\u{a0}{0}\u{a0}» ou lancez le mode «\u{a0}{1}\u{a0}» pour récupérer les fichiers d'après leurs signatures.",
                    ru: "Неизвестная / RAW файловая система: попробуйте «{0}» или запустите режим «{1}», чтобы восстановить файлы по сигнатурам.",
                )
            }
            Warning::ScanNote(fs, note) => tf!(self, (fs, note);
                en: "{0} scan note: {1}",
                tr: "{0} tarama notu: {1}",
                de: "{0}-Scanhinweis: {1}",
                es: "Nota del análisis de {0}: {1}",
                pt: "Nota da varredura de {0}: {1}",
                fr: "Remarque sur l'analyse {0}\u{a0}: {1}",
                ru: "Примечание к сканированию {0}: {1}",
            ),
            Warning::CarveNote(note) => tf!(self, (note);
                en: "Carving note: {0}",
                tr: "Derin tarama notu: {0}",
                de: "Tiefenscan-Hinweis: {0}",
                es: "Nota del análisis profundo: {0}",
                pt: "Nota da varredura profunda: {0}",
                fr: "Remarque sur l'analyse approfondie\u{a0}: {0}",
                ru: "Примечание к глубокому сканированию: {0}",
            ),
            Warning::SuperblockBackup(group) => tf!(self, (group);
                en: "Primary superblock damaged; using backup from group {0}",
                tr: "Birincil süper blok hasarlı; {0} numaralı gruptaki yedek kullanıldı",
                de: "Primärer Superblock beschädigt; das Backup aus Gruppe {0} wird verwendet",
                es: "Superbloque primario dañado; se usa la copia de respaldo del grupo {0}",
                pt: "Superbloco primário danificado; usando o backup do grupo {0}",
                fr: "Superbloc principal endommagé\u{a0}; utilisation de la sauvegarde du groupe {0}",
                ru: "Основной суперблок повреждён; используется резервная копия из группы {0}",
            ),
            Warning::GroupDescriptorBackup(group) => tf!(self, (group);
                en: "Primary group descriptors damaged; using backup from group {0}",
                tr: "Birincil grup tanımlayıcıları hasarlı; {0} numaralı gruptaki yedek süper blok ve tanımlayıcılar kullanıldı",
                de: "Primäre Gruppendeskriptoren beschädigt; Backup-Superblock und -Deskriptoren aus Gruppe {0} werden verwendet",
                es: "Descriptores de grupo primarios dañados; se usan el superbloque y los descriptores de respaldo del grupo {0}",
                pt: "Descritores de grupo primários danificados; usando o superbloco e os descritores de backup do grupo {0}",
                fr: "Descripteurs de groupe principaux endommagés\u{a0}; utilisation du superbloc et des descripteurs de sauvegarde du groupe {0}",
                ru: "Основные дескрипторы групп повреждены; используются резервные суперблок и дескрипторы из группы {0}",
            ),
            Warning::OldRecords(n) => t!(self;
                en: format!("{n} files from before a format are listed under _OldRecords"),
                tr: format!("Biçimlendirme öncesinden {n} dosya _OldRecords altında listelendi"),
                de: format!("{n} Dateien von vor der Formatierung stehen unter _OldRecords"),
                es: format!("{n} archivos anteriores al formateo están en _OldRecords"),
                pt: format!("{n} arquivos de antes da formatação estão em _OldRecords"),
                fr: format!("{n} fichiers d’avant le formatage sont listés sous _OldRecords"),
                ru: format!("Файлы до форматирования ({n}) перечислены в _OldRecords"),
            ),
            Warning::OldRecordsUnsure(agreed, checked) => t!(self;
                en: format!("Old file records: only {agreed} of {checked} checked files start as their type should; many may be unreadable"),
                tr: format!("Eski dosya kayıtları: denetlenen {checked} dosyanın yalnızca {agreed} tanesi türüne uygun başlıyor; çoğu okunamayabilir"),
                de: format!("Alte Dateieinträge: nur {agreed} von {checked} geprüften Dateien beginnen passend zum Typ; viele sind womöglich unlesbar"),
                es: format!("Registros antiguos: solo {agreed} de {checked} archivos comprobados empiezan como su tipo; muchos pueden ser ilegibles"),
                pt: format!("Registros antigos: só {agreed} de {checked} arquivos verificados começam como o tipo indica; muitos podem estar ilegíveis"),
                fr: format!("Anciens enregistrements\u{a0}: seuls {agreed} fichiers vérifiés sur {checked} commencent comme leur type\u{a0}; beaucoup sont peut-être illisibles"),
                ru: format!("Старые записи: только {agreed} из {checked} проверенных файлов начинаются как положено; многие могут не читаться"),
            ),
            Warning::RefsMetadataOnly => {
                let option = self.opt_old_records();
                t!(self;
                    en: format!("ReFS: deleted files were searched for in the drive's metadata areas. For a deeper search tick \"{option}\"."),
                    tr: format!("ReFS: silinen dosyalar sürücünün metadata alanlarında arandı. Daha derin arama için \"{option}\" seçeneğini işaretleyin."),
                    de: format!("ReFS: Gelöschte Dateien wurden in den Metadatenbereichen des Laufwerks gesucht. Für eine gründlichere Suche \"{option}\" aktivieren."),
                    es: format!("ReFS: los archivos eliminados se buscaron en las áreas de metadatos de la unidad. Para una búsqueda más profunda marca \"{option}\"."),
                    pt: format!("ReFS: os arquivos excluídos foram procurados nas áreas de metadados da unidade. Para uma busca mais profunda marque \"{option}\"."),
                    fr: format!("ReFS\u{a0}: les fichiers supprimés ont été cherchés dans les zones de métadonnées du lecteur. Pour une recherche plus poussée, cochez «\u{a0}{option}\u{a0}»."),
                    ru: format!("ReFS: удалённые файлы искались в областях метаданных диска. Для более глубокого поиска отметьте «{option}»."),
                )
            }
            Warning::RefsUnreadFolders(n) => t!(self;
                en: format!("ReFS: {n} folders could not be read completely"),
                tr: format!("ReFS: {n} klasör tam okunamadı"),
                de: format!("ReFS: {n} Ordner konnten nicht vollständig gelesen werden"),
                es: format!("ReFS: {n} carpetas no se pudieron leer por completo"),
                pt: format!("ReFS: {n} pastas não puderam ser lidas por completo"),
                fr: format!("ReFS\u{a0}: {n} dossiers n’ont pas pu être lus en entier"),
                ru: format!("ReFS: не удалось полностью прочитать папки ({n})"),
            ),
            Warning::CarvedDuplicates(n) => {
                let files = self.count_str(n, Noun::File);
                t!(self;
                    en: format!("Carved duplicates hidden: {}", n),
                    tr: format!("Adıyla zaten bulunan {}nın derin tarama kopyası gizlendi", files),
                    de: format!("Tiefenscan-Kopien von {} ausgeblendet, die schon per Namen gefunden wurden", files),
                    es: format!("Se ocultaron las copias del análisis profundo de {} ya encontrados por su nombre", files),
                    pt: format!("Cópias da varredura profunda ocultadas para {} já encontrados pelo nome", files),
                    fr: format!("Copies de l'analyse approfondie masquées pour {} déjà trouvés par leur nom", files),
                    ru: format!("Скрыто копий глубокого сканирования для файлов, уже найденных по имени: {}", n),
                )
            }
            Warning::ShadowCopy(n) => {
                let files = self.count_str(n, Noun::File);
                let opt = self.opt_include_existing();
                t!(self;
                    en: format!("Shadow copy: {} hidden", n),
                    tr: format!(
                        "Gölge kopya: {} gizlendi (bugün de aynı olanlar, anlık görüntüden önce zaten silinmiş olanlar, Windows/program dosyaları, önbellek ve log dosyaları). Hepsini görmek için \"{}\" seçeneğini işaretleyin.",
                        files, opt
                    ),
                    de: format!(
                        "Schattenkopie: {} ausgeblendet (heute unveränderte, schon vor der Momentaufnahme gelöschte, Windows-/Programmdateien, Caches und Logs). Aktivieren Sie „{}“, um alle zu sehen.",
                        files, opt
                    ),
                    es: format!(
                        "Instantánea: {} ocultados (los que hoy son iguales, los eliminados antes de la instantánea, archivos de Windows y de programas, cachés y registros). Marca «{}» para verlos todos.",
                        files, opt
                    ),
                    pt: format!(
                        "Cópia de sombra: {} ocultados (os que hoje estão iguais, os já excluídos antes do instantâneo, arquivos do Windows e de programas, caches e logs). Marque “{}” para ver todos.",
                        files, opt
                    ),
                    fr: format!(
                        "Cliché instantané\u{a0}: {} masqués (identiques à aujourd'hui, déjà supprimés avant le cliché, fichiers Windows et programmes, caches et journaux). Cochez «\u{a0}{}\u{a0}» pour tout voir.",
                        files, opt
                    ),
                    ru: format!(
                        "Теневая копия: скрыто файлов: {} (совпадающие с текущими, удалённые ещё до снимка, файлы Windows и программ, кэш и журналы). Чтобы увидеть всё, отметьте «{}».",
                        n, opt
                    ),
                )
            }
            Warning::NameOnly(ext4, shown, hidden) => {
                let mut text = self.name_only_found(ext4, shown);
                if let Some(hidden) = hidden {
                    text.push_str("; ");
                    text.push_str(&self.name_only_hidden(hidden));
                }
                text
            }
            Warning::JournalRecovered(n) => {
                let files = self.count_str(n, Noun::File);
                t!(self;
                    en: format!("ext4 journal: {} recovered from older copies of their inodes", n),
                    tr: format!("ext4 günlüğü: {}, inode'larının günlükte kalan eski kopyalarından kurtarıldı", files),
                    de: format!("ext4-Journal: {} aus älteren Kopien ihrer Inodes wiederhergestellt", files),
                    es: format!("Diario de ext4: {} recuperados a partir de copias antiguas de sus inodos", files),
                    pt: format!("Journal do ext4: {} recuperados de cópias antigas de seus inodes", files),
                    fr: format!("Journal ext4\u{a0}: {} récupérés à partir d'anciennes copies de leurs inodes", files),
                    ru: format!("Журнал ext4: файлов восстановлено из старых копий их inode: {}", n),
                )
            }
            Warning::JournalPartlyRead(mib) => tf!(self, (mib);
                en: "ext4 journal: only the first {0} MiB of the journal were read",
                tr: "ext4 günlüğü: günlüğün yalnızca ilk {0} MiB'ı okundu",
                de: "ext4-Journal: Nur die ersten {0} MiB des Journals wurden gelesen",
                es: "Diario de ext4: solo se leyeron los primeros {0} MiB del diario",
                pt: "Journal do ext4: apenas os primeiros {0} MiB do journal foram lidos",
                fr: "Journal ext4\u{a0}: seuls les {0} premiers MiB du journal ont été lus",
                ru: "Журнал ext4: прочитаны только первые {0} MiB журнала",
            ),
            Warning::JournalLookupLimit => t!(self;
                en: "ext4 journal: lookup limit reached; some older copies were not checked",
                tr: "ext4 günlüğü: arama sınırına ulaşıldı; bazı eski kopyalar denetlenmedi",
                de: "ext4-Journal: Suchlimit erreicht; einige ältere Kopien wurden nicht geprüft",
                es: "Diario de ext4: se alcanzó el límite de búsqueda; algunas copias antiguas no se comprobaron",
                pt: "Journal do ext4: limite de busca atingido; algumas cópias antigas não foram verificadas",
                fr: "Journal ext4\u{a0}: limite de recherche atteinte\u{a0}; certaines anciennes copies n'ont pas été vérifiées",
                ru: "Журнал ext4: достигнут предел поиска; некоторые старые копии не проверялись",
            )
            .to_string(),
            Warning::JournalExternal => t!(self;
                en: "ext4 journal: an external journal is not supported; older copies of deleted files were not searched",
                tr: "ext4 günlüğü: harici günlük desteklenmiyor; silinmiş dosyaların eski kopyaları aranmadı",
                de: "ext4-Journal: Ein externes Journal wird nicht unterstützt; ältere Kopien gelöschter Dateien wurden nicht gesucht",
                es: "Diario de ext4: no se admite el diario externo; no se buscaron copias antiguas de archivos eliminados",
                pt: "Journal do ext4: journal externo não é compatível; não foram procuradas cópias antigas de arquivos excluídos",
                fr: "Journal ext4\u{a0}: le journal externe n'est pas pris en charge\u{a0}; les anciennes copies des fichiers supprimés n'ont pas été recherchées",
                ru: "Журнал ext4: внешний журнал не поддерживается; старые копии удалённых файлов не искались",
            )
            .to_string(),
            Warning::EncryptedSkipped(n) => t!(self;
                en: format!("ext4: {} encrypted files or folders were skipped", n),
                tr: format!("ext4: {} şifreli dosya veya klasör atlandı", n),
                de: format!("ext4: Übersprungene verschlüsselte Dateien oder Ordner: {}", n),
                es: format!("ext4: archivos o carpetas cifrados omitidos: {}", n),
                pt: format!("ext4: arquivos ou pastas criptografados ignorados: {}", n),
                fr: format!("ext4\u{a0}: fichiers ou dossiers chiffrés ignorés\u{a0}: {}", n),
                ru: format!("ext4: пропущено зашифрованных файлов или папок: {}", n),
            ),
            Warning::DeviceSmaller => t!(self;
                en: "ext4: the device is smaller than the file system; the missing part was not scanned",
                tr: "ext4: aygıt dosya sisteminden küçük; eksik kısım taranmadı",
                de: "ext4: Das Gerät ist kleiner als das Dateisystem; der fehlende Teil wurde nicht gescannt",
                es: "ext4: el dispositivo es más pequeño que el sistema de archivos; no se analizó la parte que falta",
                pt: "ext4: o dispositivo é menor que o sistema de arquivos; a parte ausente não foi verificada",
                fr: "ext4\u{a0}: le périphérique est plus petit que le système de fichiers\u{a0}; la partie manquante n'a pas été analysée",
                ru: "ext4: устройство меньше файловой системы; недостающая часть не сканировалась",
            )
            .to_string(),
            Warning::NotCleanlyUnmounted => t!(self;
                en: "ext4: the file system was not cleanly unmounted (its journal was not replayed); results may be out of date",
                tr: "ext4: dosya sistemi düzgün kapatılmamış (günlüğü yeniden oynatılmamış); sonuçlar eski olabilir",
                de: "ext4: Das Dateisystem wurde nicht sauber ausgehängt (sein Journal wurde nicht abgespielt); die Ergebnisse können veraltet sein",
                es: "ext4: el sistema de archivos no se desmontó correctamente (no se reprodujo su diario); los resultados pueden estar desactualizados",
                pt: "ext4: o sistema de arquivos não foi desmontado corretamente (o journal não foi reproduzido); os resultados podem estar desatualizados",
                fr: "ext4\u{a0}: le système de fichiers n'a pas été démonté proprement (son journal n'a pas été rejoué)\u{a0}; les résultats peuvent être obsolètes",
                ru: "ext4: файловая система была отключена некорректно (её журнал не воспроизведён); результаты могут быть устаревшими",
            )
            .to_string(),
            Warning::RootUnreadable => t!(self;
                en: "ext4: the root directory is unreadable; only inode-table results are listed",
                tr: "ext4: kök dizin okunamadı; yalnızca inode tablosundan bulunanlar listelendi",
                de: "ext4: Das Stammverzeichnis ist nicht lesbar; es werden nur Ergebnisse aus der Inode-Tabelle aufgelistet",
                es: "ext4: no se puede leer el directorio raíz; solo se listan los resultados de la tabla de inodos",
                pt: "ext4: o diretório raiz está ilegível; apenas os resultados da tabela de inodes são listados",
                fr: "ext4\u{a0}: le répertoire racine est illisible\u{a0}; seuls les résultats de la table d'inodes sont listés",
                ru: "ext4: корневой каталог не читается; показаны только результаты из таблицы inode",
            )
            .to_string(),
            Warning::DeepScanStopped => t!(self;
                en: "Deep scan stopped early (progress saved): scan the same source again with the same settings to continue where it left off.",
                tr: "Derin tarama erken durdu (ilerleme kaydedildi): aynı kaynağı aynı ayarlarla yeniden taradığınızda kaldığı yerden devam edebilirsiniz.",
                de: "Der Tiefenscan wurde vorzeitig beendet (Fortschritt gespeichert): Scannen Sie dieselbe Quelle mit denselben Einstellungen erneut, um dort fortzufahren, wo er aufgehört hat.",
                es: "El análisis profundo se detuvo antes de tiempo (progreso guardado): vuelve a analizar el mismo origen con los mismos ajustes para continuar donde se quedó.",
                pt: "A varredura profunda parou antes do fim (progresso salvo): verifique a mesma origem de novo, com as mesmas configurações, para continuar de onde parou.",
                fr: "L'analyse approfondie s'est arrêtée prématurément (progression enregistrée)\u{a0}: analysez à nouveau la même source avec les mêmes réglages pour reprendre là où elle s'est arrêtée.",
                ru: "Глубокое сканирование остановилось досрочно (прогресс сохранён): просканируйте тот же источник с теми же настройками, чтобы продолжить с места остановки.",
            )
            .to_string(),
            Warning::FreeSpaceMapUnavailable => t!(self;
                en: "Free space map unavailable (unknown or damaged file system); scanned the whole device.",
                tr: "Boş alan haritası okunamadı (bilinmeyen ya da bozuk dosya sistemi); diskin tamamı tarandı.",
                de: "Die Karte des freien Speicherplatzes ist nicht verfügbar (unbekanntes oder beschädigtes Dateisystem); der gesamte Datenträger wurde gescannt.",
                es: "El mapa de espacio libre no está disponible (sistema de archivos desconocido o dañado); se analizó todo el dispositivo.",
                pt: "O mapa de espaço livre não está disponível (sistema de arquivos desconhecido ou danificado); o dispositivo inteiro foi verificado.",
                fr: "Carte de l'espace libre indisponible (système de fichiers inconnu ou endommagé)\u{a0}; tout le périphérique a été analysé.",
                ru: "Карта свободного места недоступна (неизвестная или повреждённая файловая система); просканировано всё устройство.",
            )
            .to_string(),
            Warning::UnreadableSectors(n) => t!(self;
                en: format!("Unreadable sectors skipped: {} (read as zeros)", n),
                tr: format!("Okunamayan {} sektör atlandı (sıfır olarak okundu)", n),
                de: format!("Nicht lesbare Sektoren übersprungen: {} (als Nullen gelesen)", n),
                es: format!("Sectores ilegibles omitidos: {} (leídos como ceros)", n),
                pt: format!("Setores ilegíveis ignorados: {} (lidos como zeros)", n),
                fr: format!("Secteurs illisibles ignorés\u{a0}: {} (lus comme des zéros)", n),
                ru: format!("Пропущено нечитаемых секторов: {} (прочитаны как нули)", n),
            ),
        }
    }

    pub fn localize_source_desc(self, src: &str) -> String {
        if self == Lang::En {
            return src.to_string();
        }
        if let Some(rest) = src.strip_prefix("Carved @ ") {
            tf!(self, (rest);
                en: "Carved @ {0}",
                tr: "İmza @ {0}",
                de: "Signatur @ {0}",
                es: "Firma @ {0}",
                pt: "Assinatura @ {0}",
                fr: "Signature @ {0}",
                ru: "Сигнатура @ {0}",
            )
        } else if let Some(rest) = src.strip_prefix("USN journal -> ") {
            tf!(self, (rest);
                en: "USN journal -> {0}",
                tr: "USN günlüğü -> {0}",
                de: "USN-Journal -> {0}",
                es: "Diario USN -> {0}",
                pt: "Journal USN -> {0}",
                fr: "Journal USN -> {0}",
                ru: "Журнал USN -> {0}",
            )
        } else if let Some(rest) = src.strip_prefix("exFAT clus #") {
            tf!(self, (rest);
                en: "exFAT clus #{0}",
                tr: "exFAT küme #{0}",
                de: "exFAT-Cluster #{0}",
                es: "Clúster exFAT #{0}",
                pt: "Cluster exFAT #{0}",
                fr: "Cluster exFAT #{0}",
                ru: "Кластер exFAT #{0}",
            )
        } else if let Some(rest) = src.strip_prefix("FAT32 clus #") {
            tf!(self, (rest);
                en: "FAT32 clus #{0}",
                tr: "FAT32 küme #{0}",
                de: "FAT32-Cluster #{0}",
                es: "Clúster FAT32 #{0}",
                pt: "Cluster FAT32 #{0}",
                fr: "Cluster FAT32 #{0}",
                ru: "Кластер FAT32 #{0}",
            )
        } else if let Some(rest) = src.strip_prefix("ext4 journal inode #") {
            tf!(self, (rest);
                en: "ext4 journal inode #{0}",
                tr: "ext4 günlük inode #{0}",
                de: "ext4-Journal-Inode #{0}",
                es: "Inodo del diario ext4 #{0}",
                pt: "Inode do journal ext4 #{0}",
                fr: "Inode du journal ext4 #{0}",
                ru: "Inode журнала ext4 #{0}",
            )
        } else if src == "ext4 dir entry" {
            t!(self;
                en: "ext4 dir entry",
                tr: "ext4 dizin kaydı",
                de: "ext4-Verzeichniseintrag",
                es: "Entrada de directorio ext4",
                pt: "Entrada de diretório ext4",
                fr: "Entrée de répertoire ext4",
                ru: "Запись каталога ext4",
            )
            .to_string()
        } else if src == "Index" {
            t!(self;
                en: "Index",
                tr: "Klasör indeksi",
                de: "Ordnerindex",
                es: "Índice de carpeta",
                pt: "Índice de pasta",
                fr: "Index de dossier",
                ru: "Индекс папки",
            )
            .to_string()
        } else if let Some(rest) = src.strip_prefix("Index -> MFT #") {
            tf!(self, (rest);
                en: "Index -> MFT #{0}",
                tr: "İndeks -> MFT #{0}",
                de: "Index -> MFT #{0}",
                es: "Índice -> MFT #{0}",
                pt: "Índice -> MFT #{0}",
                fr: "Index -> MFT #{0}",
                ru: "Индекс -> MFT #{0}",
            )
        } else {
            src.to_string()
        }
    }
}
