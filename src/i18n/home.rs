//! Fixed texts of the home screen, the results screen and the bottom bar.

use super::{plain_strings, t};

#[cfg(feature = "donate-link")]
plain_strings! {
    plain_donate;

    btn_support {
        en: "♥ Support",
        tr: "♥ Destek Ol",
        de: "♥ Unterstützen",
        es: "♥ Apoyar",
        pt: "♥ Apoiar",
        fr: "♥ Soutenir",
        ru: "♥ Поддержать",
    }

    support_tooltip {
        en: "Support OpenRecover on Buy Me a Coffee (buymeacoffee.com/Cukkoo)",
        tr: "Buy Me a Coffee üzerinden OpenRecover'a destek olun (buymeacoffee.com/Cukkoo)",
        de: "OpenRecover auf Buy Me a Coffee unterstützen (buymeacoffee.com/Cukkoo)",
        es: "Apoya a OpenRecover en Buy Me a Coffee (buymeacoffee.com/Cukkoo)",
        pt: "Apoie o OpenRecover no Buy Me a Coffee (buymeacoffee.com/Cukkoo)",
        fr: "Soutenez OpenRecover sur Buy Me a Coffee (buymeacoffee.com/Cukkoo)",
        ru: "Поддержите OpenRecover на Buy Me a Coffee (buymeacoffee.com/Cukkoo)",
    }
}

plain_strings! {
    plain_home;

    title_admin_ok {
        en: "Admin",
        tr: "Yönetici",
        de: "Admin",
        es: "Admin",
        pt: "Admin",
        fr: "Admin",
        ru: "Админ",
    }

    btn_elevate {
        en: "Run as Admin",
        tr: "Yönetici Olarak Aç",
        de: "Als Admin starten",
        es: "Ejecutar como admin",
        pt: "Executar como admin",
        fr: "Lancer en admin",
        ru: "Запуск от админа",
    }

    crash_notice_title {
        en: "OpenRecover closed unexpectedly last time",
        tr: "OpenRecover geçen sefer beklenmedik şekilde kapandı",
        de: "OpenRecover wurde beim letzten Mal unerwartet beendet",
        es: "OpenRecover se cerró inesperadamente la última vez",
        pt: "O OpenRecover fechou inesperadamente da última vez",
        fr: "OpenRecover s'est fermé de façon inattendue la dernière fois",
        ru: "В прошлый раз OpenRecover неожиданно закрылся",
    }

    crash_notice_body {
        en: "Nothing was sent. To report it, copy the report and paste it into a new GitHub issue. It can contain file or folder names, so read it before you post it.",
        tr: "Hiçbir şey gönderilmedi. Bildirmek için raporu kopyalayıp yeni bir GitHub issue'suna yapıştırın. Raporda dosya veya klasör adları olabilir; göndermeden önce okuyun.",
        de: "Es wurde nichts gesendet. Um das Problem zu melden, kopieren Sie den Bericht in ein neues GitHub-Issue. Er kann Datei- oder Ordnernamen enthalten, lesen Sie ihn daher vor dem Absenden.",
        es: "No se ha enviado nada. Para informar del problema, copia el informe y pégalo en una nueva incidencia de GitHub. Puede contener nombres de archivos o carpetas: léelo antes de publicarlo.",
        pt: "Nada foi enviado. Para relatar o problema, copie o relatório e cole em uma nova issue do GitHub. Ele pode conter nomes de arquivos ou pastas: leia antes de publicar.",
        fr: "Rien n'a été envoyé. Pour signaler le problème, copiez le rapport et collez-le dans une nouvelle issue GitHub. Il peut contenir des noms de fichiers ou de dossiers : relisez-le avant de le publier.",
        ru: "Ничего не отправлено. Чтобы сообщить о проблеме, скопируйте отчёт и вставьте его в новый issue на GitHub. В нём могут быть имена файлов или папок, поэтому прочтите его перед публикацией.",
    }

    btn_copy_report {
        en: "Copy report",
        tr: "Raporu kopyala",
        de: "Bericht kopieren",
        es: "Copiar informe",
        pt: "Copiar relatório",
        fr: "Copier le rapport",
        ru: "Копировать отчёт",
    }

    btn_report_copied {
        en: "Report copied",
        tr: "Rapor kopyalandı",
        de: "Bericht kopiert",
        es: "Informe copiado",
        pt: "Relatório copiado",
        fr: "Rapport copié",
        ru: "Отчёт скопирован",
    }

    btn_github_issues {
        en: "Open GitHub issues",
        tr: "GitHub issues'u aç",
        de: "GitHub-Issues öffnen",
        es: "Abrir GitHub Issues",
        pt: "Abrir issues no GitHub",
        fr: "Ouvrir GitHub Issues",
        ru: "Открыть GitHub Issues",
    }

    btn_dismiss {
        en: "Dismiss",
        tr: "Kapat",
        de: "Ausblenden",
        es: "Descartar",
        pt: "Dispensar",
        fr: "Ignorer",
        ru: "Скрыть",
    }

    btn_refresh {
        en: "Refresh",
        tr: "Yenile",
        de: "Aktualisieren",
        es: "Actualizar",
        pt: "Atualizar",
        fr: "Actualiser",
        ru: "Обновить",
    }

    btn_open_img {
        en: "Open Image",
        tr: "İmaj Aç (.img)",
        de: "Image öffnen",
        es: "Abrir imagen",
        pt: "Abrir imagem",
        fr: "Ouvrir une image",
        ru: "Открыть образ",
    }

    btn_open_scan {
        en: "Open Scan",
        tr: "Tarama Aç",
        de: "Scan öffnen",
        es: "Abrir análisis",
        pt: "Abrir varredura",
        fr: "Ouvrir une analyse",
        ru: "Открыть скан",
    }

    btn_save_scan {
        en: "Save Scan",
        tr: "Taramayı Kaydet",
        de: "Scan speichern",
        es: "Guardar análisis",
        pt: "Salvar varredura",
        fr: "Enregistrer l'analyse",
        ru: "Сохранить скан",
    }

    open_img_card {
        en: "+ Select Disk Image (.img / .vhdx / .e01)",
        tr: "+ Disk İmajı Seç (.img / .vhdx / .e01)",
        de: "+ Disk-Image wählen (.img / .vhdx / .e01)",
        es: "+ Seleccionar imagen de disco (.img / .vhdx / .e01)",
        pt: "+ Selecionar imagem de disco (.img / .vhdx / .e01)",
        fr: "+ Choisir une image disque (.img / .vhdx / .e01)",
        ru: "+ Выбрать образ диска (.img / .vhdx / .e01)",
    }

    open_img_card_note {
        en: "Opens directly without Admin rights",
        tr: "Yönetici izni olmadan doğrudan tarar",
        de: "Öffnet ohne Adminrechte",
        es: "Se abre sin permisos de admin",
        pt: "Abre sem direitos de admin",
        fr: "S'ouvre sans droits admin",
        ru: "Открывается без прав админа",
    }

    open_img_card_note_wide {
        en: "Opens directly without Admin rights",
        tr: "Yönetici izni olmadan doğrudan açılır",
        de: "Öffnet ohne Adminrechte",
        es: "Se abre sin permisos de admin",
        pt: "Abre sem direitos de admin",
        fr: "S'ouvre sans droits admin",
        ru: "Открывается без прав админа",
    }

    home_title {
        en: "Choose a source to recover",
        tr: "Hangi diskten veri kurtarmak istersiniz?",
        de: "Von welchem Laufwerk möchten Sie Daten wiederherstellen?",
        es: "¿De qué unidad quieres recuperar datos?",
        pt: "De qual unidade você quer recuperar dados?",
        fr: "Sur quel disque voulez-vous récupérer des données\u{a0}?",
        ru: "С какого диска нужно восстановить данные?",
    }

    home_subtitle {
        en: "Safe read-only recovery across SSDs, HDDs, USB drives, SD cards & disk images.",
        tr: "SSD, HDD, USB bellek, SD kart ve disk imajlarında verilerin üzerine yazmadan güvenli tarama.",
        de: "Sichere, schreibgeschützte Wiederherstellung von SSDs, HDDs, USB-Sticks, SD-Karten und Disk-Images.",
        es: "Recuperación segura y de solo lectura en SSD, HDD, unidades USB, tarjetas SD e imágenes de disco.",
        pt: "Recuperação segura, somente leitura, em SSDs, HDDs, unidades USB, cartões SD e imagens de disco.",
        fr: "Récupération sûre, en lecture seule, sur SSD, HDD, clés USB, cartes SD et images disque.",
        ru: "Безопасное восстановление (только чтение) с SSD, HDD, USB-накопителей, SD-карт и образов дисков.",
    }

    sec_removable {
        en: "USB, SD Card & Images",
        tr: "USB, SD Kart ve İmajlar",
        de: "USB, SD-Karten und Images",
        es: "USB, tarjetas SD e imágenes",
        pt: "USB, cartão SD e imagens",
        fr: "USB, cartes SD et images",
        ru: "USB, SD-карты и образы",
    }

    sec_fixed {
        en: "Internal Drives",
        tr: "Dahili Diskler",
        de: "Interne Laufwerke",
        es: "Unidades internas",
        pt: "Unidades internas",
        fr: "Disques internes",
        ru: "Внутренние диски",
    }

    sec_physical {
        en: "Show raw physical partitions",
        tr: "Ham fiziksel bölümleri de göster",
        de: "Physische Rohpartitionen anzeigen",
        es: "Mostrar particiones físicas sin procesar",
        pt: "Mostrar partições físicas brutas",
        fr: "Afficher les partitions physiques brutes",
        ru: "Показать необработанные физические разделы",
    }

    sec_physical_header {
        en: "Raw Physical Partitions",
        tr: "Ham Fiziksel Bölümler",
        de: "Physische Rohpartitionen",
        es: "Particiones físicas sin procesar",
        pt: "Partições físicas brutas",
        fr: "Partitions physiques brutes",
        ru: "Необработанные физические разделы",
    }

    sec_scan_mode {
        en: "Scan Method",
        tr: "Tarama Modu",
        de: "Scan-Methode",
        es: "Método de análisis",
        pt: "Método de varredura",
        fr: "Méthode d'analyse",
        ru: "Метод сканирования",
    }

    mode_quick {
        en: "Quick Scan",
        tr: "Hızlı Tarama",
        de: "Schnellscan",
        es: "Análisis rápido",
        pt: "Varredura rápida",
        fr: "Analyse rapide",
        ru: "Быстрое сканирование",
    }

    mode_quick_hint {
        en: "Finds deleted files & folder trees in seconds from the file system (NTFS / exFAT / FAT32 / ReFS / ext4 / HFS+ / APFS).",
        tr: "Silinmiş dosya ve klasörleri dosya sisteminden (NTFS / exFAT / FAT32 / ReFS / ext4 / HFS+ / APFS) saniyeler içinde bulur.",
        de: "Findet gelöschte Dateien und Ordnerstrukturen anhand der Metadaten von NTFS, exFAT, FAT32, ReFS, ext4, HFS+ und APFS in Sekunden.",
        es: "Encuentra en segundos archivos eliminados y árboles de carpetas a partir de los metadatos de NTFS, exFAT, FAT32, ReFS, ext4, HFS+ y APFS.",
        pt: "Encontra em segundos arquivos excluídos e estruturas de pastas pelos metadados de NTFS, exFAT, FAT32, ReFS, ext4, HFS+ e APFS.",
        fr: "Retrouve en quelques secondes les fichiers supprimés et l'arborescence à partir des métadonnées NTFS, exFAT, FAT32, ReFS, ext4, HFS+ et APFS.",
        ru: "За считанные секунды находит удалённые файлы и структуру папок по метаданным NTFS, exFAT, FAT32, ReFS, ext4, HFS+ и APFS.",
    }

    mode_carve {
        en: "Deep Scan",
        tr: "Derin Tarama",
        de: "Tiefenscan",
        es: "Análisis profundo",
        pt: "Varredura profunda",
        fr: "Analyse approfondie",
        ru: "Глубокое сканирование",
    }

    mode_carve_hint {
        en: "Sector-level signature scan; best for formatted or damaged volumes.",
        tr: "Sektör sektör dosya imzalarını tarar; biçimlendirilmiş veya hasarlı disklerde önerilir.",
        de: "Signaturscan auf Sektorebene; ideal für formatierte oder beschädigte Datenträger.",
        es: "Búsqueda de firmas sector por sector; ideal para volúmenes formateados o dañados.",
        pt: "Busca de assinaturas setor por setor; ideal para volumes formatados ou danificados.",
        fr: "Recherche de signatures secteur par secteur\u{a0}; idéale pour les volumes formatés ou endommagés.",
        ru: "Поиск сигнатур по секторам; лучший выбор для отформатированных или повреждённых томов.",
    }

    mode_combined {
        en: "Quick + Deep",
        tr: "Hızlı + Derin",
        de: "Schnell + Tief",
        es: "Rápido + profundo",
        pt: "Rápida + profunda",
        fr: "Rapide + approfondie",
        ru: "Быстрое + глубокое",
    }

    mode_combined_hint {
        en: "Runs fast folder-tree recovery followed by sector-level deep carving in one pass.",
        tr: "Önce klasör yapısını çıkarır, ardından derin sektör taramasıyla kalan dosyaları bulur.",
        de: "Stellt zuerst die Ordnerstruktur schnell wieder her und sucht danach in einem Durchgang per Tiefenscan auf Sektorebene weiter.",
        es: "Recupera primero el árbol de carpetas y después hace el análisis profundo por sectores, todo en una sola pasada.",
        pt: "Recupera primeiro a árvore de pastas e em seguida faz a varredura profunda por setores, tudo em uma só passada.",
        fr: "Reconstitue d'abord rapidement l'arborescence, puis lance l'analyse approfondie par secteurs, en une seule passe.",
        ru: "Сначала быстро восстанавливает структуру папок, затем за один проход выполняет глубокий посекторный поиск.",
    }

    opt_include_existing {
        en: "Also list files that are not deleted",
        tr: "Silinmemiş dosyaları da listele",
        de: "Auch nicht gelöschte Dateien auflisten",
        es: "Listar también archivos no eliminados",
        pt: "Listar também arquivos não excluídos",
        fr: "Lister aussi les fichiers non supprimés",
        ru: "Показывать также неудалённые файлы",
    }

    opt_include_existing_hint {
        en: "For lost, damaged or RAW partitions: the files are not deleted, Windows just cannot open the partition. Turned on automatically for found lost partitions and for volumes read through a backup boot sector.",
        tr: "Kayıp, bozulmuş ya da RAW görünen bölümler için: dosyalar silinmemiş ama Windows bölümü açamıyor. Bulunan kayıp bölümlerde ve boot sektörü yedekten okunan birimlerde kendiliğinden açılır.",
        de: "Für verlorene, beschädigte oder RAW-Partitionen: Die Dateien sind nicht gelöscht, Windows kann die Partition nur nicht öffnen. Wird bei gefundenen verlorenen Partitionen und bei Volumes, die über einen Backup-Bootsektor gelesen werden, automatisch aktiviert.",
        es: "Para particiones perdidas, dañadas o RAW: los archivos no están eliminados, simplemente Windows no puede abrir la partición. Se activa automáticamente en las particiones perdidas encontradas y en los volúmenes leídos mediante un sector de arranque de respaldo.",
        pt: "Para partições perdidas, danificadas ou RAW: os arquivos não foram excluídos, o Windows só não consegue abrir a partição. Ativada automaticamente para partições perdidas encontradas e para volumes lidos por meio de um setor de inicialização de backup.",
        fr: "Pour les partitions perdues, endommagées ou RAW\u{a0}: les fichiers ne sont pas supprimés, c'est Windows qui n'arrive pas à ouvrir la partition. Activée automatiquement pour les partitions perdues retrouvées et pour les volumes lus via un secteur d'amorçage de secours.",
        ru: "Для потерянных, повреждённых или RAW-разделов: файлы не удалены, просто Windows не может открыть раздел. Включается автоматически для найденных потерянных разделов и для томов, прочитанных через резервный загрузочный сектор.",
    }

    opt_index_names {
        en: "Also find files only their name is left of (NTFS, ext4)",
        tr: "Yalnızca adı kalmış dosyaları da bul (NTFS, ext4)",
        de: "Auch Dateien finden, von denen nur der Name übrig ist (NTFS, ext4)",
        es: "Buscar también archivos de los que solo queda el nombre (NTFS, ext4)",
        pt: "Encontrar também arquivos dos quais só restou o nome (NTFS, ext4)",
        fr: "Retrouver aussi les fichiers dont seul le nom subsiste (NTFS, ext4)",
        ru: "Искать также файлы, от которых остались только имена (NTFS, ext4)",
    }

    opt_index_names_hint {
        en: "Reads leftovers in folder indexes and, on NTFS, in the change journals. These files' data now belongs to other files, so they can't be recovered, but their name, size and date are listed to show the file was there. Makes the scan longer.",
        tr: "Klasör indekslerinde ve NTFS'te değişiklik günlüklerinde kalan eski kayıtları okur. Bu dosyaların verisi başka dosyalara geçmiştir, kurtarılamazlar; ama adı, boyutu ve tarihi 'bu dosya buradaydı' diye listelenir. Taramayı uzatır.",
        de: "Liest Überreste in Ordnerindizes und, bei NTFS, in den Änderungsjournalen. Die Daten dieser Dateien gehören inzwischen zu anderen Dateien und lassen sich nicht wiederherstellen, aber Name, Größe und Datum werden aufgelistet, um zu zeigen, dass die Datei existierte. Verlängert den Scan.",
        es: "Lee los restos que quedan en los índices de carpetas y, en NTFS, en los diarios de cambios. Los datos de estos archivos ahora pertenecen a otros archivos, así que no se pueden recuperar, pero se listan su nombre, tamaño y fecha para mostrar que el archivo existió. Alarga el análisis.",
        pt: "Lê os restos deixados nos índices de pastas e, no NTFS, nos journals de alterações. Os dados desses arquivos agora pertencem a outros arquivos, então não podem ser recuperados, mas nome, tamanho e data são listados para mostrar que o arquivo existiu. Deixa a varredura mais demorada.",
        fr: "Lit les restes présents dans les index de dossiers et, sur NTFS, dans les journaux de modifications. Les données de ces fichiers appartiennent désormais à d'autres fichiers\u{a0}: ils ne peuvent pas être récupérés, mais leur nom, leur taille et leur date sont listés pour montrer qu'ils existaient. Allonge l'analyse.",
        ru: "Читает остатки записей в индексах папок и, на NTFS, в журналах изменений. Данные этих файлов уже заняты другими файлами, поэтому восстановить их нельзя, но имя, размер и дата показываются как свидетельство того, что файл существовал. Сканирование занимает больше времени.",
    }

    opt_free_space_only {
        en: "Deep scan only the free space",
        tr: "Derin taramada yalnızca boş alanı tara",
        de: "Tiefenscan nur im freien Speicherplatz",
        es: "Análisis profundo solo del espacio libre",
        pt: "Varredura profunda só no espaço livre",
        fr: "Analyse approfondie de l'espace libre uniquement",
        ru: "Глубокое сканирование только свободного места",
    }

    opt_free_space_only_hint {
        en: "Skips the space used by files that are not deleted: faster, and no copies of existing files in the results. If the file system can't be read, the whole disk is scanned.",
        tr: "Silinmemiş dosyaların kapladığı alanı atlar: tarama hızlanır, mevcut dosyaların kopyaları sonuçlara karışmaz. Dosya sistemi okunamazsa tüm disk taranır.",
        de: "Überspringt den Platz, der von nicht gelöschten Dateien belegt ist: schneller und ohne Kopien vorhandener Dateien in den Ergebnissen. Lässt sich das Dateisystem nicht lesen, wird der gesamte Datenträger gescannt.",
        es: "Omite el espacio ocupado por archivos no eliminados: es más rápido y no aparecen copias de archivos existentes en los resultados. Si no se puede leer el sistema de archivos, se analiza todo el disco.",
        pt: "Ignora o espaço usado por arquivos não excluídos: é mais rápido e não mostra cópias de arquivos existentes nos resultados. Se o sistema de arquivos não puder ser lido, o disco inteiro é verificado.",
        fr: "Ignore l'espace occupé par les fichiers non supprimés\u{a0}: c'est plus rapide et les résultats ne contiennent pas de copies de fichiers existants. Si le système de fichiers est illisible, tout le disque est analysé.",
        ru: "Пропускает место, занятое неудалёнными файлами: быстрее, и в результатах нет копий существующих файлов. Если файловую систему прочитать не удаётся, сканируется весь диск.",
    }

    carve_types_label {
        en: "Deep scan looks for:",
        tr: "Derin taramada aranacak türler:",
        de: "Der Tiefenscan sucht nach:",
        es: "El análisis profundo busca:",
        pt: "A varredura profunda procura:",
        fr: "L'analyse approfondie recherche\u{a0}:",
        ru: "Глубокое сканирование ищет:",
    }

    sec_shadow_copies {
        en: "Shadow Copies (Previous Versions)",
        tr: "Gölge Kopyalar (Önceki Sürümler)",
        de: "Schattenkopien (Vorherige Versionen)",
        es: "Instantáneas (Versiones anteriores)",
        pt: "Cópias de Sombra (Versões Anteriores)",
        fr: "Clichés instantanés (Versions précédentes)",
        ru: "Теневые копии (Предыдущие версии)",
    }

    shadow_copies_hint {
        en: "Dated snapshots Windows took of the drive. Scanning one lists the files deleted or changed since then; even files TRIM wiped on an SSD can be intact here.",
        tr: "Windows'un tarihli anlık görüntüleri. Taranınca o tarihten sonra silinen ya da değişen dosyalar listelenir; SSD'de TRIM ile silinmiş dosyalar bile burada sağlam olabilir.",
        de: "Datierte Momentaufnahmen, die Windows vom Laufwerk erstellt hat. Beim Scannen einer Kopie werden die seither gelöschten oder geänderten Dateien aufgelistet; selbst per TRIM auf einer SSD gelöschte Dateien können hier noch intakt sein.",
        es: "Instantáneas con fecha que Windows hizo de la unidad. Al analizar una se listan los archivos eliminados o modificados desde entonces; incluso los archivos que TRIM borró en un SSD pueden estar intactos aquí.",
        pt: "Instantâneos datados que o Windows fez da unidade. Ao verificar um deles, são listados os arquivos excluídos ou alterados desde então; até arquivos apagados pelo TRIM em um SSD podem estar íntegros aqui.",
        fr: "Instantanés datés que Windows a pris du lecteur. L'analyse de l'un d'eux liste les fichiers supprimés ou modifiés depuis\u{a0}; même les fichiers effacés par TRIM sur un SSD peuvent y être intacts.",
        ru: "Датированные снимки диска, сделанные Windows. При сканировании снимка показываются файлы, удалённые или изменённые с тех пор; даже файлы, стёртые на SSD командой TRIM, здесь могут сохраниться целыми.",
    }

    btn_scan_folder {
        en: "Scan a Folder",
        tr: "Klasör Tara",
        de: "Ordner scannen",
        es: "Analizar carpeta",
        pt: "Verificar pasta",
        fr: "Analyser un dossier",
        ru: "Сканировать папку",
    }

    scan_folder_hint {
        en: "Pick a folder: its drive gets a quick scan and the results open filtered to that folder and its subfolders. Deleted files are recorded drive-wide, so the scan reads all of the drive's records.",
        tr: "Bir klasör seçin: klasörün bulunduğu sürücü hızlı taranır ve sonuçlar yalnızca o klasör ve alt klasörleriyle açılır. Silinen dosyalar sürücü genelindeki kayıtlarda tutulduğu için tarama sürücünün kayıtlarının tamamını okur.",
        de: "Wählen Sie einen Ordner: Sein Laufwerk wird schnell gescannt und die Ergebnisse werden auf diesen Ordner und seine Unterordner gefiltert. Gelöschte Dateien werden laufwerksweit erfasst, daher liest der Scan alle Einträge des Laufwerks.",
        es: "Elige una carpeta: se hace un análisis rápido de su unidad y los resultados se abren filtrados por esa carpeta y sus subcarpetas. Los archivos eliminados se registran en toda la unidad, por lo que el análisis lee todos sus registros.",
        pt: "Escolha uma pasta: a unidade dela passa por uma varredura rápida e os resultados abrem filtrados por essa pasta e suas subpastas. Os arquivos excluídos são registrados em toda a unidade, então a varredura lê todos os registros dela.",
        fr: "Choisissez un dossier\u{a0}: son lecteur est analysé rapidement et les résultats s'ouvrent filtrés sur ce dossier et ses sous-dossiers. Les fichiers supprimés étant enregistrés à l'échelle du lecteur, l'analyse en lit tous les enregistrements.",
        ru: "Выберите папку: её диск будет быстро просканирован, а результаты откроются с фильтром по этой папке и её подпапкам. Удалённые файлы записываются на уровне всего диска, поэтому сканируются все записи диска.",
    }

    btn_find_partitions {
        en: "Find Lost Partitions",
        tr: "Kayıp Bölüm Ara",
        de: "Verlorene Partitionen suchen",
        es: "Buscar particiones perdidas",
        pt: "Buscar partições perdidas",
        fr: "Retrouver des partitions",
        ru: "Поиск потерянных разделов",
    }

    find_partitions_hint {
        en: "Finds NTFS, FAT32 and exFAT partitions on disks whose partition table was deleted or damaged. Select the physical disk or a disk image.",
        tr: "Bölüm tablosu silinmiş veya bozulmuş disklerde NTFS, FAT32 ve exFAT bölümlerini bulur. Fiziksel diski veya disk imajını seçin.",
        de: "Findet NTFS-, FAT32- und exFAT-Partitionen auf Datenträgern, deren Partitionstabelle gelöscht oder beschädigt wurde. Wählen Sie den physischen Datenträger oder ein Disk-Image aus.",
        es: "Encuentra particiones NTFS, FAT32 y exFAT en discos cuya tabla de particiones se ha borrado o dañado. Selecciona el disco físico o una imagen de disco.",
        pt: "Encontra partições NTFS, FAT32 e exFAT em discos cuja tabela de partições foi apagada ou danificada. Selecione o disco físico ou uma imagem de disco.",
        fr: "Retrouve les partitions NTFS, FAT32 et exFAT des disques dont la table de partitions a été effacée ou endommagée. Sélectionnez le disque physique ou une image disque.",
        ru: "Находит разделы NTFS, FAT32 и exFAT на дисках с удалённой или повреждённой таблицей разделов. Выберите физический диск или образ диска.",
    }

    btn_save_partition_table {
        en: "Save Partition Table",
        tr: "Bölüm Tablosunu Kaydet",
        de: "Partitionstabelle sichern",
        es: "Guardar tabla de particiones",
        pt: "Salvar tabela de partições",
        fr: "Sauvegarder la table de partitions",
        ru: "Сохранить таблицу разделов",
    }

    save_partition_table_hint {
        en: "Backs up the disk's partition layout (MBR / GPT and logical partitions) to a file; nothing is written to the disk. Partitions found by a lost-partition search are added to the report. Select the whole physical disk.",
        tr: "Diskin bölüm düzenini (MBR / GPT ve mantıksal bölümler) bir dosyaya yedekler; diske hiçbir şey yazılmaz. Kayıp bölüm araması yaptıysanız bulunanlar da rapora eklenir. Tüm fiziksel diski seçin.",
        de: "Sichert das Partitionslayout des Datenträgers (MBR / GPT und logische Partitionen) in einer Datei; auf den Datenträger wird nichts geschrieben. Bei einer Suche nach verlorenen Partitionen gefundene Partitionen werden dem Bericht hinzugefügt. Wählen Sie den gesamten physischen Datenträger aus.",
        es: "Guarda en un archivo la estructura de particiones del disco (MBR / GPT y particiones lógicas); no se escribe nada en el disco. Las particiones encontradas en una búsqueda de particiones perdidas se añaden al informe. Selecciona el disco físico completo.",
        pt: "Salva em um arquivo o layout de partições do disco (MBR / GPT e partições lógicas); nada é gravado no disco. As partições encontradas em uma busca por partições perdidas são adicionadas ao relatório. Selecione o disco físico inteiro.",
        fr: "Sauvegarde dans un fichier la structure de partitionnement du disque (MBR / GPT et partitions logiques)\u{a0}; rien n'est écrit sur le disque. Les partitions trouvées par une recherche de partitions perdues sont ajoutées au rapport. Sélectionnez le disque physique entier.",
        ru: "Сохраняет в файл схему разделов диска (MBR / GPT и логические разделы); на сам диск ничего не записывается. Разделы, найденные поиском потерянных разделов, добавляются в отчёт. Выберите весь физический диск.",
    }

    btn_create_image {
        en: "Create Disk Image",
        tr: "Disk İmajı Al",
        de: "Disk-Image erstellen",
        es: "Crear imagen de disco",
        pt: "Criar imagem de disco",
        fr: "Créer une image disque",
        ru: "Создать образ диска",
    }

    create_image_hint {
        en: "Saves an exact copy (.img) of the selected disk to another drive. On failing disks, image first and scan the image: healthy parts are read first, bad areas are skipped and retried in later passes, unreadable bytes are zero-filled and listed in a .map file. If it stops, pick the same image again to continue.",
        tr: "Seçili diskin birebir kopyasını (.img) başka bir diske kaydeder. Arızalı disklerde önce imaj alıp imajı taramak en güvenlisidir: sağlam bölümler önce okunur, bozuk alanlar atlanıp sonraki turlarda yeniden denenir, okunamayanlar sıfırla doldurulur ve .map dosyasına yazılır. Yarım kalırsa aynı imajı seçerek devam edebilirsiniz.",
        de: "Speichert eine exakte Kopie (.img) des gewählten Datenträgers auf einem anderen Laufwerk. Bei defekten Datenträgern sollten Sie zuerst ein Image erstellen und dieses scannen: Intakte Bereiche werden zuerst gelesen, fehlerhafte übersprungen und in späteren Durchgängen erneut versucht, nicht lesbare Bytes mit Nullen gefüllt und in einer .map-Datei aufgeführt. Wird der Vorgang unterbrochen, wählen Sie dasselbe Image erneut aus, um fortzufahren.",
        es: "Guarda una copia exacta (.img) del disco seleccionado en otra unidad. En discos que fallan, lo mejor es crear primero la imagen y analizarla: se leen antes las partes sanas, las zonas dañadas se omiten y se reintentan en pasadas posteriores, y los bytes ilegibles se rellenan con ceros y se anotan en un archivo .map. Si se interrumpe, elige la misma imagen de nuevo para continuar.",
        pt: "Salva uma cópia exata (.img) do disco selecionado em outra unidade. Em discos com defeito, o melhor é criar a imagem primeiro e verificar a imagem: as partes saudáveis são lidas antes, as áreas ruins são puladas e tentadas de novo em passagens posteriores, e os bytes ilegíveis são preenchidos com zeros e listados em um arquivo .map. Se parar, escolha a mesma imagem novamente para continuar.",
        fr: "Enregistre une copie exacte (.img) du disque sélectionné sur un autre lecteur. Pour un disque défaillant, mieux vaut créer d'abord l'image puis analyser celle-ci\u{a0}: les zones saines sont lues en premier, les zones défectueuses sont ignorées puis retentées lors des passes suivantes, et les octets illisibles sont remplis de zéros et consignés dans un fichier .map. En cas d'interruption, sélectionnez à nouveau la même image pour reprendre.",
        ru: "Сохраняет точную копию (.img) выбранного диска на другой диск. Если диск неисправен, сначала создайте образ и сканируйте его: исправные участки читаются первыми, сбойные пропускаются и перечитываются в следующих проходах, а нечитаемые байты заполняются нулями и записываются в файл .map. Если процесс прервётся, выберите тот же образ снова, чтобы продолжить.",
    }

    btn_start_scan {
        en: "Start Scan  →",
        tr: "Taramayı Başlat  →",
        de: "Scan starten  →",
        es: "Iniciar análisis  →",
        pt: "Iniciar varredura  →",
        fr: "Lancer l'analyse  →",
        ru: "Сканировать  →",
    }

    btn_stop_scan {
        en: "Stop",
        tr: "Durdur",
        de: "Stoppen",
        es: "Detener",
        pt: "Parar",
        fr: "Arrêter",
        ru: "Стоп",
    }

    btn_back_sources {
        en: "← Sources",
        tr: "← Sürücüler",
        de: "← Quellen",
        es: "← Fuentes",
        pt: "← Fontes",
        fr: "← Sources",
        ru: "← Источники",
    }

    btn_back_results {
        en: "Back to Results →",
        tr: "Sonuçlara Dön →",
        de: "Zu den Ergebnissen →",
        es: "Volver a resultados →",
        pt: "Voltar aos resultados →",
        fr: "Retour aux résultats →",
        ru: "К результатам →",
    }

    btn_thumbnails {
        en: "Thumbnails",
        tr: "Küçük Resimler",
        de: "Vorschaubilder",
        es: "Miniaturas",
        pt: "Miniaturas",
        fr: "Miniatures",
        ru: "Миниатюры",
    }

    btn_folders {
        en: "Folders",
        tr: "Klasörler",
        de: "Ordner",
        es: "Carpetas",
        pt: "Pastas",
        fr: "Dossiers",
        ru: "Папки",
    }

    root_folder_name {
        en: "All Folders",
        tr: "Tüm Klasörler",
        de: "Alle Ordner",
        es: "Todas las carpetas",
        pt: "Todas as pastas",
        fr: "Tous les dossiers",
        ru: "Все папки",
    }

    search_hint {
        en: "Search files or paths...",
        tr: "Dosya veya klasör ara...",
        de: "Dateien oder Pfade suchen...",
        es: "Buscar archivos o rutas...",
        pt: "Pesquisar arquivos ou caminhos...",
        fr: "Rechercher des fichiers ou chemins...",
        ru: "Поиск файлов или путей...",
    }

    // Hides TRIM-zeroed and overwritten files: neither has usable content.
    hide_trimmed {
        en: "Hide Unusable",
        tr: "Bozukları Gizle",
        de: "Unbrauchbare ausblenden",
        es: "Ocultar inservibles",
        pt: "Ocultar inutilizáveis",
        fr: "Masquer inutilisables",
        ru: "Скрыть непригодные",
    }

    btn_select_visible {
        en: "Select Shown",
        tr: "Görünenleri Seç",
        de: "Angezeigte wählen",
        es: "Seleccionar visibles",
        pt: "Selecionar visíveis",
        fr: "Sélectionner affichés",
        ru: "Выбрать показанные",
    }

    btn_clear_sel {
        en: "Clear",
        tr: "Temizle",
        de: "Abwählen",
        es: "Limpiar",
        pt: "Limpar",
        fr: "Effacer",
        ru: "Сбросить",
    }

    folders_title {
        en: "Folders",
        tr: "Klasör Ağacı",
        de: "Ordner",
        es: "Carpetas",
        pt: "Pastas",
        fr: "Dossiers",
        ru: "Папки",
    }

    col_name {
        en: "Name",
        tr: "Dosya Adı",
        de: "Name",
        es: "Nombre",
        pt: "Nome",
        fr: "Nom",
        ru: "Имя",
    }

    col_size {
        en: "Size",
        tr: "Boyut",
        de: "Größe",
        es: "Tamaño",
        pt: "Tamanho",
        fr: "Taille",
        ru: "Размер",
    }

    col_modified {
        en: "Modified",
        tr: "Değiştirilme",
        de: "Geändert",
        es: "Modificado",
        pt: "Modificado",
        fr: "Modifié",
        ru: "Изменён",
    }

    col_health {
        en: "Health",
        tr: "Durum",
        de: "Zustand",
        es: "Estado",
        pt: "Estado",
        fr: "État",
        ru: "Состояние",
    }

    col_source {
        en: "Source",
        tr: "Kaynak",
        de: "Quelle",
        es: "Origen",
        pt: "Origem",
        fr: "Source",
        ru: "Источник",
    }

    col_path {
        en: "Path",
        tr: "Klasör Yolu",
        de: "Pfad",
        es: "Ruta",
        pt: "Caminho",
        fr: "Chemin",
        ru: "Путь",
    }

    preview_title {
        en: "Preview",
        tr: "Önizleme",
        de: "Vorschau",
        es: "Vista previa",
        pt: "Pré-visualização",
        fr: "Aperçu",
        ru: "Просмотр",
    }

    dest_label {
        en: "Save to:",
        tr: "Hedef:",
        de: "Speichern in:",
        es: "Guardar en:",
        pt: "Salvar em:",
        fr: "Enregistrer dans\u{a0}:",
        ru: "Сохранить в:",
    }

    btn_browse {
        en: "Browse...",
        tr: "Klasör Seç",
        de: "Durchsuchen...",
        es: "Examinar...",
        pt: "Procurar...",
        fr: "Parcourir...",
        ru: "Обзор...",
    }

    separate_trim_opt {
        en: "Separate TRIM",
        tr: "Boş (TRIM) dosyaları ayır",
        de: "TRIM-Dateien trennen",
        es: "Separar TRIM",
        pt: "Separar TRIM",
        fr: "Séparer TRIM",
        ru: "Отделять TRIM",
    }

    verify_opt {
        en: "Verify",
        tr: "Doğrula",
        de: "Prüfen",
        es: "Verificar",
        pt: "Verificar",
        fr: "Vérifier",
        ru: "Проверять",
    }

    verify_opt_hint {
        en: "Opens every recovered file to test it: does the photo decode, do the ZIP/Office CRCs match, is the PDF / MP4 structure whole. The result and each file's SHA-256 go into the report.",
        tr: "Kurtarılan her dosyayı açıp dener: fotoğraf çözülüyor mu, ZIP/Office içindeki CRC'ler tutuyor mu, PDF ve MP4 yapısı tam mı. Sonuç ve her dosyanın SHA-256 özeti rapora yazılır.",
        de: "Öffnet jede wiederhergestellte Datei zum Test: Lässt sich das Foto dekodieren, stimmen die CRCs in ZIP/Office-Dateien, ist die PDF-/MP4-Struktur vollständig? Das Ergebnis und die SHA-256-Prüfsumme jeder Datei werden in den Bericht geschrieben.",
        es: "Abre cada archivo recuperado para comprobarlo: ¿se decodifica la foto?, ¿coinciden los CRC dentro de ZIP/Office?, ¿está completa la estructura del PDF / MP4? El resultado y el SHA-256 de cada archivo se incluyen en el informe.",
        pt: "Abre cada arquivo recuperado para testá-lo: a foto é decodificada? Os CRCs dentro de ZIP/Office conferem? A estrutura do PDF / MP4 está íntegra? O resultado e o SHA-256 de cada arquivo vão para o relatório.",
        fr: "Ouvre chaque fichier récupéré pour le tester\u{a0}: la photo se décode-t-elle, les CRC des ZIP/Office concordent-ils, la structure du PDF / MP4 est-elle complète\u{a0}? Le résultat et le SHA-256 de chaque fichier sont inscrits dans le rapport.",
        ru: "Открывает каждый восстановленный файл и проверяет его: декодируется ли фото, совпадают ли CRC внутри ZIP/Office, цела ли структура PDF / MP4. Результат и SHA-256 каждого файла записываются в отчёт.",
    }

    btn_recover {
        en: "Recover",
        tr: "Kurtar",
        de: "Wiederherstellen",
        es: "Recuperar",
        pt: "Recuperar",
        fr: "Récupérer",
        ru: "Восстановить",
    }

    btn_open_dest {
        en: "Open Folder",
        tr: "Klasörü Aç",
        de: "Ordner öffnen",
        es: "Abrir carpeta",
        pt: "Abrir pasta",
        fr: "Ouvrir le dossier",
        ru: "Открыть папку",
    }

    btn_open_report {
        en: "Open Report",
        tr: "Raporu Aç",
        de: "Bericht öffnen",
        es: "Abrir informe",
        pt: "Abrir relatório",
        fr: "Ouvrir le rapport",
        ru: "Открыть отчёт",
    }

    secs_unit {
        en: "s",
        tr: "sn",
        de: "s",
        es: "s",
        pt: "s",
        fr: "s",
        ru: "с",
    }

    same_drive_warning {
        en: "Warning: Destination cannot be on the scanned source drive!",
        tr: "Uyarı: Hedef klasör taranan sürücü ile aynı diskte olamaz!",
        de: "Warnung: Das Ziel darf nicht auf dem gescannten Quelllaufwerk liegen!",
        es: "Aviso: ¡el destino no puede estar en la unidad de origen analizada!",
        pt: "Aviso: o destino não pode estar na unidade de origem verificada!",
        fr: "Attention\u{a0}: la destination ne peut pas se trouver sur le lecteur source analysé\u{a0}!",
        ru: "Внимание: папка назначения не может находиться на сканируемом исходном диске!",
    }

    admin_hint {
        en: "Live C:/D:/USB/SD volumes require Admin privileges; disk images (.img) open without Admin.",
        tr: "Canlı C:/D:/USB/SD taraması için Yönetici yetkisi gerekir; .img dosyaları doğrudan açılır.",
        de: "Für aktive Laufwerke (C:/D:/USB/SD) sind Administratorrechte nötig; Disk-Images (.img) lassen sich ohne Admin öffnen.",
        es: "Los volúmenes en uso (C:/D:/USB/SD) requieren privilegios de administrador; las imágenes de disco (.img) se abren sin ellos.",
        pt: "Volumes em uso (C:/D:/USB/SD) exigem privilégios de administrador; imagens de disco (.img) abrem sem eles.",
        fr: "Les volumes en direct (C:/D:/USB/SD) exigent les droits administrateur\u{a0}; les images disque (.img) s'ouvrent sans.",
        ru: "Для работы с подключёнными томами (C:/D:/USB/SD) нужны права администратора; образы дисков (.img) открываются без них.",
    }

    admin_elevate_hint {
        en: "Direct elevation could not start. Right-click OpenRecover in Start Menu -> Run as administrator, or launch 'openrecover' from an Admin terminal.",
        tr: "Yönetici yükseltmesi başlatılamadı. Başlat menüsünden OpenRecover'a sağ tıklayıp 'Yönetici olarak çalıştır' seçin veya Yönetici terminalinden 'openrecover' yazın.",
        de: "Die direkte Rechteerhöhung konnte nicht gestartet werden. Klicken Sie im Startmenü mit der rechten Maustaste auf OpenRecover -> Als Administrator ausführen, oder starten Sie 'openrecover' in einem Administrator-Terminal.",
        es: "No se pudo iniciar la elevación directa. Haz clic derecho en OpenRecover en el menú Inicio -> Ejecutar como administrador, o inicia 'openrecover' desde un terminal de administrador.",
        pt: "Não foi possível iniciar a elevação direta. Clique com o botão direito em OpenRecover no menu Iniciar -> Executar como administrador, ou inicie 'openrecover' em um terminal de administrador.",
        fr: "L'élévation directe n'a pas pu démarrer. Faites un clic droit sur OpenRecover dans le menu Démarrer -> Exécuter en tant qu'administrateur, ou lancez 'openrecover' depuis un terminal administrateur.",
        ru: "Не удалось запустить повышение прав. Щёлкните OpenRecover в меню «Пуск» правой кнопкой -> «Запуск от имени администратора» или запустите 'openrecover' из терминала администратора.",
    }

    empty_title {
        en: "No deleted files found",
        tr: "Silinmiş dosya bulunamadı",
        de: "Keine gelöschten Dateien gefunden",
        es: "No se encontraron archivos eliminados",
        pt: "Nenhum arquivo excluído encontrado",
        fr: "Aucun fichier supprimé trouvé",
        ru: "Удалённые файлы не найдены",
    }

    empty_hint {
        en: "Try 'Deep Scan' if filesystem records were overwritten, or pick another source drive.",
        tr: "Dosya sistemi kaydı silinmişse 'Derin Tarama' modunu deneyebilir veya başka bir kaynak seçebilirsiniz.",
        de: "Versuchen Sie den „Tiefenscan“, falls Dateisystemeinträge überschrieben wurden, oder wählen Sie ein anderes Quelllaufwerk.",
        es: "Prueba el «Análisis profundo» si se sobrescribieron los registros del sistema de archivos, o elige otra unidad de origen.",
        pt: "Experimente a “Varredura profunda” se os registros do sistema de arquivos foram sobrescritos, ou escolha outra unidade de origem.",
        fr: "Essayez l'«\u{a0}Analyse approfondie\u{a0}» si les enregistrements du système de fichiers ont été écrasés, ou choisissez un autre lecteur source.",
        ru: "Попробуйте «Глубокое сканирование», если записи файловой системы были перезаписаны, или выберите другой исходный диск.",
    }

    empty_shadow_title {
        en: "Nothing changed since this snapshot",
        tr: "Bu anlık görüntüden sonra değişen dosya yok",
        de: "Seit dieser Momentaufnahme hat sich nichts geändert",
        es: "No ha cambiado nada desde esta instantánea",
        pt: "Nada mudou desde este instantâneo",
        fr: "Rien n'a changé depuis ce cliché",
        ru: "С момента этого снимка ничего не изменилось",
    }

    empty_shadow_hint {
        en: "Its files are the same on the drive today. If the file you need was deleted before this date, scan an older shadow copy or the drive itself.",
        tr: "Anlık görüntüdeki dosyalar bugün de aynı. Aradığınız dosya bu tarihten önce silindiyse daha eski bir gölge kopyayı ya da sürücünün kendisini tarayın.",
        de: "Die Dateien darin sind heute auf dem Laufwerk identisch. Wurde die gesuchte Datei vor diesem Datum gelöscht, scannen Sie eine ältere Schattenkopie oder das Laufwerk selbst.",
        es: "Sus archivos son hoy los mismos que hay en la unidad. Si el archivo que necesitas se eliminó antes de esta fecha, analiza una instantánea más antigua o la propia unidad.",
        pt: "Os arquivos dele estão iguais na unidade hoje. Se o arquivo de que você precisa foi excluído antes desta data, verifique uma cópia de sombra mais antiga ou a própria unidade.",
        fr: "Ses fichiers sont identiques sur le lecteur aujourd'hui. Si le fichier recherché a été supprimé avant cette date, analysez un cliché plus ancien ou le lecteur lui-même.",
        ru: "Файлы из снимка сегодня на диске те же. Если нужный файл был удалён раньше этой даты, просканируйте более старую теневую копию или сам диск.",
    }

    starting_stage {
        en: "Starting scan...",
        tr: "Tarama başlatılıyor...",
        de: "Scan wird gestartet...",
        es: "Iniciando análisis...",
        pt: "Iniciando varredura...",
        fr: "Démarrage de l'analyse...",
        ru: "Запуск сканирования...",
    }

    err_open_reader {
        en: "Cannot open source device reader",
        tr: "Kaynak disk okuyucusu açılamadı",
        de: "Der Lesezugriff auf das Quellgerät konnte nicht geöffnet werden",
        es: "No se puede abrir el lector del dispositivo de origen",
        pt: "Não foi possível abrir o leitor do dispositivo de origem",
        fr: "Impossible d'ouvrir la lecture du périphérique source",
        ru: "Не удалось открыть чтение с исходного устройства",
    }

    task_stopped {
        en: "This stopped because of an error in the program. Please try again.",
        tr: "Programdaki bir hata yüzünden bu işlem durdu. Lütfen yeniden deneyin.",
        de: "Der Vorgang wurde durch einen Programmfehler beendet. Bitte versuchen Sie es erneut.",
        es: "La operación se detuvo por un error del programa. Inténtalo de nuevo.",
        pt: "A operação parou por causa de um erro no programa. Tente novamente.",
        fr: "L'opération s'est arrêtée à cause d'une erreur du programme. Veuillez réessayer.",
        ru: "Операция прервана из-за ошибки в программе. Попробуйте ещё раз.",
    }

    err_no_reader {
        en: "No active device reader",
        tr: "Aktif disk okuyucu bulunamadı",
        de: "Kein aktiver Gerätezugriff",
        es: "No hay ningún lector de dispositivo activo",
        pt: "Nenhum leitor de dispositivo ativo",
        fr: "Aucune lecture de périphérique active",
        ru: "Нет активного чтения с устройства",
    }

    // Partition search results added to the source list.
    found_partition_label {
        en: "Found partition",
        tr: "Bulunan bölüm",
        de: "Gefundene Partition",
        es: "Partición encontrada",
        pt: "Partição encontrada",
        fr: "Partition trouvée",
        ru: "Найденный раздел",
    }

    found_partition_from_backup {
        en: ", from backup",
        tr: ", yedekten",
        de: ", aus Backup",
        es: ", de la copia de respaldo",
        pt: ", do backup",
        fr: ", depuis la sauvegarde",
        ru: ", из резервной копии",
    }

    no_lost_partitions {
        en: "No lost NTFS / FAT32 / exFAT partitions were found.",
        tr: "Kayıp NTFS / FAT32 / exFAT bölümü bulunamadı.",
        de: "Es wurden keine verlorenen NTFS-/FAT32-/exFAT-Partitionen gefunden.",
        es: "No se encontraron particiones NTFS / FAT32 / exFAT perdidas.",
        pt: "Nenhuma partição NTFS / FAT32 / exFAT perdida foi encontrada.",
        fr: "Aucune partition NTFS / FAT32 / exFAT perdue n'a été trouvée.",
        ru: "Потерянные разделы NTFS / FAT32 / exFAT не найдены.",
    }
}
